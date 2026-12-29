//! Property tests P1–P7 from docs/plan.md. Each property runs 10,000 randomized
//! cases (release runs are fast; debug is still only a few seconds).

use meter_core::{
    classify, decide, fold_state, AgentId, ApplyOutcome, DedupeDecision, Epoch, Ledger,
    LedgerConfig, MachineId, RunState, Sample, Seq, SourceReading, StateEvent,
};
use proptest::prelude::*;

#[allow(clippy::too_many_arguments)]
fn base_sample(
    machine: &str,
    epoch: u64,
    seq: u64,
    ts_ms: i64,
    mono_ns: u64,
    state: RunState,
    state_lost: bool,
    readings: Vec<SourceReading>,
) -> Sample {
    Sample {
        machine_id: MachineId::from(machine),
        agent_id: AgentId::from("agent-prop"),
        epoch: Epoch(epoch),
        seq: Seq(seq),
        ts_ms,
        mono_ns,
        state,
        state_lost,
        readings,
    }
}

#[derive(Debug, Clone)]
struct Op {
    kind: u8,
    value: u64,
    hibernated: bool,
    duplicate: bool,
}

fn op_strategy() -> impl Strategy<Value = Op> {
    (
        0u8..4,
        0u64..10_000,
        any::<bool>(),
        prop_oneof![1 => Just(false), 4 => Just(true)],
    )
        .prop_map(|(kind, value, hibernated, duplicate)| Op {
            kind,
            value,
            hibernated,
            duplicate,
        })
}

fn state_strategy() -> impl Strategy<Value = RunState> {
    prop_oneof![
        Just(RunState::Running),
        Just(RunState::Hibernated),
        Just(RunState::Unknown),
    ]
}

/// Build a mixed stream with normal deltas, resets, generation changes, lost
/// state/new epochs, hibernate flags and occasional duplicate deliveries.
fn build_stream(ops: &[Op]) -> Vec<Sample> {
    let mut samples: Vec<Sample> = Vec::new();
    let mut epoch = 1u64;
    let mut seq = 0u64;
    let mut ts_ms = 1_000i64;
    let mut cpu = 0u64;
    let mut mem = 0u64;
    let mut rx = 0u64;
    let mut tx = 0u64;
    let mut proc_gen = 0u32;
    let mut tap_gen = 0u32;

    for op in ops {
        if op.duplicate && !samples.is_empty() {
            let previous = samples.last().expect("non-empty").clone();
            samples.push(previous);
            continue;
        }

        let state = if op.hibernated {
            RunState::Hibernated
        } else {
            RunState::Running
        };

        let state_lost = match op.kind {
            0 => {
                cpu = cpu.wrapping_add(op.value);
                rx = rx.wrapping_add(op.value);
                tx = tx.wrapping_add(op.value.saturating_mul(2));
                mem = mem.saturating_add(op.value);
                ts_ms += 1_000 + i64::try_from(op.value % 4_000).expect("small");
                false
            }
            1 => {
                // Likely a restart from a lower value; if the new value is
                // higher it is simply a normal delta, also valid.
                cpu = op.value / 2;
                rx = op.value / 3;
                tx = op.value / 4;
                mem = op.value / 5;
                ts_ms += 1_000;
                false
            }
            2 => {
                proc_gen += 1;
                tap_gen += 1;
                cpu = op.value;
                rx = op.value;
                tx = op.value;
                mem = op.value;
                ts_ms += 1_250;
                false
            }
            _ => {
                // Lost agent state in a fresh epoch, with seq restarting at 0.
                epoch += 1;
                seq = 0;
                cpu = cpu.wrapping_add(op.value);
                rx = rx.wrapping_add(op.value);
                tx = tx.wrapping_add(op.value);
                mem = mem.saturating_add(op.value);
                ts_ms += 500;
                true
            }
        };

        let mono_ns = u64::try_from(ts_ms).expect("non-negative timestamp") * 1_000_000;
        let proc_gen_str = format!("pid={},start={}", 100 + proc_gen, 1000 + proc_gen);
        let tap_gen_str = format!("if={},name=vx-tap{}", 10 + tap_gen, tap_gen);
        let readings = vec![
            SourceReading::cpu("vmm", proc_gen_str.clone(), cpu),
            SourceReading::memory("vmm", proc_gen_str, mem),
            SourceReading::net_rx("tap0", tap_gen_str.clone(), rx),
            SourceReading::net_tx("tap0", tap_gen_str, tx),
        ];
        samples.push(base_sample(
            "m-prop", epoch, seq, ts_ms, mono_ns, state, state_lost, readings,
        ));
        seq += 1;
    }
    samples
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(10_000))]

    /// P1 — applying any sample twice equals applying it once.
    #[test]
    fn p01_idempotence(ops in prop::collection::vec(op_strategy(), 1..8)) {
        let stream = build_stream(&ops);
        let mut ledger = Ledger::default();
        let machine = MachineId::from("m-prop");

        for sample in &stream {
            let before = ledger.totals(&machine);
            let outcome = ledger.apply(sample);
            let after = ledger.totals(&machine);

            match outcome {
                ApplyOutcome::Accepted { deltas, .. } => {
                    prop_assert_eq!(after, before.saturating_add(deltas));
                }
                ApplyOutcome::Duplicate | ApplyOutcome::StaleSeq => {
                    prop_assert_eq!(after, before);
                }
            }

            let duplicate = ledger.apply(sample);
            prop_assert_eq!(duplicate, ApplyOutcome::Duplicate);
            prop_assert_eq!(ledger.totals(&machine), after);
        }

        // Replaying the entire stream in reverse order must change nothing.
        let final_totals = ledger.totals(&machine);
        let final_count = ledger.samples_accepted(&machine);
        for sample in stream.iter().rev() {
            prop_assert_eq!(ledger.apply(sample), ApplyOutcome::Duplicate);
        }
        prop_assert_eq!(ledger.totals(&machine), final_totals);
        prop_assert_eq!(ledger.samples_accepted(&machine), final_count);
    }

    /// P2 — totals never decrease across any accepted sequence.
    #[test]
    fn p02_monotonicity(ops in prop::collection::vec(op_strategy(), 1..8)) {
        let stream = build_stream(&ops);
        let mut ledger = Ledger::default();
        let machine = MachineId::from("m-prop");

        for sample in &stream {
            let before = ledger.totals(&machine);
            let outcome = ledger.apply(sample);
            let after = ledger.totals(&machine);
            prop_assert!(after.cpu_ns >= before.cpu_ns);
            prop_assert!(after.net_rx_bytes >= before.net_rx_bytes);
            prop_assert!(after.net_tx_bytes >= before.net_tx_bytes);
            prop_assert!(after.memory_byte_ns >= before.memory_byte_ns);
            prop_assert!(after.unobserved_ns >= before.unobserved_ns);
            if let ApplyOutcome::Accepted { .. } = outcome {
                prop_assert!(ledger.samples_accepted(&machine) >= 1);
            }
        }
    }

    /// P3 — every accepted delta is non-negative and bounded by the raw
    /// u64-domain counter values (no wrap-around arithmetic).
    #[test]
    fn p03_non_negative_deltas(ops in prop::collection::vec(op_strategy(), 1..8)) {
        let stream = build_stream(&ops);
        let mut ledger = Ledger::default();
        for sample in &stream {
            if let ApplyOutcome::Accepted { deltas, .. } = ledger.apply(sample) {
                // Fields are unsigned by construction; this also catches
                // accidental subtraction wrap producing a huge value.
                prop_assert!(deltas.cpu_ns <= u128::from(u64::MAX));
                prop_assert!(deltas.net_rx_bytes <= u128::from(u64::MAX));
                prop_assert!(deltas.net_tx_bytes <= u128::from(u64::MAX));
                // At most (u64::MAX + u64::MAX) bytes over max_gap_ns.
                let upper_mem = u128::from(u64::MAX) * u128::from(LedgerConfig::default().max_gap_ns);
                prop_assert!(deltas.memory_byte_ns <= upper_mem);
                prop_assert!(deltas.unobserved_ns <= u128::from(u64::MAX));
            }
        }
    }

    /// P4 — additivity: total deltas + initial baseline (0) equals the final
    /// raw counter value; memory total equals the sum of trapezoids.
    #[test]
    fn p04_additivity(
        steps in prop::collection::vec((0u64..100_000, 0u64..100_000, 0u64..100_000, 0u64..100_000), 1..15)
    ) {
        let mut cpu = 0u64;
        let mut rx = 0u64;
        let mut tx = 0u64;
        let mut mem = 0u64;
        let mut expected_memory = 0u128;
        let mut ledger = Ledger::default();
        let machine = MachineId::from("m-add");

        for (i, &(dc, drx, dtx, new_mem)) in steps.iter().enumerate() {
            cpu += dc;
            rx += drx;
            tx += dtx;
            let prev_mem = mem;
            mem = new_mem;
            if i > 0 {
                expected_memory += (u128::from(prev_mem) + u128::from(mem)) * 5_000_000_000u128 / 2;
            }
            let sample = base_sample(
                "m-add",
                1,
                i as u64,
                i as i64 * 5_000,
                i as u64 * 5_000_000_000,
                RunState::Running,
                false,
                vec![
                    SourceReading::cpu("vmm", "pid=1,start=1", cpu),
                    SourceReading::memory("vmm", "pid=1,start=1", mem),
                    SourceReading::net_rx("tap0", "if=1,name=vx-tap", rx),
                    SourceReading::net_tx("tap0", "if=1,name=vx-tap", tx),
                ],
            );
            let outcome = ledger.apply(&sample);
            let ApplyOutcome::Accepted { .. } = outcome else {
                prop_assert!(false, "unique seq must be accepted");
                unreachable!();
            };
        }

        let totals = ledger.totals(&machine);
        // Initial baseline is 0, so sum(deltas) == final raw value.
        prop_assert_eq!(totals.cpu_ns, u128::from(cpu));
        prop_assert_eq!(totals.net_rx_bytes, u128::from(rx));
        prop_assert_eq!(totals.net_tx_bytes, u128::from(tx));
        prop_assert_eq!(totals.memory_byte_ns, expected_memory);
        prop_assert_eq!(totals.unobserved_ns, 0);
        prop_assert_eq!(
            ledger.baseline(&machine, meter_core::SourceKind::Cpu, "vmm").map(|b| b.value),
            Some(cpu)
        );
    }

    /// P5 — conservation of time: running + hibernated + unobserved == span.
    #[test]
    fn p05_state_time_conservation(
        events in prop::collection::vec((any::<i64>(), state_strategy()), 0..25)
    ) {
        let machine = MachineId::from("m-state");
        let input: Vec<StateEvent> = events
            .iter()
            .map(|(ts, state)| StateEvent::new(machine.clone(), *state, *ts))
            .collect();
        let folded = fold_state(&input);
        let covered = folded.running_ms + folded.hibernated_ms + folded.unobserved_ms;
        if input.is_empty() {
            prop_assert_eq!(folded.start_ms, None);
            prop_assert_eq!(folded.end_ms, None);
            prop_assert_eq!(covered, 0);
        } else {
            let min_ts = input.iter().map(|e| e.ts_ms).min().expect("non-empty");
            let max_ts = input.iter().map(|e| e.ts_ms).max().expect("non-empty");
            prop_assert_eq!(folded.start_ms, Some(min_ts));
            prop_assert_eq!(folded.end_ms, Some(max_ts));
            prop_assert_eq!(covered, folded.covered_ms());
            prop_assert_eq!(u128::from(covered), (i128::from(max_ts) - i128::from(min_ts)) as u128);
        }
    }

    /// P6 — reset safety: after a backwards counter, delta <= incoming value.
    #[test]
    fn p06_reset_safety(
        (stored, incoming) in (1u64..=u64::MAX).prop_flat_map(|stored| (Just(stored), 0..stored))
    ) {
        let rule = classify(
            Some(meter_core::StoredBaseline {
                gen: "pid=1,start=1",
                value: stored,
            }),
            "pid=1,start=1",
            incoming,
            false,
        );
        prop_assert_eq!(rule.delta(), incoming);
        prop_assert!(rule.delta() <= incoming);
        prop_assert_eq!(
            rule,
            meter_core::DeltaRule::RestartedFromZero {
                delta: incoming,
                previous: stored,
                incoming,
            }
        );
    }

    /// P7 — fork independence: a new machine's samples never change any other
    /// machine's totals or accepted count.
    #[test]
    fn p07_fork_independence(
        base_ops in prop::collection::vec(op_strategy(), 1..6),
        fork_ops in prop::collection::vec(op_strategy(), 1..6),
    ) {
        let base: Vec<Sample> = build_stream(&base_ops)
            .into_iter()
            .map(|mut s| {
                s.machine_id = MachineId::from("m-parent");
                s
            })
            .collect();
        let fork: Vec<Sample> = build_stream(&fork_ops)
            .into_iter()
            .map(|mut s| {
                s.machine_id = MachineId::from("m-fork");
                s
            })
            .collect();

        let mut ledger = Ledger::default();
        let mut expected_fork = Ledger::default();
        for s in &base {
            let _ = ledger.apply(s);
        }
        for s in &fork {
            let _ = expected_fork.apply(s);
        }

        let parent = MachineId::from("m-parent");
        let fork_id = MachineId::from("m-fork");
        let parent_before = ledger.totals(&parent);
        let parent_count_before = ledger.samples_accepted(&parent);

        for s in fork.iter() {
            let _ = ledger.apply(s);
        }

        prop_assert_eq!(ledger.totals(&parent), parent_before);
        prop_assert_eq!(ledger.samples_accepted(&parent), parent_count_before);
        prop_assert_eq!(ledger.totals(&fork_id), expected_fork.totals(&fork_id));
        prop_assert_eq!(
            ledger.samples_accepted(&fork_id),
            expected_fork.samples_accepted(&fork_id)
        );

        // Replaying duplicate parent deliveries after the fork must not change
        // the fork's totals either.
        let fork_before = ledger.totals(&fork_id);
        for s in &base {
            let _ = ledger.apply(s);
        }
        prop_assert_eq!(ledger.totals(&fork_id), fork_before);
    }

    /// The dedupe decision helper itself: exact duplicate always wins, stale
    /// only when the key is new and seq is not newer.
    #[test]
    fn dedupe_decision_matches_spec(
        key_exists in any::<bool>(),
        newest in prop::option::of(0u64..1_000),
        incoming in 0u64..1_000,
    ) {
        let decision = decide(key_exists, newest.map(Seq), Seq(incoming));
        let expected = if key_exists {
            DedupeDecision::Duplicate
        } else if newest.is_some_and(|n| incoming <= n) {
            DedupeDecision::StaleSeq
        } else {
            DedupeDecision::Accept
        };
        prop_assert_eq!(decision, expected);
    }
}
