//! A pure, deterministic reference ledger.
//!
//! The production collector stores the same state in SQLite; this in-memory
//! ledger is the executable specification and the model used by the
//! property tests and C1↔C4 cross-tests. It never reads a clock or performs
//! I/O: everything comes from the supplied [`Sample`].

use std::collections::{BTreeMap, BTreeSet};

use crate::dedupe::{decide, DedupeDecision};
use crate::delta::{classify, DeltaRule, StoredBaseline};
use crate::memory::integrate_memory;
use crate::types::{
    AgentId, Anomaly, Deltas, Epoch, LossNote, LossReason, MachineId, RunState, Sample, Seq,
    SourceKind,
};

/// Defaults from README §4: 5 s samples, 15 s maximum integrated memory gap.
pub const DEFAULT_SAMPLE_INTERVAL_MS: u64 = 5_000;
pub const DEFAULT_MAX_GAP_NS: u64 = 15_000_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LedgerConfig {
    /// Longest gap between accepted samples for which memory is integrated.
    pub max_gap_ns: u64,
    /// Nominal sample interval, used to bound lost-state notes.
    pub sample_interval_ms: u64,
}

impl Default for LedgerConfig {
    fn default() -> Self {
        Self {
            max_gap_ns: DEFAULT_MAX_GAP_NS,
            sample_interval_ms: DEFAULT_SAMPLE_INTERVAL_MS,
        }
    }
}

/// Last applied raw reading for one `(kind, source_key)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceBaseline {
    pub gen: String,
    pub value: u64,
    pub ts_ms: i64,
    pub mono_ns: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyOutcome {
    /// The sample was applied. `deltas` is exactly what this sample added.
    Accepted {
        deltas: Deltas,
        /// Loss notes created by lost agent state or an over-long memory gap.
        low_baselines: Vec<LossNote>,
        /// Counter resets, generation changes, or counters moving while
        /// hibernated. These are logged but never suppress hard usage.
        anomalies: Vec<Anomaly>,
    },
    /// The exact delivery key was already applied; nothing changed.
    Duplicate,
    /// The key is new but its seq is not newer than the applied watermark in
    /// this `(machine, agent, epoch)` sequence domain; nothing changed.
    StaleSeq,
}

#[derive(Debug, Clone)]
pub struct Ledger {
    config: LedgerConfig,
    machines: BTreeMap<MachineId, MachineLedger>,
}

impl Default for Ledger {
    fn default() -> Self {
        Self::new(LedgerConfig::default())
    }
}

impl Ledger {
    pub fn new(config: LedgerConfig) -> Self {
        Self {
            config,
            machines: BTreeMap::new(),
        }
    }

    pub const fn config(&self) -> LedgerConfig {
        self.config
    }

    pub fn machine_count(&self) -> usize {
        self.machines.len()
    }

    /// Apply one sample according to the README §4 rules.
    pub fn apply(&mut self, sample: &Sample) -> ApplyOutcome {
        let config = self.config;
        let machine = self.machines.entry(sample.machine_id.clone()).or_default();

        let seq_domain = (sample.agent_id.clone(), sample.epoch);
        let order_key = (sample.agent_id.clone(), sample.epoch, sample.seq);
        let key_exists = machine.applied.contains(&order_key);
        let newest = machine.newest_seq.get(&seq_domain).copied();
        match decide(key_exists, newest, sample.seq) {
            DedupeDecision::Duplicate => return ApplyOutcome::Duplicate,
            DedupeDecision::StaleSeq => return ApplyOutcome::StaleSeq,
            DedupeDecision::Accept => {}
        }

        machine.applied.insert(order_key);
        let watermark = machine.newest_seq.entry(seq_domain).or_insert(sample.seq);
        if sample.seq > *watermark {
            *watermark = sample.seq;
        }
        machine.samples_accepted = machine.samples_accepted.saturating_add(1);

        let unobserved_window_ms = match machine.last_ts_ms {
            Some(prev) if sample.ts_ms > prev => {
                u64::try_from(sample.ts_ms - prev).unwrap_or(u64::MAX)
            }
            _ => 0,
        };
        if machine.last_ts_ms.is_none_or(|prev| sample.ts_ms > prev) {
            machine.last_ts_ms = Some(sample.ts_ms);
        }

        let mut deltas = Deltas::default();
        let mut low_baselines = Vec::new();
        let mut anomalies = Vec::new();

        for reading in &sample.readings {
            let source_key = (reading.kind, reading.key.clone());
            let stored = machine
                .sources
                .get(&source_key)
                .map(|baseline| (baseline.gen.clone(), baseline.value));
            let stored_ref = stored.as_ref().map(|(gen, value)| StoredBaseline {
                gen: gen.as_str(),
                value: *value,
            });
            let rule = classify(stored_ref, &reading.gen, reading.value, sample.state_lost);
            let delta = rule.delta();

            match &rule {
                DeltaRule::Normal { .. } | DeltaRule::FirstSource { .. } => {}
                // Memory is a gauge, not a monotonic counter: a falling PSS
                // value or a new VMM process is not a counter anomaly.
                DeltaRule::RestartedFromZero {
                    previous, incoming, ..
                } => {
                    if reading.kind != SourceKind::Mem {
                        anomalies.push(Anomaly::CounterWentBackwards {
                            key: reading.key.clone(),
                            gen: reading.gen.clone(),
                            previous: *previous,
                            incoming: *incoming,
                        });
                    }
                }
                DeltaRule::NewGeneration {
                    old_gen, new_gen, ..
                } => {
                    if reading.kind != SourceKind::Mem {
                        anomalies.push(Anomaly::GenerationChanged {
                            key: reading.key.clone(),
                            old_gen: old_gen.clone(),
                            new_gen: new_gen.clone(),
                        });
                    }
                }
                DeltaRule::FirstSourceExisting { .. } => {
                    low_baselines.push(LossNote::lost_agent_state(
                        sample.machine_id.clone(),
                        sample.ts_ms,
                        config.sample_interval_ms,
                        unobserved_window_ms,
                        format!(
                            "agent state lost; rebaselined {} source '{}'",
                            reading.kind, reading.key
                        ),
                    ));
                }
            }

            if reading.kind != SourceKind::Mem {
                deltas.add_counter_reading(reading, delta);
                if sample.state == RunState::Hibernated && delta > 0 {
                    anomalies.push(Anomaly::CounterRoseWhileHibernated {
                        key: reading.key.clone(),
                        delta,
                    });
                }
            }

            // The incoming raw reading always becomes the new baseline, for
            // every rule, even when the applied delta is zero.
            machine.sources.insert(
                source_key,
                SourceBaseline {
                    gen: reading.gen.clone(),
                    value: reading.value,
                    ts_ms: sample.ts_ms,
                    mono_ns: sample.mono_ns,
                },
            );
        }

        // Memory is a gauge, not a counter: integrate the total of all memory
        // readings for this sample against the previous accepted sample.
        let mem_total = sample
            .readings
            .iter()
            .filter(|reading| reading.kind == SourceKind::Mem)
            .fold(0u64, |acc, reading| acc.saturating_add(reading.value));
        let previous_state = machine.last_state;
        if let Some((prev_mono, prev_bytes)) = machine.prev_memory {
            if previous_state == Some(RunState::Running) && sample.state == RunState::Running {
                // The memory gauge is valid on both observed endpoints even
                // when the agent lost its baseline state: integrate the
                // trapezoid (clamped at max_gap) rather than dropping a short
                // crash gap. Counters still rebaseline on state_lost.
                let integrated = integrate_memory(
                    (prev_mono, prev_bytes),
                    (sample.mono_ns, mem_total),
                    config.max_gap_ns,
                );
                deltas.memory_byte_ns = integrated.byte_ns.0;
                deltas.unobserved_ns = u128::from(integrated.unobserved_ns);
                if integrated.unobserved_ns > 0 {
                    low_baselines.push(LossNote::memory_gap(
                        sample.machine_id.clone(),
                        sample.ts_ms,
                        integrated.unobserved_ns,
                        "memory gap exceeded max_gap; remainder left unobserved",
                    ));
                }
            } else if previous_state != Some(sample.state)
                && (previous_state == Some(RunState::Running) || sample.state == RunState::Running)
            {
                // A hibernated machine has no resident VMM memory. Do not
                // let the trapezoid run through hibernate/wake or through
                // an unknown/unobserved state change: leave the transition
                // interval unobserved and record a bounded loss row.
                let bound_ms = unobserved_window_ms.min(config.sample_interval_ms);
                let reason = if previous_state == Some(RunState::Hibernated)
                    || sample.state == RunState::Hibernated
                {
                    LossReason::HibernateGap
                } else {
                    LossReason::MemoryGap
                };
                let from = previous_state.map_or("none", RunState::as_str);
                low_baselines.push(LossNote::new(
                    sample.machine_id.clone(),
                    reason,
                    sample.ts_ms,
                    bound_ms,
                    format!(
                        "memory not integrated across {} -> {} state transition; \
                         up to {bound_ms} ms of memory integral left unobserved",
                        from,
                        sample.state.as_str()
                    ),
                ));
            }
        }
        machine.prev_memory = Some((sample.mono_ns, mem_total));
        machine.last_state = Some(sample.state);
        machine.totals = machine.totals.saturating_add(deltas);

        ApplyOutcome::Accepted {
            deltas,
            low_baselines,
            anomalies,
        }
    }

    pub fn totals(&self, machine_id: &MachineId) -> Deltas {
        self.machines
            .get(machine_id)
            .map(|machine| machine.totals)
            .unwrap_or_default()
    }

    pub fn samples_accepted(&self, machine_id: &MachineId) -> u64 {
        self.machines
            .get(machine_id)
            .map(|machine| machine.samples_accepted)
            .unwrap_or(0)
    }

    pub fn baseline(
        &self,
        machine_id: &MachineId,
        kind: SourceKind,
        key: &str,
    ) -> Option<&SourceBaseline> {
        self.machines
            .get(machine_id)
            .and_then(|machine| machine.sources.get(&(kind, key.to_owned())))
    }

    pub fn newest_seq(
        &self,
        machine_id: &MachineId,
        agent_id: &AgentId,
        epoch: Epoch,
    ) -> Option<Seq> {
        self.machines
            .get(machine_id)
            .and_then(|machine| machine.newest_seq.get(&(agent_id.clone(), epoch)).copied())
    }

    pub fn last_ts_ms(&self, machine_id: &MachineId) -> Option<i64> {
        self.machines.get(machine_id).and_then(|m| m.last_ts_ms)
    }

    pub fn last_state(&self, machine_id: &MachineId) -> Option<RunState> {
        self.machines.get(machine_id).and_then(|m| m.last_state)
    }
}

#[derive(Debug, Clone, Default)]
struct MachineLedger {
    sources: BTreeMap<(SourceKind, String), SourceBaseline>,
    /// Newest accepted seq per `(agent_id, epoch)` sequence domain.
    newest_seq: BTreeMap<(AgentId, Epoch), Seq>,
    /// Exact delivery keys already applied (dedupe set).
    applied: BTreeSet<(AgentId, Epoch, Seq)>,
    prev_memory: Option<(u64, u64)>,
    last_ts_ms: Option<i64>,
    last_state: Option<RunState>,
    totals: Deltas,
    samples_accepted: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{SourceKind, SourceReading};

    fn sample(seq: u64, ts_ms: i64, mono_ns: u64, readings: Vec<SourceReading>) -> Sample {
        Sample {
            machine_id: MachineId::from("m1"),
            agent_id: AgentId::from("agent-1"),
            epoch: Epoch(1),
            seq: Seq(seq),
            ts_ms,
            mono_ns,
            state: RunState::Running,
            state_lost: false,
            readings,
        }
    }

    #[test]
    fn duplicate_and_stale_are_noops() {
        let mut ledger = Ledger::default();
        let s0 = sample(
            0,
            1000,
            1_000_000,
            vec![SourceReading::cpu("vmm", "p1", 100)],
        );
        assert!(matches!(ledger.apply(&s0), ApplyOutcome::Accepted { .. }));
        let totals_before = ledger.totals(&MachineId::from("m1"));

        assert_eq!(ledger.apply(&s0), ApplyOutcome::Duplicate);
        let s1 = sample(
            1,
            2000,
            2_000_000,
            vec![SourceReading::cpu("vmm", "p1", 150)],
        );
        assert!(matches!(ledger.apply(&s1), ApplyOutcome::Accepted { .. }));
        // s0 again is still a duplicate of an old key.
        assert_eq!(ledger.apply(&s0), ApplyOutcome::Duplicate);
        // seq 0 with a different epoch is a different sequence domain; with
        // the same epoch it would be stale, tested below.
        let stale = sample(
            0,
            3000,
            3_000_000,
            vec![SourceReading::cpu("vmm", "p1", 999)],
        );
        assert_eq!(ledger.apply(&stale), ApplyOutcome::Duplicate);
        let totals_after_dup = ledger.totals(&MachineId::from("m1"));
        assert_eq!(totals_after_dup.cpu_ns, 150);
        assert_ne!(totals_before, totals_after_dup);
    }

    #[test]
    fn stale_seq_is_rejected_without_changing_anything() {
        let mut ledger = Ledger::default();
        let s1 = sample(
            1,
            1000,
            1_000_000,
            vec![SourceReading::cpu("vmm", "p1", 100)],
        );
        assert!(matches!(ledger.apply(&s1), ApplyOutcome::Accepted { .. }));
        let s0 = sample(
            0,
            2000,
            2_000_000,
            vec![SourceReading::cpu("vmm", "p1", 150)],
        );
        assert_eq!(ledger.apply(&s0), ApplyOutcome::StaleSeq);
        assert_eq!(ledger.samples_accepted(&MachineId::from("m1")), 1);
    }

    #[test]
    fn new_epoch_can_restart_seq_and_rebaselines_existing_sources() {
        let mut ledger = Ledger::default();
        let m = MachineId::from("m1");
        let s = sample(
            5,
            1000,
            1_000_000,
            vec![SourceReading::cpu("vmm", "p1", 100)],
        );
        assert!(matches!(ledger.apply(&s), ApplyOutcome::Accepted { .. }));

        let mut lost = s.clone();
        lost.epoch = Epoch(2);
        lost.seq = Seq(0);
        lost.ts_ms = 6000;
        lost.mono_ns = 6_000_000;
        lost.state_lost = true;
        lost.readings = vec![SourceReading::cpu("vmm", "p1", 250)];

        let outcome = ledger.apply(&lost);
        let ApplyOutcome::Accepted {
            deltas,
            low_baselines,
            ..
        } = outcome
        else {
            panic!("expected accepted lost-state sample, got {outcome:?}");
        };
        assert_eq!(deltas.cpu_ns, 0);
        assert_eq!(low_baselines.len(), 1);
        assert_eq!(low_baselines[0].max_lost_ms, 10_000);
        assert_eq!(
            ledger.baseline(&m, SourceKind::Cpu, "vmm").unwrap().value,
            250
        );
        assert_eq!(ledger.totals(&m).cpu_ns, 100);

        // Next sample in the new epoch counts normally from the rebaseline.
        let mut next = lost.clone();
        next.seq = Seq(1);
        next.ts_ms = 11_000;
        next.mono_ns = 11_000_000;
        next.state_lost = false;
        next.readings = vec![SourceReading::cpu("vmm", "p1", 290)];
        let outcome = ledger.apply(&next);
        let ApplyOutcome::Accepted { deltas, .. } = outcome else {
            panic!("expected accepted");
        };
        assert_eq!(deltas.cpu_ns, 40);
        assert_eq!(ledger.totals(&m).cpu_ns, 140);
    }

    #[test]
    fn memory_gauge_integrates_across_state_lost_while_counters_rebaseline() {
        let mut ledger = Ledger::default();
        let m = MachineId::from("m1");
        let first = sample(
            0,
            1000,
            1_000_000_000,
            vec![
                SourceReading::cpu("vmm", "p1", 10),
                SourceReading::memory("vmm", "p1", 100),
            ],
        );
        assert!(matches!(
            ledger.apply(&first),
            ApplyOutcome::Accepted { .. }
        ));

        let mut lost = first.clone();
        lost.epoch = Epoch(2);
        lost.seq = Seq(0);
        lost.ts_ms = 6000;
        lost.mono_ns = 6_000_000_000;
        lost.state_lost = true;
        lost.readings = vec![
            SourceReading::cpu("vmm", "p1", 50),
            SourceReading::memory("vmm", "p1", 200),
        ];
        let ApplyOutcome::Accepted {
            deltas,
            low_baselines,
            ..
        } = ledger.apply(&lost)
        else {
            panic!("expected accepted lost-state sample");
        };
        assert_eq!(deltas.cpu_ns, 0, "counter must rebaseline, not guess");
        assert_eq!(
            deltas.memory_byte_ns,
            150 * 5_000_000_000,
            "gauge endpoints remain valid across a short crash gap"
        );
        assert_eq!(low_baselines.len(), 2);
        assert_eq!(ledger.totals(&m).cpu_ns, 10);
        assert_eq!(ledger.totals(&m).memory_byte_ns, 150 * 5_000_000_000);
    }

    #[test]
    fn reset_and_generation_change_are_anomalies_but_still_counted() {
        let mut ledger = Ledger::default();
        let m = MachineId::from("m1");
        let base = sample(
            0,
            1000,
            1_000_000,
            vec![SourceReading::cpu("vmm", "p1", 100)],
        );
        assert!(matches!(ledger.apply(&base), ApplyOutcome::Accepted { .. }));

        let mut reset = base.clone();
        reset.seq = Seq(1);
        reset.ts_ms = 2000;
        reset.mono_ns = 2_000_000;
        reset.readings = vec![SourceReading::cpu("vmm", "p1", 30)];
        let ApplyOutcome::Accepted {
            deltas, anomalies, ..
        } = ledger.apply(&reset)
        else {
            panic!("expected accepted reset");
        };
        assert_eq!(deltas.cpu_ns, 30);
        assert!(matches!(
            anomalies.as_slice(),
            [Anomaly::CounterWentBackwards { .. }]
        ));
        assert_eq!(ledger.totals(&m).cpu_ns, 130);

        let mut gen = reset.clone();
        gen.seq = Seq(2);
        gen.ts_ms = 3000;
        gen.mono_ns = 3_000_000;
        gen.readings = vec![SourceReading::cpu("vmm", "p2", 5)];
        let ApplyOutcome::Accepted {
            deltas, anomalies, ..
        } = ledger.apply(&gen)
        else {
            panic!("expected accepted generation");
        };
        assert_eq!(deltas.cpu_ns, 5);
        assert!(matches!(
            anomalies.as_slice(),
            [Anomaly::GenerationChanged { .. }]
        ));
        assert_eq!(ledger.totals(&m).cpu_ns, 135);
    }

    #[test]
    fn memory_trapezoid_and_gap_loss() {
        let mut ledger = Ledger::default();
        let s0 = sample(
            0,
            0,
            0,
            vec![
                SourceReading::memory("vmm", "p1", 100),
                SourceReading::cpu("vmm", "p1", 10),
            ],
        );
        assert!(matches!(ledger.apply(&s0), ApplyOutcome::Accepted { .. }));
        let s1 = sample(
            1,
            5_000,
            5_000_000_000,
            vec![
                SourceReading::memory("vmm", "p1", 200),
                SourceReading::cpu("vmm", "p1", 20),
            ],
        );
        let ApplyOutcome::Accepted { deltas, .. } = ledger.apply(&s1) else {
            panic!("expected accepted");
        };
        assert_eq!(deltas.memory_byte_ns, 150 * 5_000_000_000);
        assert_eq!(deltas.unobserved_ns, 0);
        assert_eq!(deltas.cpu_ns, 10);

        let s2 = sample(
            2,
            30_000,
            30_000_000_000,
            vec![
                SourceReading::memory("vmm", "p1", 200),
                SourceReading::cpu("vmm", "p1", 25),
            ],
        );
        let ApplyOutcome::Accepted {
            deltas,
            low_baselines,
            ..
        } = ledger.apply(&s2)
        else {
            panic!("expected accepted");
        };
        assert_eq!(deltas.memory_byte_ns, 200 * 15_000_000_000);
        assert_eq!(deltas.unobserved_ns, 10_000_000_000);
        assert_eq!(low_baselines.len(), 1);
        assert_eq!(low_baselines[0].reason, crate::types::LossReason::MemoryGap);
        assert_eq!(low_baselines[0].max_lost_ms, 10_000);
    }

    #[test]
    fn memory_not_integrated_across_hibernate_wake_and_logs_gaps() {
        let mut ledger = Ledger::default();
        let running = |seq, ts_ms, mono_ns, value| {
            let mut s = sample(
                seq,
                ts_ms,
                mono_ns,
                vec![SourceReading::memory("vmm", "p1", value)],
            );
            s.state = RunState::Running;
            s
        };
        assert!(matches!(
            ledger.apply(&running(0, 0, 0, 100)),
            ApplyOutcome::Accepted { .. }
        ));
        let ApplyOutcome::Accepted { deltas, .. } =
            ledger.apply(&running(1, 5_000, 5_000_000_000, 100))
        else {
            panic!("expected accepted");
        };
        assert_eq!(deltas.memory_byte_ns, 100 * 5_000_000_000);

        let mut hib = sample(2, 10_000, 10_000_000_000, Vec::new());
        hib.state = RunState::Hibernated;
        let ApplyOutcome::Accepted {
            deltas,
            low_baselines,
            ..
        } = ledger.apply(&hib)
        else {
            panic!("expected accepted");
        };
        assert_eq!(
            deltas.memory_byte_ns, 0,
            "memory must not run into hibernate"
        );
        assert_eq!(low_baselines.len(), 1);
        assert_eq!(low_baselines[0].reason, LossReason::HibernateGap);
        assert_eq!(low_baselines[0].max_lost_ms, 5_000);

        hib.seq = Seq(3);
        hib.ts_ms = 15_000;
        hib.mono_ns = 15_000_000_000;
        let ApplyOutcome::Accepted {
            deltas,
            low_baselines,
            ..
        } = ledger.apply(&hib)
        else {
            panic!("expected accepted");
        };
        assert_eq!(deltas.memory_byte_ns, 0);
        assert!(
            low_baselines.is_empty(),
            "steady hibernation has no new transition loss"
        );

        let ApplyOutcome::Accepted {
            deltas,
            low_baselines,
            ..
        } = ledger.apply(&running(4, 20_000, 20_000_000_000, 100))
        else {
            panic!("expected accepted");
        };
        assert_eq!(deltas.memory_byte_ns, 0, "no trapezoid ramp on wake");
        assert_eq!(low_baselines.len(), 1);
        assert_eq!(low_baselines[0].reason, LossReason::HibernateGap);

        let ApplyOutcome::Accepted {
            deltas,
            low_baselines,
            ..
        } = ledger.apply(&running(5, 25_000, 25_000_000_000, 100))
        else {
            panic!("expected accepted");
        };
        assert_eq!(deltas.memory_byte_ns, 100 * 5_000_000_000);
        assert!(low_baselines.is_empty());
    }

    #[test]
    fn counter_rising_while_hibernated_is_counted_and_flagged() {
        let mut ledger = Ledger::default();
        let base = sample(
            0,
            1000,
            1_000_000,
            vec![SourceReading::cpu("vmm", "p1", 100)],
        );
        assert!(matches!(ledger.apply(&base), ApplyOutcome::Accepted { .. }));

        let mut hib = base.clone();
        hib.seq = Seq(1);
        hib.ts_ms = 2000;
        hib.mono_ns = 2_000_000;
        hib.state = RunState::Hibernated;
        hib.readings = vec![SourceReading::cpu("vmm", "p1", 140)];
        let ApplyOutcome::Accepted {
            deltas, anomalies, ..
        } = ledger.apply(&hib)
        else {
            panic!("expected accepted");
        };
        assert_eq!(deltas.cpu_ns, 40);
        assert!(matches!(
            anomalies.as_slice(),
            [Anomaly::CounterRoseWhileHibernated { delta: 40, .. }]
        ));
    }

    #[test]
    fn fork_is_a_new_machine_and_parent_is_untouched() {
        let mut ledger = Ledger::default();
        let parent = MachineId::from("m1");
        let fork = MachineId::from("m2");
        let s0 = sample(
            0,
            1000,
            1_000_000,
            vec![SourceReading::cpu("vmm", "p1", 100)],
        );
        assert!(matches!(ledger.apply(&s0), ApplyOutcome::Accepted { .. }));
        let parent_before = ledger.totals(&parent);

        let mut fork_sample = s0.clone();
        fork_sample.machine_id = fork.clone();
        fork_sample.readings = vec![SourceReading::cpu("vmm", "p1", 500)];
        let ApplyOutcome::Accepted { deltas, .. } = ledger.apply(&fork_sample) else {
            panic!("expected accepted");
        };
        assert_eq!(deltas.cpu_ns, 500);
        assert_eq!(ledger.totals(&parent), parent_before);
        assert_eq!(ledger.totals(&fork).cpu_ns, 500);
    }

    #[test]
    fn net_rx_and_tx_are_independent_buckets() {
        let mut ledger = Ledger::default();
        let m = MachineId::from("m1");
        let s0 = sample(
            0,
            0,
            0,
            vec![
                SourceReading::net_rx("tap0", "if=2,name=vx-a", 100),
                SourceReading::net_tx("tap0", "if=2,name=vx-a", 200),
            ],
        );
        let ApplyOutcome::Accepted { deltas, .. } = ledger.apply(&s0) else {
            panic!("expected accepted");
        };
        assert_eq!(deltas.net_rx_bytes, 100);
        assert_eq!(deltas.net_tx_bytes, 200);
        let s1 = sample(
            1,
            1000,
            1_000_000,
            vec![
                SourceReading::net_rx("tap0", "if=2,name=vx-a", 130),
                SourceReading::net_tx("tap0", "if=2,name=vx-a", 260),
            ],
        );
        let ApplyOutcome::Accepted { deltas, .. } = ledger.apply(&s1) else {
            panic!("expected accepted");
        };
        assert_eq!(deltas.net_rx_bytes, 30);
        assert_eq!(deltas.net_tx_bytes, 60);
        assert_eq!(ledger.totals(&m).net_rx_bytes, 130);
        assert_eq!(ledger.totals(&m).net_tx_bytes, 260);
    }

    #[test]
    fn memory_gauge_drop_and_new_process_are_not_counter_anomalies() {
        let mut ledger = Ledger::default();
        let s0 = sample(
            0,
            0,
            1_000_000_000,
            vec![SourceReading::memory("vmm", "pid=1,start=1", 100)],
        );
        assert!(matches!(ledger.apply(&s0), ApplyOutcome::Accepted { .. }));

        let mut lower = s0.clone();
        lower.seq = Seq(1);
        lower.ts_ms = 5_000;
        lower.mono_ns = 5_000_000_000;
        lower.readings = vec![SourceReading::memory("vmm", "pid=1,start=1", 80)];
        let ApplyOutcome::Accepted {
            deltas, anomalies, ..
        } = ledger.apply(&lower)
        else {
            panic!("expected accepted");
        };
        assert!(
            anomalies.is_empty(),
            "falling memory is a normal gauge move"
        );
        // Trapezoid still integrates the lower reading: (100 + 80) / 2 * 4 s.
        assert_eq!(deltas.memory_byte_ns, 90 * 4_000_000_000);

        let mut new_process = lower.clone();
        new_process.seq = Seq(2);
        new_process.ts_ms = 6_000;
        new_process.mono_ns = 6_000_000_000;
        new_process.readings = vec![SourceReading::memory("vmm", "pid=2,start=9", 60)];
        let ApplyOutcome::Accepted { anomalies, .. } = ledger.apply(&new_process) else {
            panic!("expected accepted");
        };
        assert!(
            anomalies.is_empty(),
            "the CPU reading reports the process generation change"
        );
    }
}
