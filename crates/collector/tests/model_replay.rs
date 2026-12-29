//! C1 <-> C4 model-based replay: a deterministic pseudo-random stream is
//! folded through the pure `meter-core::Ledger` and through SQLite ingest in
//! lockstep. Every delivery status, delta bundle, loss note and anomaly must
//! match, and the final API totals must equal the model byte-for-byte.

use anyhow::Result;
use meter_collector::{Collector, CollectorConfig};
use meter_core::{
    fold_state_window, AgentId, ApplyOutcome, Epoch, Ledger, MachineId, RunState, Sample, Seq,
    SourceReading, StateEvent, StateFoldConfig,
};
use rusqlite::Connection;

struct Lcg(u64);

impl Lcg {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

#[derive(Default)]
struct MachineSim {
    cpu: u64,
    rx: u64,
    tx: u64,
    mem: u64,
    cpu_gen: u64,
    tap_gen: u64,
    epoch: u64,
    next_seq: u64,
    watermark: u64,
    history: Vec<Sample>,
    used_seqs: Vec<u64>,
}

fn make_sample(
    sim: &MachineSim,
    machine: &str,
    seq: u64,
    ts_ms: i64,
    state: RunState,
    state_lost: bool,
) -> Sample {
    Sample {
        machine_id: MachineId::from(machine),
        agent_id: AgentId::from("a1"),
        epoch: Epoch(if sim.epoch == 0 { 1 } else { sim.epoch }),
        seq: Seq(seq),
        ts_ms,
        mono_ns: u64::try_from(ts_ms).unwrap() * 1_000_000,
        state,
        state_lost,
        readings: vec![
            SourceReading::cpu(
                format!("pid={}", sim.cpu_gen),
                format!("pid={},start={}", sim.cpu_gen, sim.cpu_gen * 10 + 1),
                sim.cpu,
            ),
            SourceReading::memory(
                format!("pid={}", sim.cpu_gen),
                format!("pid={},start={}", sim.cpu_gen, sim.cpu_gen * 10 + 1),
                sim.mem,
            ),
            SourceReading::net_rx(
                "tap0",
                format!("if={},name=virtax-x{}", sim.tap_gen, sim.tap_gen),
                sim.rx,
            ),
            SourceReading::net_tx(
                "tap0",
                format!("if={},name=virtax-x{}", sim.tap_gen, sim.tap_gen),
                sim.tx,
            ),
        ],
    }
}

#[test]
fn randomized_delivery_stream_matches_core_ledger() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("meter.db");
    let collector = Collector::open(&CollectorConfig {
        db_path: db_path.clone(),
        ..CollectorConfig::default()
    })?;
    let mut ledger = Ledger::default();
    let machines = ["m-a", "m-b"];
    let mut sims = [
        MachineSim {
            cpu: 1_000,
            rx: 2_000,
            tx: 500,
            mem: 100_000,
            cpu_gen: 1,
            tap_gen: 1,
            epoch: 1,
            ..MachineSim::default()
        },
        MachineSim {
            cpu: 300,
            rx: 400,
            tx: 100,
            mem: 50_000,
            cpu_gen: 1,
            tap_gen: 1,
            epoch: 1,
            ..MachineSim::default()
        },
    ];
    let mut rng = Lcg::new(0xC0FFEE);
    let mut ts_ms: i64 = 1_000;
    let mut expected_losses = 0usize;
    let mut expected_anomalies = 0usize;
    let mut expected_transitions = 0usize;
    let mut total_accepted = 0u64;
    let mut last_state: [Option<RunState>; 2] = [None, None];
    let mut model_state_events: [Vec<StateEvent>; 2] = [Vec::new(), Vec::new()];

    for _ in 0..400 {
        // Wall/monotonic clock always advances; occasional gap > max_gap.
        ts_ms += if rng.below(25) == 0 {
            15_000 + rng.below(10_000) as i64
        } else {
            1 + rng.below(6_000) as i64
        };
        let m = rng.below(2) as usize;
        let sim = &mut sims[m];
        let machine = machines[m];

        let action = rng.below(100);
        let sample = if action < 78 {
            // New, strictly newer sample in the current epoch.
            let seq = sim.next_seq;
            sim.next_seq += 1;
            sim.watermark = seq;
            sim.used_seqs.push(seq);
            // Mostly advance counters; sometimes reset same gen; sometimes
            // replace process or tap generation.
            if rng.below(20) == 0 {
                sim.cpu_gen += 1;
                sim.cpu = rng.below(500);
            } else if rng.below(18) == 0 {
                sim.cpu = rng.below(200);
            } else {
                sim.cpu += rng.below(5_000);
            }
            if rng.below(20) == 0 {
                sim.tap_gen += 1;
                sim.rx = rng.below(500);
                sim.tx = rng.below(500);
            } else if rng.below(18) == 0 {
                sim.rx = rng.below(200);
                sim.tx = rng.below(200);
            } else {
                sim.rx += rng.below(10_000);
                sim.tx += rng.below(5_000);
            }
            sim.mem = rng.below(200_000);
            let state = match rng.below(20) {
                0..=14 => RunState::Running,
                15..=18 => RunState::Hibernated,
                _ => RunState::Unknown,
            };
            let state_lost = rng.below(30) == 0;
            let sample = make_sample(sim, machine, seq, ts_ms, state, state_lost);
            sim.history.push(sample.clone());
            sample
        } else if action < 93 && !sim.history.is_empty() {
            // Exact duplicate of an earlier delivery, in arbitrary order.
            let index = rng.below(sim.history.len() as u64) as usize;
            sim.history[index].clone()
        } else if !sim.used_seqs.is_empty() && sim.watermark > 0 {
            // Unseen seq below the watermark: must be rejected as stale.
            let stale_seq = rng.below(sim.watermark);
            if !sim.used_seqs.contains(&stale_seq) {
                make_sample(sim, machine, stale_seq, ts_ms, RunState::Running, false)
            } else {
                // Fall through to a duplicate instead of inventing a key.
                let index = rng.below(sim.history.len() as u64) as usize;
                sim.history[index].clone()
            }
        } else {
            let seq = sim.next_seq;
            sim.next_seq += 1;
            sim.watermark = seq;
            sim.used_seqs.push(seq);
            sim.cpu += 100;
            let sample = make_sample(sim, machine, seq, ts_ms, RunState::Running, false);
            sim.history.push(sample.clone());
            sample
        };

        // Occasionally switch epoch (agent restart): seq restarts at 0.
        if action == 77 {
            sim.epoch += 1;
            sim.next_seq = 0;
            sim.watermark = 0;
            sim.used_seqs.clear();
        }

        let model = ledger.apply(&sample);
        let actual = collector.ingest(&sample)?;
        match model {
            ApplyOutcome::Accepted {
                deltas,
                low_baselines,
                anomalies,
            } => {
                assert_eq!(actual.status.as_str(), "accepted", "sample {sample:?}");
                assert_eq!(actual.deltas, deltas, "sample {sample:?}");
                expected_losses += low_baselines.len();
                expected_anomalies += anomalies.len();
                total_accepted += 1;
                if last_state[m].is_some_and(|prev| prev != sample.state) {
                    expected_transitions += 1;
                }
                last_state[m] = Some(sample.state);
                model_state_events[m].push(StateEvent::new(
                    MachineId::from(machine),
                    sample.state,
                    sample.ts_ms,
                ));
            }
            ApplyOutcome::Duplicate => {
                assert_eq!(actual.status.as_str(), "duplicate", "sample {sample:?}");
                assert_eq!(actual.deltas.cpu_ns, 0);
            }
            ApplyOutcome::StaleSeq => {
                assert_eq!(actual.status.as_str(), "stale_seq", "sample {sample:?}");
                assert_eq!(actual.deltas.cpu_ns, 0);
            }
        }
    }

    for (m, machine) in machines.iter().enumerate() {
        let machine_id = MachineId::from(*machine);
        let totals = ledger.totals(&machine_id);
        let usage = collector
            .usage(machine, None, None)?
            .expect("machine exists");
        assert_eq!(usage.cpu_ns as u128, totals.cpu_ns, "{machine} cpu");
        assert_eq!(
            usage.net_rx_bytes as u128, totals.net_rx_bytes,
            "{machine} rx"
        );
        assert_eq!(
            usage.net_tx_bytes as u128, totals.net_tx_bytes,
            "{machine} tx"
        );
        assert_eq!(
            usage.memory_byte_seconds as u128,
            totals.memory_byte_ns / 1_000_000_000,
            "{machine} memory"
        );
        assert_eq!(
            usage.samples_accepted,
            ledger.samples_accepted(&machine_id),
            "{machine} samples"
        );
        assert_eq!(usage.updated_at_ms, ledger.last_ts_ms(&machine_id).unwrap());
        let folded = fold_state_window(
            &model_state_events[m],
            None,
            None,
            StateFoldConfig::default(),
        );
        assert_eq!(usage.running_ms, folded.running_ms, "{machine} running_ms");
        assert_eq!(
            usage.hibernated_ms, folded.hibernated_ms,
            "{machine} hibernated_ms"
        );
        assert_eq!(
            usage.unobserved_ms, folded.unobserved_ms,
            "{machine} unobserved_ms"
        );
        assert_eq!(
            usage.running_ms + usage.hibernated_ms + usage.unobserved_ms,
            folded.covered_ms(),
            "{machine} state conservation"
        );
    }

    let conn = Connection::open(&db_path)?;
    let sample_rows: i64 = conn.query_row("SELECT COUNT(*) FROM samples", [], |r| r.get(0))?;
    let loss_rows: i64 = conn.query_row(
        "SELECT COUNT(*) FROM losses WHERE reason != 'state_transition_latency'",
        [],
        |r| r.get(0),
    )?;
    let transition_rows: i64 = conn.query_row(
        "SELECT COUNT(*) FROM losses WHERE reason = 'state_transition_latency'",
        [],
        |r| r.get(0),
    )?;
    let anomaly_rows: i64 = conn.query_row("SELECT COUNT(*) FROM anomalies", [], |r| r.get(0))?;
    let state_event_rows: i64 =
        conn.query_row("SELECT COUNT(*) FROM state_events", [], |r| r.get(0))?;
    assert_eq!(sample_rows as u64, total_accepted);
    assert_eq!(loss_rows as usize, expected_losses);
    assert_eq!(transition_rows as usize, expected_transitions);
    assert_eq!(anomaly_rows as usize, expected_anomalies);
    assert_eq!(state_event_rows as u64, total_accepted);
    assert!(total_accepted > 100, "stream should exercise many accepts");
    assert!(expected_losses > 0, "stream should exercise loss notes");
    assert!(expected_anomalies > 0, "stream should exercise anomalies");
    Ok(())
}
