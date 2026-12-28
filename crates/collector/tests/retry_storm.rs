//! C4 retry-storm test: 1x delivery vs 5x overlapping/replayed delivery produce
//! identical deduped totals; `--unsafe-disable-dedupe` strictly exceeds them.

use anyhow::Result;
use meter_collector::{Collector, CollectorConfig};
use meter_core::{AgentId, Epoch, MachineId, RunState, Sample, Seq, SourceReading};

fn stream(count: u64) -> Vec<Sample> {
    let mut cpu = 1_000u64;
    let mut rx = 2_000u64;
    let mut tx = 500u64;
    let mut samples = Vec::new();
    for i in 0..count {
        cpu += 100 + (i * 37) % 900;
        rx += 500 + (i * 53) % 4_000;
        tx += 200 + (i * 29) % 2_000;
        let mem = 50_000 + (i * 997) % 30_000;
        let gen = format!("pid=1,start={}", 1 + i / 25);
        samples.push(Sample {
            machine_id: MachineId::from("m-storm"),
            agent_id: AgentId::from("a1"),
            epoch: Epoch(1),
            seq: Seq(i),
            ts_ms: 1_000 + i as i64 * 5_000,
            mono_ns: (1 + i) * 5_000_000_000,
            state: RunState::Running,
            state_lost: false,
            readings: vec![
                SourceReading::cpu("pid=1", gen.clone(), cpu),
                SourceReading::memory("pid=1", gen, mem),
                SourceReading::net_rx("tap0", "if=1,name=virtax-xa", rx),
                SourceReading::net_tx("tap0", "if=1,name=virtax-xa", tx),
            ],
        });
    }
    samples
}

fn shuffled_indices(count: usize, seed: u64) -> Vec<usize> {
    let mut indices: Vec<usize> = (0..count).collect();
    let mut state = seed;
    for i in (1..count).rev() {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let j = ((state >> 33) as usize) % (i + 1);
        indices.swap(i, j);
    }
    indices
}

#[test]
fn five_times_replay_matches_once_and_dedupe_off_exceeds() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let samples = stream(100);

    let deduped = Collector::open(&CollectorConfig {
        db_path: dir.path().join("deduped.db"),
        ..CollectorConfig::default()
    })?;
    for s in &samples {
        assert_eq!(deduped.ingest(s)?.status.as_str(), "accepted");
    }
    let once = deduped.usage("m-storm", None, None)?.expect("exists");

    for seed in [1u64, 2, 3, 4] {
        for index in shuffled_indices(samples.len(), seed) {
            let outcome = deduped.ingest(&samples[index])?;
            assert_eq!(outcome.status.as_str(), "duplicate", "replay of {index}");
            assert_eq!(outcome.deltas.cpu_ns, 0);
            assert_eq!(outcome.deltas.memory_byte_ns, 0);
        }
    }
    let five_times = deduped.usage("m-storm", None, None)?.expect("exists");
    assert_eq!(once, five_times, "replays must not change any field");

    // Negative control: replay the exact same 100 samples four more times
    // into a dedupe-disabled collector. Totals must strictly exceed 1x.
    let unsafe_collector = Collector::open(&CollectorConfig {
        db_path: dir.path().join("unsafe.db"),
        unsafe_disable_dedupe: true,
        ..CollectorConfig::default()
    })?;
    for s in &samples {
        assert_eq!(unsafe_collector.ingest(s)?.status.as_str(), "accepted");
    }
    let unsafe_once = unsafe_collector
        .usage("m-storm", None, None)?
        .expect("exists");
    assert_eq!(unsafe_once.cpu_ns, once.cpu_ns);
    for seed in [11u64, 12, 13, 14] {
        for index in shuffled_indices(samples.len(), seed) {
            assert_eq!(
                unsafe_collector.ingest(&samples[index])?.status.as_str(),
                "accepted"
            );
        }
    }
    let unsafe_five = unsafe_collector
        .usage("m-storm", None, None)?
        .expect("exists");
    assert!(
        unsafe_five.cpu_ns > once.cpu_ns,
        "dedupe-off CPU {} must exceed deduped {}",
        unsafe_five.cpu_ns,
        once.cpu_ns
    );
    assert!(unsafe_five.net_rx_bytes > once.net_rx_bytes);
    assert!(unsafe_five.net_tx_bytes > once.net_tx_bytes);
    assert!(unsafe_five.memory_byte_seconds > once.memory_byte_seconds);
    Ok(())
}
