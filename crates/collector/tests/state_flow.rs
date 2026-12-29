//! C5 state-tracker acceptance tests: fold fixtures through the real SQLite
//! ingest + usage query path, conserving time exactly.

use std::path::Path;

use anyhow::Result;
use meter_collector::{Collector, CollectorConfig, UsageResponse};
use meter_core::{AgentId, Epoch, MachineId, RunState, Sample, Seq, SourceReading};
use rusqlite::Connection;

fn collector_at(dir: &Path, name: &str) -> Result<Collector> {
    Collector::open(&CollectorConfig {
        db_path: dir.join(name),
        ..CollectorConfig::default()
    })
}

fn sample(seq: u64, ts_ms: i64, state: RunState, readings: Vec<SourceReading>) -> Sample {
    Sample {
        machine_id: MachineId::from("m-state"),
        agent_id: AgentId::from("a1"),
        epoch: Epoch(1),
        seq: Seq(seq),
        ts_ms,
        mono_ns: u64::try_from(ts_ms).unwrap_or(0) * 1_000_000,
        state,
        state_lost: false,
        readings,
    }
}

fn state_sample(seq: u64, ts_ms: i64, state: RunState) -> Sample {
    sample(seq, ts_ms, state, Vec::new())
}

fn ingest_all(collector: &Collector, samples: &[Sample]) -> Result<()> {
    for s in samples {
        assert_eq!(collector.ingest(s)?.status.as_str(), "accepted");
    }
    Ok(())
}

fn assert_conserved(usage: &UsageResponse, covered_ms: u64) {
    assert_eq!(
        usage.running_ms + usage.hibernated_ms + usage.unobserved_ms,
        covered_ms,
        "P5 conservation violated: {usage:?} expected covered {covered_ms}"
    );
    assert!(
        usage
            .running_ms
            .checked_add(usage.hibernated_ms)
            .and_then(|v| v.checked_add(usage.unobserved_ms))
            .is_some(),
        "state intervals overflowed"
    );
}

fn count(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |row| row.get(0)).unwrap()
}

#[test]
fn run_hibernate_run_and_range_clipping_conserve_time() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let collector = collector_at(dir.path(), "meter.db")?;
    let samples = vec![
        state_sample(0, 0, RunState::Running),
        state_sample(1, 5_000, RunState::Running),
        state_sample(2, 10_000, RunState::Hibernated),
        state_sample(3, 15_000, RunState::Hibernated),
        state_sample(4, 20_000, RunState::Running),
    ];
    ingest_all(&collector, &samples)?;

    let full = collector.usage("m-state", None, None)?.expect("exists");
    assert_eq!(full.running_ms, 10_000);
    assert_eq!(full.hibernated_ms, 10_000);
    assert_eq!(full.unobserved_ms, 0);
    assert_conserved(&full, 20_000);

    // Window covering 5 s running + 5 s hibernated.
    let clipped = collector
        .usage("m-state", Some(5_000), Some(15_000))?
        .expect("exists");
    assert_eq!(clipped.running_ms, 5_000);
    assert_eq!(clipped.hibernated_ms, 5_000);
    assert_eq!(clipped.unobserved_ms, 0);
    assert_conserved(&clipped, 10_000);

    // `to` before the first observation and `from` after the last both yield
    // empty coverage, never negative or invented time.
    let before = collector
        .usage("m-state", Some(-10_000), Some(-1))?
        .expect("exists");
    assert_conserved(&before, 0);
    let after = collector
        .usage("m-state", Some(30_000), Some(40_000))?
        .expect("exists");
    assert_conserved(&after, 0);

    // `to` after the last observation clamps coverage to the last observation.
    let tail = collector
        .usage("m-state", Some(15_000), Some(99_000))?
        .expect("exists");
    assert_eq!(tail.hibernated_ms, 5_000);
    assert_eq!(tail.running_ms, 0);
    assert_conserved(&tail, 5_000);
    Ok(())
}

#[test]
fn rapid_toggle_within_one_second_is_exact_and_bounded() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("meter.db");
    let collector = collector_at(dir.path(), "meter.db")?;
    let samples = vec![
        state_sample(0, 0, RunState::Running),
        state_sample(1, 250, RunState::Hibernated),
        state_sample(2, 1_000, RunState::Running),
    ];
    ingest_all(&collector, &samples)?;

    let usage = collector.usage("m-state", None, None)?.expect("exists");
    assert_eq!(usage.running_ms, 250);
    assert_eq!(usage.hibernated_ms, 750);
    assert_eq!(usage.unobserved_ms, 0);
    assert_conserved(&usage, 1_000);
    // Transition timing bounds: 250 ms and 750 ms, both clamped to gap.
    assert_eq!(usage.max_lost_ms, 750);
    let conn = Connection::open(&db_path)?;
    assert_eq!(
        count(
            &conn,
            "SELECT COUNT(*) FROM losses WHERE reason = 'state_transition_latency'"
        ),
        2
    );
    assert_eq!(
        count(
            &conn,
            "SELECT COUNT(*) FROM losses WHERE max_lost_ms > 5000"
        ),
        0
    );
    Ok(())
}

#[test]
fn duplicate_and_dedupe_off_replays_never_duplicate_state_events() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("meter.db");
    let samples = vec![
        state_sample(0, 0, RunState::Running),
        state_sample(1, 5_000, RunState::Hibernated),
        state_sample(2, 10_000, RunState::Running),
    ];
    let collector = collector_at(dir.path(), "meter.db")?;
    ingest_all(&collector, &samples)?;
    let before = collector.usage("m-state", None, None)?.expect("exists");
    assert_eq!(before.running_ms, 5_000);
    assert_eq!(before.hibernated_ms, 5_000);

    // Normal dedupe path: duplicate status, no state change.
    for s in &samples {
        assert_eq!(collector.ingest(s)?.status.as_str(), "duplicate");
    }
    let after_dupes = collector.usage("m-state", None, None)?.expect("exists");
    assert_eq!(after_dupes, before);

    // Negative-control path with dedupe disabled: deltas may double-count, but
    // state observations use their stable event_id and must not multiply.
    let unsafe_collector = Collector::open(&CollectorConfig {
        db_path: db_path.clone(),
        unsafe_disable_dedupe: true,
        ..CollectorConfig::default()
    })?;
    for s in &samples {
        assert_eq!(unsafe_collector.ingest(s)?.status.as_str(), "accepted");
    }
    let after_replay = unsafe_collector
        .usage("m-state", None, None)?
        .expect("exists");
    assert_eq!(after_replay.running_ms, before.running_ms);
    assert_eq!(after_replay.hibernated_ms, before.hibernated_ms);
    assert_eq!(after_replay.unobserved_ms, before.unobserved_ms);

    let conn = Connection::open(&db_path)?;
    assert_eq!(count(&conn, "SELECT COUNT(*) FROM state_events"), 3);
    Ok(())
}

#[test]
fn out_of_order_observations_fold_identically() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let ordered = collector_at(dir.path(), "ordered.db")?;
    ingest_all(
        &ordered,
        &[
            state_sample(0, 0, RunState::Running),
            state_sample(1, 5_000, RunState::Hibernated),
            state_sample(2, 10_000, RunState::Running),
        ],
    )?;
    let expected = ordered.usage("m-state", None, None)?.expect("exists");

    // Same observations delivered in a different timestamp order: seq rises
    // monotonically (so ingest accepts them) while ts is out of order.
    let shuffled = collector_at(dir.path(), "shuffled.db")?;
    ingest_all(
        &shuffled,
        &[
            state_sample(0, 10_000, RunState::Running),
            state_sample(1, 0, RunState::Running),
            state_sample(2, 5_000, RunState::Hibernated),
        ],
    )?;
    let actual = shuffled.usage("m-state", None, None)?.expect("exists");
    assert_eq!(actual.running_ms, expected.running_ms);
    assert_eq!(actual.hibernated_ms, expected.hibernated_ms);
    assert_eq!(actual.unobserved_ms, expected.unobserved_ms);
    assert_eq!(actual.running_ms, 5_000);
    assert_eq!(actual.hibernated_ms, 5_000);
    assert_conserved(&actual, 10_000);
    Ok(())
}

#[test]
fn missing_observations_become_unobserved_not_fabricated() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let collector = collector_at(dir.path(), "meter.db")?;
    // 0 -> 5 s -> 25 s -> 30 s. The 20 s gap exceeds max_gap (15 s): only one
    // 5 s interval is attributed to Running, the remaining 15 s is unobserved.
    let samples = vec![
        state_sample(0, 0, RunState::Running),
        state_sample(1, 5_000, RunState::Running),
        state_sample(2, 25_000, RunState::Hibernated),
        state_sample(3, 30_000, RunState::Hibernated),
    ];
    ingest_all(&collector, &samples)?;

    let usage = collector.usage("m-state", None, None)?.expect("exists");
    assert_eq!(usage.running_ms, 10_000);
    assert_eq!(usage.hibernated_ms, 5_000);
    assert_eq!(usage.unobserved_ms, 15_000);
    assert_conserved(&usage, 30_000);

    // A window entirely inside the blind spot is unobserved, not running.
    let blind = collector
        .usage("m-state", Some(15_000), Some(20_000))?
        .expect("exists");
    assert_eq!(blind.running_ms, 0);
    assert_eq!(blind.hibernated_ms, 0);
    assert_eq!(blind.unobserved_ms, 5_000);
    assert_conserved(&blind, 5_000);

    // The state change across the gap is still registered as one transition.
    let conn = Connection::open(dir.path().join("meter.db"))?;
    assert_eq!(
        count(
            &conn,
            "SELECT COUNT(*) FROM losses WHERE reason = 'state_transition_latency'"
        ),
        1
    );
    Ok(())
}

#[test]
fn same_timestamp_conflict_is_rejected_with_anomaly() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("meter.db");
    let collector = collector_at(dir.path(), "meter.db")?;
    ingest_all(
        &collector,
        &[
            state_sample(0, 1_000, RunState::Running),
            // Conflicting state for the same machine at the same instant.
            state_sample(1, 1_000, RunState::Hibernated),
        ],
    )?;

    let conn = Connection::open(&db_path)?;
    assert_eq!(count(&conn, "SELECT COUNT(*) FROM state_events"), 1);
    assert_eq!(
        count(
            &conn,
            "SELECT COUNT(*) FROM anomalies WHERE kind = 'state_conflict'"
        ),
        1
    );
    let detail: String = conn.query_row(
        "SELECT detail FROM anomalies WHERE kind = 'state_conflict'",
        [],
        |row| row.get(0),
    )?;
    assert!(detail.contains("running"), "detail: {detail}");
    assert!(detail.contains("hibernated"), "detail: {detail}");
    Ok(())
}

fn cpu(pid: &str, gen: &str, value: u64) -> SourceReading {
    SourceReading::cpu(pid, gen, value)
}

#[test]
fn hibernate_wake_new_generations_do_not_create_mega_delta() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("meter.db");
    let collector = collector_at(dir.path(), "meter.db")?;
    let tap = "virtax-xaaa";
    let old_gen = "if=1,name=virtax-xaaa";
    let new_gen = "if=2,name=virtax-xaaa";
    let mb = 200_000_000u64;

    let samples = vec![
        // Running before hibernate.
        sample(
            0,
            0,
            RunState::Running,
            vec![
                cpu("pid=100", "pid=100,start=1", 1_000_000_000),
                SourceReading::memory("pid=100", "pid=100,start=1", mb),
                SourceReading::net_rx(tap, old_gen, 1_000),
                SourceReading::net_tx(tap, old_gen, 500),
            ],
        ),
        sample(
            1,
            5_000,
            RunState::Running,
            vec![
                cpu("pid=100", "pid=100,start=1", 1_100_000_000),
                SourceReading::memory("pid=100", "pid=100,start=1", mb),
                SourceReading::net_rx(tap, old_gen, 1_100),
                SourceReading::net_tx(tap, old_gen, 600),
            ],
        ),
        // Hibernated: VMM and tap are gone, so samples carry no readings.
        state_sample(2, 10_000, RunState::Hibernated),
        state_sample(3, 15_000, RunState::Hibernated),
        // Wake: new VMM pid and new tap ifindex; counters restarted from zero.
        sample(
            4,
            20_000,
            RunState::Running,
            vec![
                cpu("pid=200", "pid=200,start=2", 50_000_000),
                SourceReading::memory("pid=200", "pid=200,start=2", mb),
                SourceReading::net_rx(tap, new_gen, 40),
                SourceReading::net_tx(tap, new_gen, 20),
            ],
        ),
        sample(
            5,
            25_000,
            RunState::Running,
            vec![
                cpu("pid=200", "pid=200,start=2", 150_000_000),
                SourceReading::memory("pid=200", "pid=200,start=2", mb),
                SourceReading::net_rx(tap, new_gen, 100),
                SourceReading::net_tx(tap, new_gen, 60),
            ],
        ),
    ];
    ingest_all(&collector, &samples)?;

    let usage = collector.usage("m-state", None, None)?.expect("exists");
    // 1.0 + 0.1 + 0.05 (new VMM first reading) + 0.1 = 1.25 s.
    assert_eq!(usage.cpu_ns, 1_250_000_000);
    assert_eq!(usage.net_rx_bytes, 1_000 + 100 + 40 + 60);
    assert_eq!(usage.net_tx_bytes, 500 + 100 + 20 + 40);
    // Memory integrates only across Running -> Running intervals; the two
    // hibernate/wake transition intervals are left unobserved and logged as
    // hibernate_gap losses instead of running the trapezoid through hibernate.
    assert_eq!(usage.memory_byte_seconds, 2_000_000_000);
    assert_eq!(usage.running_ms, 15_000);
    assert_eq!(usage.hibernated_ms, 10_000);
    assert_eq!(usage.unobserved_ms, 0);
    assert_conserved(&usage, 25_000);

    let conn = Connection::open(&db_path)?;
    // Only the net counters changed generation; the new VMM pid is a new
    // source key (first-seen, no counter anomaly).
    assert_eq!(
        count(
            &conn,
            "SELECT COUNT(*) FROM anomalies WHERE kind = 'generation_changed'"
        ),
        2
    );
    assert_eq!(
        count(
            &conn,
            "SELECT COUNT(*) FROM anomalies WHERE kind = 'counter_went_backwards'"
        ),
        0
    );
    assert_eq!(
        count(
            &conn,
            "SELECT COUNT(*) FROM anomalies WHERE kind = 'counter_rose_while_hibernated'"
        ),
        0
    );
    assert_eq!(
        count(
            &conn,
            "SELECT COUNT(*) FROM losses WHERE reason = 'state_transition_latency'"
        ),
        2
    );
    assert_eq!(
        count(
            &conn,
            "SELECT COUNT(*) FROM losses WHERE reason = 'hibernate_gap'"
        ),
        2
    );
    let max_hibernate_gap: i64 = conn.query_row(
        "SELECT MAX(max_lost_ms) FROM losses WHERE reason = 'hibernate_gap'",
        [],
        |r| r.get(0),
    )?;
    assert!(max_hibernate_gap <= 5_000, "max bound {max_hibernate_gap}");
    // Every single delta is small: no reset-to-zero mega-delta on wake.
    let max_cpu_delta: i64 = conn.query_row("SELECT MAX(cpu_ns) FROM deltas", [], |r| r.get(0))?;
    assert!(
        max_cpu_delta <= 1_000_000_000,
        "max cpu delta {max_cpu_delta}"
    );
    Ok(())
}

#[test]
fn randomized_streams_conserve_state_time() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let collector = collector_at(dir.path(), "meter.db")?;
    let states = [
        RunState::Running,
        RunState::Running,
        RunState::Hibernated,
        RunState::Unknown,
    ];
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        seed >> 33
    };
    let mut ts = 0i64;
    let mut event_count = 0u64;
    for seq in 0..120u64 {
        let step = match next() % 12 {
            0 => 20_000 + (next() % 5_000) as i64,
            1..=3 => 1 + (next() % 2_000) as i64,
            _ => 4_500 + (next() % 1_000) as i64,
        };
        ts += step;
        let state = states[(next() % states.len() as u64) as usize];
        collector.ingest(&state_sample(seq, ts, state))?;
        event_count += 1;
    }
    let usage = collector.usage("m-state", None, None)?.expect("exists");
    // Every sub-window must conserve its own clipped covered span and must
    // never exceed the full-span totals.
    let conn = Connection::open(dir.path().join("meter.db"))?;
    let first_ts: i64 = conn.query_row("SELECT MIN(ts_ms) FROM state_events", [], |r| r.get(0))?;
    let last_ts: i64 = conn.query_row("SELECT MAX(ts_ms) FROM state_events", [], |r| r.get(0))?;
    let full_cover = u64::try_from(last_ts - first_ts).unwrap();
    assert!(full_cover > 0);
    assert_eq!(
        usage.running_ms + usage.hibernated_ms + usage.unobserved_ms,
        full_cover,
        "full-span conservation"
    );
    assert!(usage.unobserved_ms > 0, "stream should include gaps");
    if event_count > 0 {
        for (from, to) in [
            (1_000i64, 30_000i64),
            (20_000, 120_000),
            (0, ts - 1),
            (ts + 100, ts + 200),
        ] {
            let window = collector
                .usage("m-state", Some(from), Some(to))?
                .expect("exists");
            let covered = (to.min(last_ts) - from.max(first_ts)).max(0) as u64;
            assert_conserved(&window, covered);
            assert!(window.running_ms <= usage.running_ms);
            assert!(window.hibernated_ms <= usage.hibernated_ms);
            assert!(window.unobserved_ms <= usage.unobserved_ms);
        }
    }
    Ok(())
}
