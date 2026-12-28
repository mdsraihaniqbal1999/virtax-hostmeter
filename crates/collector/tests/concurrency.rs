//! C4 concurrency test: 8 parallel HTTP senders replaying the same ordered
//! stream. One SQLite writer must apply each sample exactly once, with no
//! `database is locked`, transport error or partial transaction.

use std::sync::{Arc, Barrier};
use std::thread;

use anyhow::{anyhow, Result};
use meter_collector::{spawn_server, CollectorConfig, IngestResponse};
use meter_core::{
    AgentId, ApplyOutcome, Epoch, Ledger, MachineId, RunState, Sample, Seq, SourceReading,
};

fn stream() -> Vec<Sample> {
    let mut cpu = 500u64;
    let mut rx = 1_000u64;
    let mut tx = 250u64;
    let mut samples = Vec::new();
    for i in 0..30u64 {
        cpu += 50 + i * 7;
        rx += 200 + i * 11;
        tx += 100 + i * 3;
        let gen = if i < 15 {
            "pid=1,start=1"
        } else {
            "pid=2,start=2"
        };
        samples.push(Sample {
            machine_id: MachineId::from("m-concurrent"),
            agent_id: AgentId::from("a1"),
            epoch: Epoch(1),
            seq: Seq(i),
            ts_ms: 1_000 + i as i64 * 5_000,
            mono_ns: (1 + i) * 5_000_000_000,
            state: RunState::Running,
            state_lost: false,
            readings: vec![
                SourceReading::cpu("pid", gen, cpu),
                SourceReading::memory("pid", gen, 10_000 + i * 100),
                SourceReading::net_rx("tap0", "if=1,name=virtax-xa", rx),
                SourceReading::net_tx("tap0", "if=1,name=virtax-xa", tx),
            ],
        });
    }
    samples
}

#[test]
fn eight_parallel_senders_apply_each_sample_once() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("concurrent.db");
    let server = spawn_server(CollectorConfig {
        db_path: db_path.clone(),
        listen: "127.0.0.1:0".parse()?,
        ..CollectorConfig::default()
    })?;
    let url = format!("{}/samples", server.url());
    let samples = Arc::new(stream());
    let expected = {
        let mut ledger = Ledger::default();
        for sample in samples.iter() {
            match ledger.apply(sample) {
                ApplyOutcome::Accepted { .. } => {}
                other => panic!("model unexpectedly rejected ordered sample: {other:?}"),
            }
        }
        ledger
    };

    let barrier = Arc::new(Barrier::new(8));
    let mut handles = Vec::new();
    for sender in 0..8 {
        let url = url.clone();
        let samples = Arc::clone(&samples);
        let barrier = Arc::clone(&barrier);
        handles.push(thread::spawn(move || -> Result<(u32, u32)> {
            let agent = ureq::AgentBuilder::new().build();
            let mut accepted = 0u32;
            let mut duplicate = 0u32;
            barrier.wait();
            for round in 0..2 {
                for (i, sample) in samples.iter().enumerate() {
                    let body = serde_json::to_string(sample)?;
                    let response = agent
                        .post(&url)
                        .set("Content-Type", "application/json")
                        .send_string(&body)
                        .map_err(|error| anyhow!("sender {sender} round {round} #{i}: {error}"))?;
                    let text = response.into_string()?;
                    let parsed: IngestResponse = serde_json::from_str(&text)?;
                    match parsed.status.as_str() {
                        "accepted" => accepted += 1,
                        "duplicate" => duplicate += 1,
                        other => {
                            return Err(anyhow!(
                                "sender {sender} round {round} #{i}: unexpected status {other}"
                            ))
                        }
                    }
                }
            }
            Ok((accepted, duplicate))
        }));
    }

    let mut accepted_total = 0u32;
    let mut duplicate_total = 0u32;
    for handle in handles {
        let (accepted, duplicate) = handle.join().expect("sender thread panicked")?;
        accepted_total += accepted;
        duplicate_total += duplicate;
    }
    assert_eq!(accepted_total, 30, "each sample accepted exactly once");
    assert_eq!(duplicate_total, 8 * 2 * 30 - 30);

    let usage: meter_collector::UsageResponse = {
        let text = ureq::get(&format!("{}/machines/m-concurrent/usage", server.url()))
            .call()?
            .into_string()?;
        serde_json::from_str(&text)?
    };
    let machine = MachineId::from("m-concurrent");
    let totals = expected.totals(&machine);
    assert_eq!(usage.cpu_ns as u128, totals.cpu_ns);
    assert_eq!(usage.net_rx_bytes as u128, totals.net_rx_bytes);
    assert_eq!(usage.net_tx_bytes as u128, totals.net_tx_bytes);
    assert_eq!(
        usage.memory_byte_seconds as u128,
        totals.memory_byte_ns / 1_000_000_000
    );
    assert_eq!(usage.samples_accepted, 30);
    assert_eq!(
        usage.updated_at_ms,
        expected.last_ts_ms(&machine).expect("last ts")
    );

    server.shutdown();

    // Reopen after server shutdown: durability and SQLite integrity.
    let conn = rusqlite::Connection::open(&db_path)?;
    let integrity: String = conn.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
    assert_eq!(integrity, "ok");
    let sample_rows: i64 = conn.query_row("SELECT COUNT(*) FROM samples", [], |r| r.get(0))?;
    assert_eq!(sample_rows, 30);
    let collector = meter_collector::Collector::open(&CollectorConfig {
        db_path,
        ..CollectorConfig::default()
    })?;
    assert_eq!(collector.usage("m-concurrent", None, None)?.unwrap(), usage);
    Ok(())
}
