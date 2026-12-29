//! C4 ingest acceptance tests: SQLite ingest must match the pure `Ledger`
//! model sample-for-sample, and the negative control must double-count.

use std::path::Path;

use anyhow::Result;
use meter_collector::{Collector, CollectorConfig, IngestOptions};
use meter_core::{
    AgentId, ApplyOutcome, Epoch, Ledger, LedgerConfig, MachineId, RunState, Sample, Seq,
    SourceReading,
};
use rusqlite::Connection;

fn collector_at(dir: &Path, name: &str, disable_dedupe: bool) -> Result<Collector> {
    let config = CollectorConfig {
        db_path: dir.join(name),
        unsafe_disable_dedupe: disable_dedupe,
        ..CollectorConfig::default()
    };
    Collector::open(&config)
}

#[allow(clippy::too_many_arguments)]
fn sample(
    machine: &str,
    agent: &str,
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
        agent_id: AgentId::from(agent),
        epoch: Epoch(epoch),
        seq: Seq(seq),
        ts_ms,
        mono_ns,
        state,
        state_lost,
        readings,
    }
}

fn cpu(gen: &str, value: u64) -> SourceReading {
    SourceReading::cpu("pid=101,start=7", gen, value)
}

fn mem(value: u64) -> SourceReading {
    SourceReading::memory("pid=101,start=7", "pid=101,start=7", value)
}

fn net(tap: &str, gen: &str, rx: u64, tx: u64) -> Vec<SourceReading> {
    vec![
        SourceReading::net_rx(tap, gen, rx),
        SourceReading::net_tx(tap, gen, tx),
    ]
}

fn loss_count(conn: &Connection, reason: &str) -> i64 {
    conn.query_row(
        "SELECT COUNT(*) FROM losses WHERE reason = ?1",
        [reason],
        |row| row.get(0),
    )
    .unwrap()
}

fn anomaly_kinds(conn: &Connection) -> Vec<String> {
    let mut stmt = conn
        .prepare("SELECT kind FROM anomalies ORDER BY id")
        .unwrap();
    let rows = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .map(|row| row.unwrap())
        .collect();
    rows
}

#[test]
fn repeated_ingest_of_a_sample_matches_idempotence() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let collector = collector_at(dir.path(), "meter.db", false)?;
    let s = sample(
        "m1",
        "a1",
        1,
        0,
        1_000,
        1_000_000_000,
        RunState::Running,
        false,
        vec![cpu("pid=101,start=7", 1_000), mem(1_000)],
    );

    let first = collector.ingest(&s)?;
    let second = collector.ingest(&s)?;
    assert_eq!(first.status.as_str(), "accepted");
    assert_eq!(first.deltas.cpu_ns, 1_000);
    assert_eq!(second.status.as_str(), "duplicate");
    assert_eq!(second.deltas.cpu_ns, 0);

    let usage = collector.usage("m1", None, None)?.unwrap();
    assert_eq!(usage.cpu_ns, 1_000);
    assert_eq!(usage.samples_accepted, 1);
    Ok(())
}

#[test]
fn sqlite_ingest_matches_core_ledger_across_scripted_stream() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("meter.db");
    let collector = collector_at(dir.path(), "meter.db", false)?;
    let ledger_config = LedgerConfig {
        max_gap_ns: 15_000_000_000,
        sample_interval_ms: 5_000,
    };
    let mut ledger = Ledger::new(ledger_config);
    let machine = MachineId::from("m1");
    let agent = AgentId::from("a1");

    let stream = vec![
        // Baseline sample: first-seen sources count their full value.
        sample(
            "m1",
            "a1",
            7,
            0,
            1_000,
            1_000_000_000,
            RunState::Running,
            false,
            vec![cpu("pid=101,start=7", 1_000), mem(1_000)]
                .into_iter()
                .chain(net("tap0", "if=1,name=virtax-xa", 500, 200))
                .collect::<Vec<_>>(),
        ),
        // Normal increments, memory trapezoid 1100 bytes * 5 s.
        sample(
            "m1",
            "a1",
            7,
            1,
            6_000,
            6_000_000_000,
            RunState::Running,
            false,
            vec![
                cpu("pid=101,start=7", 1_500),
                mem(1_200),
                SourceReading::net_rx("tap0", "if=1,name=virtax-xa", 800),
                SourceReading::net_tx("tap0", "if=1,name=virtax-xa", 300),
            ],
        ),
        // Same delivery again: duplicate.
        sample(
            "m1",
            "a1",
            7,
            1,
            6_000,
            6_000_000_000,
            RunState::Running,
            false,
            vec![
                cpu("pid=101,start=7", 1_500),
                mem(1_200),
                SourceReading::net_rx("tap0", "if=1,name=virtax-xa", 800),
                SourceReading::net_tx("tap0", "if=1,name=virtax-xa", 300),
            ],
        ),
        // New process generation (cpu full value) and new tap generation
        // (rx/tx full values); old tap tx baseline is replaced too.
        sample(
            "m1",
            "a1",
            7,
            2,
            11_000,
            11_000_000_000,
            RunState::Running,
            false,
            vec![
                cpu("pid=202,start=9", 250),
                mem(1_400),
                SourceReading::net_rx("tap0", "if=2,name=virtax-xb", 70),
                SourceReading::net_tx("tap0", "if=2,name=virtax-xb", 30),
            ],
        ),
        // Skip seq 3 (spool gap): seq 4 accepted; collector records loss span.
        sample(
            "m1",
            "a1",
            7,
            4,
            16_000,
            16_000_000_000,
            RunState::Running,
            false,
            vec![
                cpu("pid=202,start=9", 450),
                mem(1_300),
                SourceReading::net_rx("tap0", "if=2,name=virtax-xb", 90),
                SourceReading::net_tx("tap0", "if=2,name=virtax-xb", 45),
            ],
        ),
        // Out-of-order new key below the watermark: stale and logged.
        sample(
            "m1",
            "a1",
            7,
            3,
            16_500,
            16_500_000_000,
            RunState::Hibernated,
            false,
            vec![
                cpu("pid=202,start=9", 500),
                mem(1_300),
                SourceReading::net_rx("tap0", "if=2,name=virtax-xb", 95),
                SourceReading::net_tx("tap0", "if=2,name=virtax-xb", 46),
            ],
        ),
        // Counter went backwards in the same generation -> count from zero +
        // anomaly. Memory flat.
        sample(
            "m1",
            "a1",
            7,
            5,
            21_000,
            21_000_000_000,
            RunState::Running,
            false,
            vec![
                cpu("pid=202,start=9", 50),
                mem(1_300),
                SourceReading::net_rx("tap0", "if=2,name=virtax-xb", 10),
                SourceReading::net_tx("tap0", "if=2,name=virtax-xb", 45),
            ],
        ),
        // State lost: counters rebaseline with zero delta and a bounded loss
        // note; the memory gauge still integrates across the short gap (both
        // observed states are Running) under the normal max_gap clamp.
        sample(
            "m1",
            "a1",
            7,
            6,
            26_000,
            26_000_000_000,
            RunState::Running,
            true,
            vec![
                cpu("pid=202,start=9", 900),
                mem(1_500),
                SourceReading::net_rx("tap0", "if=2,name=virtax-xb", 300),
                SourceReading::net_tx("tap0", "if=2,name=virtax-xb", 100),
            ],
        ),
        // Normal sample after rebaseline.
        sample(
            "m1",
            "a1",
            7,
            7,
            31_000,
            31_000_000_000,
            RunState::Running,
            false,
            vec![
                cpu("pid=202,start=9", 950),
                mem(1_700),
                SourceReading::net_rx("tap0", "if=2,name=virtax-xb", 350),
                SourceReading::net_tx("tap0", "if=2,name=virtax-xb", 110),
            ],
        ),
        // Memory gap larger than max_gap (20 s > 15 s): only the first 15 s is
        // integrated and a memory_gap loss note is recorded.
        sample(
            "m1",
            "a1",
            7,
            8,
            51_000,
            51_000_000_000,
            RunState::Running,
            false,
            vec![
                cpu("pid=202,start=9", 950),
                mem(1_700),
                SourceReading::net_rx("tap0", "if=2,name=virtax-xb", 350),
                SourceReading::net_tx("tap0", "if=2,name=virtax-xb", 110),
            ],
        ),
        // New epoch (agent restart) continues the same baselines.
        sample(
            "m1",
            "a1",
            8,
            0,
            56_000,
            56_000_000_000,
            RunState::Hibernated,
            false,
            vec![
                cpu("pid=202,start=9", 1_000),
                mem(1_700),
                SourceReading::net_rx("tap0", "if=2,name=virtax-xb", 360),
                SourceReading::net_tx("tap0", "if=2,name=virtax-xb", 130),
            ],
        ),
    ];

    let mut expected_losses = vec![
        // seq gap 3: bounded by 1 missing sample * 5000 ms.
        ("spool_overflow", 5_000i64),
    ];
    // The final epoch starts in the Hibernated state (previous sample was
    // Running), so C5 logs one bounded transition-latency loss row.
    expected_losses.push(("state_transition_latency", 5_000));
    let mut expected_anomalies: Vec<&str> = Vec::new();
    let mut accepted = 0u64;

    for s in &stream {
        let ledger_outcome = ledger.apply(s);
        let ingest_outcome = collector.ingest(s)?;
        match ledger_outcome {
            ApplyOutcome::Accepted {
                deltas,
                low_baselines,
                anomalies,
            } => {
                accepted += 1;
                assert_eq!(ingest_outcome.status.as_str(), "accepted");
                assert_eq!(
                    ingest_outcome.deltas,
                    deltas,
                    "deltas for seq {}",
                    s.seq.get()
                );
                assert_eq!(
                    ingest_outcome.deltas.cpu_ns, deltas.cpu_ns,
                    "cpu delta mismatch"
                );
                for note in &low_baselines {
                    expected_losses.push((note.reason.as_str(), note.max_lost_ms as i64));
                }
                for anomaly in &anomalies {
                    expected_anomalies.push(anomaly.kind_str());
                }
            }
            ApplyOutcome::Duplicate => {
                assert_eq!(ingest_outcome.status.as_str(), "duplicate");
                assert_eq!(ingest_outcome.deltas.cpu_ns, 0);
            }
            ApplyOutcome::StaleSeq => {
                assert_eq!(ingest_outcome.status.as_str(), "stale_seq");
                assert_eq!(ingest_outcome.deltas.cpu_ns, 0);
            }
        }
    }

    let totals = ledger.totals(&machine);
    let usage = collector.usage("m1", None, None)?.expect("machine exists");
    assert_eq!(usage.cpu_ns as u128, totals.cpu_ns);
    assert_eq!(usage.net_rx_bytes as u128, totals.net_rx_bytes);
    assert_eq!(usage.net_tx_bytes as u128, totals.net_tx_bytes);
    assert_eq!(
        usage.memory_byte_seconds as u128,
        totals.memory_byte_ns / 1_000_000_000
    );
    assert_eq!(usage.samples_accepted, accepted);
    assert_eq!(ledger.samples_accepted(&machine), accepted);
    assert_eq!(usage.updated_at_ms, 56_000);
    assert_eq!(ledger.newest_seq(&machine, &agent, Epoch(7)), Some(Seq(8)));

    let conn = Connection::open(&db_path)?;
    let sample_rows: i64 = conn.query_row("SELECT COUNT(*) FROM samples", [], |r| r.get(0))?;
    assert_eq!(sample_rows as u64, accepted);

    // Loss rows: seq gap + lost-state rebaseline notes (one per reading in the
    // lost sample: cpu, mem, rx, tx) + one memory gap.
    let mut actual_losses = Vec::new();
    {
        let mut stmt = conn.prepare("SELECT reason, max_lost_ms FROM losses ORDER BY id")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?;
        for row in rows {
            actual_losses.push(row?);
        }
    }
    let mut expected_sorted: Vec<(String, i64)> = expected_losses
        .iter()
        .map(|(reason, max)| ((*reason).to_owned(), *max))
        .collect();
    let actual_sorted: Vec<(String, i64)> = {
        let mut v = actual_losses.clone();
        v.sort();
        v
    };
    expected_sorted.sort();
    assert_eq!(actual_sorted, expected_sorted);
    assert_eq!(loss_count(&conn, "lost_agent_state"), 4);
    assert_eq!(loss_count(&conn, "memory_gap"), 1);
    assert_eq!(loss_count(&conn, "spool_overflow"), 1);
    assert_eq!(loss_count(&conn, "state_transition_latency"), 1);

    // C5 state tracker: observations at 1, 6, 11, 16, 21, 26, 31, 51, 56 s.
    // The 31 s -> 51 s gap is 20 s > 15 s max gap: one 5 s interval is kept
    // as Running and the remaining 15 s is Unobserved; the final 5 s interval
    // from 51 s -> 56 s is Running (the Hibernated observation at 56 s has
    // zero duration yet). Sum = 56_000 - 1_000 exactly.
    assert_eq!(usage.running_ms, 55_000 - 15_000);
    assert_eq!(usage.hibernated_ms, 0);
    assert_eq!(usage.unobserved_ms, 15_000);
    assert_eq!(
        usage.running_ms + usage.hibernated_ms + usage.unobserved_ms,
        55_000
    );

    // Anomalies: new generation cpu + rx + tx (the generation change on each
    // source), counter backwards cpu + rx, counter rose while hibernated for
    // cpu/rx/tx in the final epoch sample.
    assert_eq!(anomaly_kinds(&conn), expected_anomalies);
    assert_eq!(
        anomaly_kinds(&conn)
            .iter()
            .filter(|k| k.as_str() == "generation_changed")
            .count(),
        3
    );
    assert_eq!(
        anomaly_kinds(&conn)
            .iter()
            .filter(|k| k.as_str() == "counter_went_backwards")
            .count(),
        2
    );
    assert_eq!(
        anomaly_kinds(&conn)
            .iter()
            .filter(|k| k.as_str() == "counter_rose_while_hibernated")
            .count(),
        3
    );

    Ok(())
}

#[test]
fn failed_ingest_rolls_back_every_table() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("meter.db");
    let collector = collector_at(dir.path(), "meter.db", false)?;
    // Out-of-range counter cannot be stored as SQLite i64; this fails after
    // the sample row and earlier baseline updates would have been written.
    let doomed = sample(
        "m-rollback",
        "a1",
        1,
        0,
        1_000,
        1_000_000_000,
        RunState::Running,
        false,
        vec![
            mem(0),
            SourceReading::cpu("pid=1,start=2", "pid=1,start=2", u64::MAX),
        ],
    );
    assert!(collector.ingest(&doomed).is_err());
    assert!(collector.usage("m-rollback", None, None)?.is_none());

    let conn = Connection::open(&db_path)?;
    for table in [
        "samples",
        "baselines",
        "deltas",
        "machine_state",
        "state_events",
        "losses",
        "anomalies",
    ] {
        let count: i64 =
            conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))?;
        assert_eq!(count, 0, "{table} must roll back with the transaction");
    }

    // The same machine can still ingest a valid sample afterwards.
    let good = sample(
        "m-rollback",
        "a1",
        1,
        0,
        1_000,
        1_000_000_000,
        RunState::Running,
        false,
        vec![cpu("pid=1,start=2", 10)],
    );
    assert_eq!(collector.ingest(&good)?.status.as_str(), "accepted");
    assert_eq!(
        collector.usage("m-rollback", None, None)?.unwrap().cpu_ns,
        10
    );
    Ok(())
}

#[test]
fn dedupe_disabled_negative_control_double_counts_replay() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("meter.db");
    let deduped = collector_at(dir.path(), "meter.db", false)?;
    let batch = vec![
        sample(
            "m-neg",
            "a1",
            1,
            0,
            1_000,
            1_000_000_000,
            RunState::Running,
            false,
            vec![cpu("pid=1,start=2", 100)],
        ),
        sample(
            "m-neg",
            "a1",
            1,
            1,
            6_000,
            6_000_000_000,
            RunState::Running,
            false,
            vec![cpu("pid=1,start=2", 200)],
        ),
    ];
    for s in &batch {
        assert_eq!(deduped.ingest(s)?.status.as_str(), "accepted");
    }
    // Replaying the signed batch to a deduped collector changes nothing.
    for s in &batch {
        assert_eq!(deduped.ingest(s)?.status.as_str(), "duplicate");
    }
    let deduped_total = deduped.usage("m-neg", None, None)?.unwrap().cpu_ns;
    assert_eq!(deduped_total, 200);

    // With dedupe/stale checks disabled, the same batch is re-applied: the
    // first replayed sample looks like a counter reset against the newer
    // baseline (100), then the second counts another 100.
    let unsafe_collector = collector_at(dir.path(), "meter.db", true)?;
    let replay0 = unsafe_collector.ingest(&batch[0])?;
    assert_eq!(replay0.status.as_str(), "accepted");
    assert_eq!(replay0.deltas.cpu_ns, 100);
    let replay1 = unsafe_collector.ingest(&batch[1])?;
    assert_eq!(replay1.status.as_str(), "accepted");
    assert_eq!(replay1.deltas.cpu_ns, 100);

    let usage = unsafe_collector.usage("m-neg", None, None)?.unwrap();
    assert_eq!(usage.cpu_ns, 400, "negative control must double-count");
    assert!(usage.cpu_ns > deduped_total);
    // Stored sample rows are still unique keys (2 rows, counted by the API);
    // the duplicate replay inflated the delta totals instead.
    assert_eq!(usage.samples_accepted, 2);

    // A fresh deduped collector over the same DB sees both samples as
    // duplicates again; the inflated totals stay visible for the proof.
    let deduped_again = collector_at(dir.path(), "meter.db", false)?;
    for s in &batch {
        assert_eq!(deduped_again.ingest(s)?.status.as_str(), "duplicate");
    }
    assert_eq!(
        deduped_again.usage("m-neg", None, None)?.unwrap().cpu_ns,
        400
    );
    let _ = db_path;
    Ok(())
}

#[test]
fn separate_machines_and_agents_do_not_share_baselines_or_dedupe() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let collector = collector_at(dir.path(), "meter.db", false)?;
    let base = sample(
        "m-parent",
        "a1",
        1,
        0,
        1_000,
        1_000_000_000,
        RunState::Running,
        false,
        vec![cpu("pid=1,start=2", 100)],
    );
    assert_eq!(collector.ingest(&base)?.deltas.cpu_ns, 100);

    let mut fork = base.clone();
    fork.machine_id = MachineId::from("m-fork");
    assert_eq!(collector.ingest(&fork)?.deltas.cpu_ns, 100);
    // A different agent on the same machine has its own dedupe domain, so
    // (m-parent, a2, epoch 1, seq 0) is accepted, while the machine's source
    // baseline still advances the counter by 50.
    let mut other_agent = base.clone();
    other_agent.agent_id = AgentId::from("a2");
    other_agent.readings = vec![cpu("pid=1,start=2", 150)];
    let outcome = collector.ingest(&other_agent)?;
    assert_eq!(outcome.status.as_str(), "accepted");
    assert_eq!(outcome.deltas.cpu_ns, 50);

    assert_eq!(
        collector.usage("m-parent", None, None)?.unwrap().cpu_ns,
        150
    );
    assert_eq!(collector.usage("m-fork", None, None)?.unwrap().cpu_ns, 100);
    Ok(())
}

#[test]
fn cumulative_memory_above_i64_byte_ns_does_not_overflow_query() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let collector = collector_at(dir.path(), "meter.db", false)?;
    // 1 GB resident at 5 s intervals: each sample adds 5e18 byte-ns, so three
    // intervals exceed i64::MAX (9.22e18) while their byte-ms total is tiny.
    for seq in 0..4u64 {
        let s = sample(
            "m-mem",
            "a1",
            1,
            seq,
            1_000 + seq as i64 * 5_000,
            (1 + seq) * 5_000_000_000,
            RunState::Running,
            false,
            vec![mem(1_000_000_000)],
        );
        assert_eq!(collector.ingest(&s)?.status.as_str(), "accepted");
    }
    let usage = collector
        .usage("m-mem", None, None)?
        .expect("machine exists");
    // Three trapezoids of 1 GB * 5 s = 15 GB*s = 15e9 byte-seconds.
    assert_eq!(usage.memory_byte_seconds, 15_000_000_000);

    // A range filtering to the last two deltas avoids the overflow as well.
    let ranged = collector
        .usage("m-mem", Some(7_000), Some(20_000))?
        .expect("machine exists");
    assert_eq!(ranged.memory_byte_seconds, 10_000_000_000);
    Ok(())
}

#[test]
fn ingest_options_defaults_bound_gaps() {
    let opts = IngestOptions::default();
    assert_eq!(opts.sample_interval_ms, 5_000);
    assert_eq!(opts.max_gap_ns, 15_000_000_000);
    assert!(!opts.unsafe_disable_dedupe);
}
