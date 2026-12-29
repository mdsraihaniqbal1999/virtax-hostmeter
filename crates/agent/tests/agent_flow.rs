//! C3 acceptance tests: sampler, write-ahead state, bounded spool, sender,
//! crash/restart semantics and a C2 -> C3 discovery seam.
//!
//! Every test runs against a private copy of the real captured fixtures, an
//! injected clock and an in-memory collector backed by `meter_core::Ledger`.
//! The ledger is the executable specification for the collector's dedupe and
//! delta rules, so "no double count" assertions exercise the real C1 rules.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use meter_agent::{
    AgentConfig, AgentRunner, AgentStateFile, Clock, FixtureAdapter, LoadStatus, MachineInfo,
    MetadataSource, Transport,
};
use meter_core::{
    AgentId, ApplyOutcome, Deltas, Epoch, Ledger, MachineId, RunState, Sample, Seq, SourceKind,
    SourceReading,
};

const M1: &str = "mch_9eb5857f020203808e05";
const TAP: &str = "virtax-xb7fbf67";
const PID: u32 = 14895;
const SPARE_PID: u32 = 8914;

fn fixture_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn copy_dir_all(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let target = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_all(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// Copy the captured M1 process/tap plus one real spare VMM into a temp dir so
/// tests can mutate counters without touching the checked-in fixtures.
fn host_fixture(dir: &Path) -> (PathBuf, PathBuf) {
    let fixtures = fixture_root();
    let proc_root = dir.join("proc");
    let sys_class_net = dir.join("sys/class/net");
    copy_dir_all(
        &fixtures.join("proc").join(PID.to_string()),
        &proc_root.join(PID.to_string()),
    )
    .unwrap();
    copy_dir_all(
        &fixtures.join("proc").join(SPARE_PID.to_string()),
        &proc_root.join(SPARE_PID.to_string()),
    )
    .unwrap();
    copy_dir_all(
        &fixtures.join("sys/class/net").join(TAP),
        &sys_class_net.join(TAP),
    )
    .unwrap();
    (proc_root, sys_class_net)
}

fn m1_metadata(phase: &str) -> FixtureAdapter {
    FixtureAdapter::new(
        vec![MachineInfo::from_phase(
            M1,
            Some("meter-m1".into()),
            Some("worker-0".into()),
            phase,
        )],
        BTreeMap::from([(TAP.to_owned(), M1.to_owned())]),
    )
}

fn test_config(state_dir: &Path, proc_root: &Path, sys_class_net: &Path) -> AgentConfig {
    AgentConfig {
        proc_root: proc_root.to_path_buf(),
        sys_class_net: sys_class_net.to_path_buf(),
        tap_prefix: "virtax-x".to_owned(),
        clk_tck: 100,
        worker_id: "worker-test".to_owned(),
        interval_ms: 50,
        collector_url: "http://127.0.0.1:1".to_owned(),
        state_dir: state_dir.to_path_buf(),
        token_file: None,
        vx_bin: "vx".to_owned(),
        journal_unit: "virtax-worker".to_owned(),
        spool_max_age_ms: 3_600_000,
        spool_max_bytes: 16 * 1024 * 1024,
        retry_initial_ms: 5,
        retry_max_ms: 20,
        http_timeout_ms: 200,
        once: false,
    }
}

struct FakeClock {
    wall_ms: AtomicI64,
    mono_ns: AtomicU64,
}

impl FakeClock {
    fn new(wall_ms: i64) -> Self {
        Self {
            wall_ms: AtomicI64::new(wall_ms),
            mono_ns: AtomicU64::new((wall_ms as u64) * 1_000_000),
        }
    }

    fn advance_ms(&self, delta: i64) {
        self.wall_ms.fetch_add(delta, Ordering::SeqCst);
        self.mono_ns
            .fetch_add((delta as u64) * 1_000_000, Ordering::SeqCst);
    }
}

impl Clock for FakeClock {
    fn wall_ms(&self) -> i64 {
        self.wall_ms.load(Ordering::SeqCst)
    }

    fn mono_ns(&self) -> u64 {
        self.mono_ns.load(Ordering::SeqCst)
    }
}

/// In-memory collector: applies every accepted sample to the pure core ledger.
struct LedgerTransport {
    accept: AtomicBool,
    attempts: AtomicUsize,
    ledger: Mutex<Ledger>,
    outcomes: Mutex<Vec<(Sample, ApplyOutcome)>>,
}

impl LedgerTransport {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            accept: AtomicBool::new(true),
            attempts: AtomicUsize::new(0),
            ledger: Mutex::new(Ledger::default()),
            outcomes: Mutex::new(Vec::new()),
        })
    }

    fn set_accept(&self, accept: bool) {
        self.accept.store(accept, Ordering::SeqCst);
    }

    fn totals(&self, machine_id: &MachineId) -> Deltas {
        self.ledger.lock().unwrap().totals(machine_id)
    }

    fn samples_accepted(&self, machine_id: &MachineId) -> u64 {
        self.ledger.lock().unwrap().samples_accepted(machine_id)
    }

    fn outcomes(&self) -> Vec<(Sample, ApplyOutcome)> {
        self.outcomes.lock().unwrap().clone()
    }

    fn outcome_for(&self, epoch: Epoch, seq: Seq) -> Option<ApplyOutcome> {
        self.outcomes
            .lock()
            .unwrap()
            .iter()
            .find(|(sample, _)| sample.epoch == epoch && sample.seq == seq)
            .map(|(_, outcome)| outcome.clone())
    }

    fn delivered_keys(&self) -> Vec<(u64, u64)> {
        self.outcomes
            .lock()
            .unwrap()
            .iter()
            .map(|(sample, _)| (sample.epoch.get(), sample.seq.get()))
            .collect()
    }
}

impl Transport for LedgerTransport {
    fn send(&self, sample: &Sample) -> Result<()> {
        self.attempts.fetch_add(1, Ordering::SeqCst);
        if !self.accept.load(Ordering::SeqCst) {
            bail!("simulated collector outage");
        }
        let outcome = self.ledger.lock().unwrap().apply(sample);
        self.outcomes
            .lock()
            .unwrap()
            .push((sample.clone(), outcome));
        Ok(())
    }
}

fn wait_until(timeout: Duration, mut predicate: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if predicate() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(2));
    }
}

fn wait_drained(runner: &AgentRunner) {
    assert!(
        runner.wait_drained(Duration::from_secs(3)),
        "spool did not drain; {} samples left",
        runner.spool_len()
    );
}

fn reading<'a>(sample: &'a Sample, kind: SourceKind, key: &str) -> &'a SourceReading {
    sample
        .readings
        .iter()
        .find(|r| r.kind == kind && r.key == key)
        .unwrap_or_else(|| panic!("missing reading kind={kind:?} key={key}"))
}

fn read_u64(path: &Path) -> u64 {
    fs::read_to_string(path)
        .unwrap()
        .trim()
        .parse::<u64>()
        .unwrap()
}

fn write_value(path: &Path, value: impl std::fmt::Display) {
    fs::write(path, format!("{value}\n")).unwrap();
}

fn stat_fields(text: &str) -> (String, Vec<String>) {
    let line = text.lines().next().unwrap();
    let close = line.rfind(')').unwrap();
    let prefix = line[..=close].to_owned();
    let fields = line[close + 1..]
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    (prefix, fields)
}

fn read_cpu_ticks(proc_root: &Path) -> u64 {
    let text = fs::read_to_string(proc_root.join(PID.to_string()).join("stat")).unwrap();
    let (_, fields) = stat_fields(&text);
    fields[11].parse::<u64>().unwrap() + fields[12].parse::<u64>().unwrap()
}

fn read_starttime(proc_root: &Path) -> u64 {
    let text = fs::read_to_string(proc_root.join(PID.to_string()).join("stat")).unwrap();
    let (_, fields) = stat_fields(&text);
    fields[19].parse::<u64>().unwrap()
}

fn set_cpu_ticks_and_start(proc_root: &Path, cpu_ticks: u64, starttime: u64) {
    let path = proc_root.join(PID.to_string()).join("stat");
    let text = fs::read_to_string(&path).unwrap();
    let (prefix, mut fields) = stat_fields(&text);
    fields[11] = cpu_ticks.to_string();
    fields[12] = "0".to_owned();
    fields[19] = starttime.to_string();
    fs::write(&path, format!("{prefix} {}\n", fields.join(" "))).unwrap();
}

fn read_pss_kb(proc_root: &Path) -> u64 {
    let text = fs::read_to_string(proc_root.join(PID.to_string()).join("smaps_rollup")).unwrap();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("Pss:") {
            return rest.split_whitespace().next().unwrap().parse().unwrap();
        }
    }
    panic!("fixture smaps_rollup has no Pss line");
}

fn set_pss_kb(proc_root: &Path, pss_kb: u64) {
    let path = proc_root.join(PID.to_string()).join("smaps_rollup");
    let text = fs::read_to_string(&path).unwrap();
    let mut out = String::with_capacity(text.len());
    let mut replaced = false;
    for line in text.lines() {
        if line.starts_with("Pss:") {
            out.push_str(&format!("Pss: {pss_kb} kB\n"));
            replaced = true;
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    assert!(replaced, "fixture smaps_rollup had no Pss line");
    fs::write(&path, out).unwrap();
}

fn tap_dir(sys_class_net: &Path) -> PathBuf {
    sys_class_net.join(TAP)
}

fn read_tap_counters(sys_class_net: &Path) -> (u64, u64) {
    let dir = tap_dir(sys_class_net);
    (
        read_u64(&dir.join("statistics/rx_bytes")),
        read_u64(&dir.join("statistics/tx_bytes")),
    )
}

fn set_tap(sys_class_net: &Path, ifindex: u32, host_rx: u64, host_tx: u64) {
    let dir = tap_dir(sys_class_net);
    write_value(&dir.join("ifindex"), ifindex);
    write_value(&dir.join("statistics/rx_bytes"), host_rx);
    write_value(&dir.join("statistics/tx_bytes"), host_tx);
}

fn read_state(state_dir: &Path) -> AgentStateFile {
    let text = fs::read_to_string(state_dir.join("state.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

#[test]
fn seq_is_monotonic_epoch_bumps_and_state_survives_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let (proc_root, sys_class_net) = host_fixture(tmp.path());
    let state_dir = tmp.path().join("state");
    let clock = Arc::new(FakeClock::new(1_700_000_000_000));
    let transport = LedgerTransport::new();
    let config = test_config(&state_dir, &proc_root, &sys_class_net);
    let metadata = m1_metadata("running");
    let machine_id = MachineId::from(M1);

    let mut runner = AgentRunner::new(config.clone(), clock.clone(), transport.clone()).unwrap();
    assert_eq!(runner.load_status(), LoadStatus::Fresh);
    let epoch1 = runner.epoch();
    assert_eq!(epoch1, 1_700_000_000_000);

    // Tick 1: fresh state means "state lost" and zero hard deltas while the
    // collector establishes baselines.
    let out1 = runner.tick(&metadata).unwrap();
    assert_eq!(out1.samples.len(), 1);
    let sample1 = &out1.samples[0];
    assert_eq!(sample1.machine_id, machine_id);
    assert_eq!(sample1.agent_id, AgentId::from("worker-test"));
    assert_eq!(sample1.epoch, Epoch(epoch1));
    assert_eq!(sample1.seq, Seq(0));
    assert!(sample1.state_lost);
    assert_eq!(sample1.state, RunState::Running);
    // C2 -> C3 seam: every fixture source maps to M1, the spare is reported,
    // and nothing is unmapped.
    assert_eq!(out1.spare_pids, vec![SPARE_PID]);
    assert!(out1.unmapped_pids.is_empty());
    assert!(out1.unmapped_taps.is_empty());
    let keys: BTreeSet<(SourceKind, String)> = sample1
        .readings
        .iter()
        .map(|r| (r.kind, r.key.clone()))
        .collect();
    assert_eq!(keys.len(), 4, "cpu+mem+tap rx+tx");
    assert_eq!(sample1.readings.len(), 4);
    wait_drained(&runner);
    match transport.outcome_for(Epoch(epoch1), Seq(0)).unwrap() {
        ApplyOutcome::Accepted {
            deltas,
            low_baselines,
            ..
        } => {
            assert_eq!(deltas, Deltas::default());
            assert_eq!(low_baselines.len(), sample1.readings.len());
        }
        other => panic!("unexpected first outcome: {other:?}"),
    }
    assert_eq!(transport.totals(&machine_id), Deltas::default());

    // Tick 2: normal counter growth after baselines exist.
    let cpu0 = read_cpu_ticks(&proc_root);
    set_cpu_ticks_and_start(&proc_root, cpu0 + 100, read_starttime(&proc_root));
    let pss0 = read_pss_kb(&proc_root);
    set_pss_kb(&proc_root, pss0 + 100);
    let (host_rx0, host_tx0) = read_tap_counters(&sys_class_net);
    set_tap(&sys_class_net, 8, host_rx0 + 1_234, host_tx0 + 4_321);
    clock.advance_ms(5_000);

    let out2 = runner.tick(&metadata).unwrap();
    let sample2 = &out2.samples[0];
    assert_eq!(sample2.epoch, Epoch(epoch1));
    assert_eq!(sample2.seq, Seq(1));
    assert!(!sample2.state_lost);
    wait_drained(&runner);
    let pss1 = pss0 + 100;
    let expected_mem = (u128::from(pss0 + pss1) * 1024 * 5_000_000_000u128) / 2;
    match transport.outcome_for(Epoch(epoch1), Seq(1)).unwrap() {
        ApplyOutcome::Accepted {
            deltas,
            low_baselines,
            anomalies,
        } => {
            assert!(low_baselines.is_empty());
            assert!(anomalies.is_empty());
            // 100 ticks at USER_HZ=100 is 1 s = 1e9 ns.
            assert_eq!(deltas.cpu_ns, 1_000_000_000);
            // Machine tx = host tap rx; machine rx = host tap tx.
            assert_eq!(deltas.net_tx_bytes, 1_234);
            assert_eq!(deltas.net_rx_bytes, 4_321);
            assert_eq!(deltas.memory_byte_ns, expected_mem);
            assert_eq!(deltas.unobserved_ns, 0);
        }
        other => panic!("unexpected second outcome: {other:?}"),
    }
    assert_eq!(transport.totals(&machine_id).cpu_ns, 1_000_000_000);

    // Graceful stop writes the clean-shutdown marker and drains the spool.
    runner.shutdown().unwrap();
    assert_eq!(runner.spool_len(), 0);
    drop(runner);
    let state_after_run = read_state(&state_dir);
    assert_eq!(state_after_run.epoch, epoch1);
    assert_eq!(state_after_run.seqs.get(M1).copied(), Some(2));
    assert!(state_after_run.clean_shutdown);
    assert!(!state_after_run.pending_lost_all);

    // Restart: epoch bumps, seq continues, and a clean restart is not lost.
    clock.advance_ms(1_000);
    let mut runner2 = AgentRunner::new(config.clone(), clock.clone(), transport.clone()).unwrap();
    assert_eq!(runner2.load_status(), LoadStatus::ResumedClean);
    assert_eq!(runner2.epoch(), epoch1 + 1);

    let cpu1 = read_cpu_ticks(&proc_root);
    set_cpu_ticks_and_start(&proc_root, cpu1 + 10, read_starttime(&proc_root));
    let (host_rx1, host_tx1) = read_tap_counters(&sys_class_net);
    set_tap(&sys_class_net, 8, host_rx1 + 11, host_tx1 + 22);
    clock.advance_ms(5_000);

    let out3 = runner2.tick(&metadata).unwrap();
    let sample3 = &out3.samples[0];
    assert_eq!(sample3.epoch, Epoch(epoch1 + 1));
    assert_eq!(sample3.seq, Seq(2));
    assert!(!sample3.state_lost);
    wait_drained(&runner2);
    match transport.outcome_for(Epoch(epoch1 + 1), Seq(2)).unwrap() {
        ApplyOutcome::Accepted {
            deltas,
            low_baselines,
            anomalies,
        } => {
            assert!(low_baselines.is_empty());
            assert!(anomalies.is_empty());
            assert_eq!(deltas.cpu_ns, 100_000_000);
            assert_eq!(deltas.net_tx_bytes, 11);
            assert_eq!(deltas.net_rx_bytes, 22);
        }
        other => panic!("unexpected restart outcome: {other:?}"),
    }
    runner2.shutdown().unwrap();
    assert_eq!(transport.samples_accepted(&machine_id), 3);
    assert_eq!(read_state(&state_dir).seqs.get(M1).copied(), Some(3));
    assert_eq!(read_state(&state_dir).epoch, epoch1 + 1);
}

#[test]
fn crash_before_state_save_sends_nothing_and_next_start_reports_loss() {
    struct FailingMetadata;
    impl MetadataSource for FailingMetadata {
        fn machines(&self) -> Result<Vec<MachineInfo>> {
            Err(anyhow!("simulated metadata failure before state save"))
        }
        fn tap_mappings(&self) -> Result<BTreeMap<String, String>> {
            Ok(BTreeMap::new())
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let (proc_root, sys_class_net) = host_fixture(tmp.path());
    let state_dir = tmp.path().join("state");
    let clock = Arc::new(FakeClock::new(1_700_000_000_000));
    let transport = LedgerTransport::new();
    let config = test_config(&state_dir, &proc_root, &sys_class_net);
    let metadata = m1_metadata("running");

    let mut runner = AgentRunner::new(config.clone(), clock.clone(), transport.clone()).unwrap();
    assert_eq!(runner.load_status(), LoadStatus::Fresh);
    let first_epoch = runner.epoch();
    // The tick fails before any state save or spool append.
    assert!(runner.tick(&FailingMetadata).is_err());
    assert_eq!(runner.spool_len(), 0);
    let state_file = read_state(&state_dir);
    assert!(state_file.seqs.is_empty());
    assert!(!state_file.clean_shutdown);
    // Simulate kill -9: do not mark clean.
    runner.abort();
    drop(runner);
    assert!(transport.outcomes().is_empty());

    // Next start sees the dirty state, bumps the epoch, and marks loss.
    clock.advance_ms(1_000);
    let mut runner2 = AgentRunner::new(config, clock, transport.clone()).unwrap();
    assert_eq!(runner2.load_status(), LoadStatus::ResumedAfterCrash);
    assert_eq!(runner2.epoch(), first_epoch + 1);
    let out = runner2.tick(&metadata).unwrap();
    assert_eq!(out.samples[0].seq, Seq(0));
    assert!(out.samples[0].state_lost);
    wait_drained(&runner2);
    // Only the post-restart tick was ever delivered; the failed tick left no
    // phantom sample and the ledger sees exactly one accepted sample.
    assert_eq!(transport.delivered_keys(), vec![(first_epoch + 1, 0)]);
    assert_eq!(
        transport.samples_accepted(&MachineId::from(M1)),
        1,
        "no phantom sample from the failed tick"
    );
    match transport
        .outcome_for(Epoch(first_epoch + 1), Seq(0))
        .unwrap()
    {
        ApplyOutcome::Accepted {
            deltas,
            low_baselines,
            ..
        } => {
            assert_eq!(deltas, Deltas::default());
            assert!(!low_baselines.is_empty());
        }
        other => panic!("unexpected outcome: {other:?}"),
    }
    runner2.shutdown().unwrap();
}

#[test]
fn crash_after_state_save_replays_spool_and_dedupes_without_double_count() {
    let tmp = tempfile::tempdir().unwrap();
    let (proc_root, sys_class_net) = host_fixture(tmp.path());
    let state_dir = tmp.path().join("state");
    let clock = Arc::new(FakeClock::new(1_700_000_000_000));
    let transport = LedgerTransport::new();
    let config = test_config(&state_dir, &proc_root, &sys_class_net);
    let metadata = m1_metadata("running");
    let machine_id = MachineId::from(M1);

    // Tick 1 succeeds and establishes baselines.
    let mut runner = AgentRunner::new(config.clone(), clock.clone(), transport.clone()).unwrap();
    let epoch1 = runner.epoch();
    runner.tick(&metadata).unwrap();
    wait_drained(&runner);

    // Collector goes down, counters advance, tick 2 is state-saved + spooled.
    transport.set_accept(false);
    let cpu0 = read_cpu_ticks(&proc_root);
    set_cpu_ticks_and_start(&proc_root, cpu0 + 25, read_starttime(&proc_root));
    let (host_rx0, host_tx0) = read_tap_counters(&sys_class_net);
    set_tap(&sys_class_net, 8, host_rx0 + 500, host_tx0 + 700);
    clock.advance_ms(5_000);
    let out2 = runner.tick(&metadata).unwrap();
    let crashed_sample = out2.samples[0].clone();
    assert_eq!(crashed_sample.epoch, Epoch(epoch1));
    assert_eq!(crashed_sample.seq, Seq(1));
    assert!(!crashed_sample.state_lost);
    assert!(
        wait_until(Duration::from_secs(2), || transport
            .attempts
            .load(Ordering::SeqCst)
            >= 2),
        "sender never attempted the spooled sample"
    );
    assert_eq!(runner.spool_len(), 1);
    assert_eq!(read_state(&state_dir).seqs.get(M1).copied(), Some(2));
    assert!(!read_state(&state_dir).clean_shutdown);
    // Hard kill: leave dirty state and the unacked spool entry on disk.
    runner.abort();
    drop(runner);

    // Collector recovers; the next start replays the exact same (epoch, seq).
    transport.set_accept(true);
    clock.advance_ms(1_000);
    let mut runner2 = AgentRunner::new(config, clock.clone(), transport.clone()).unwrap();
    assert_eq!(runner2.load_status(), LoadStatus::ResumedAfterCrash);
    let epoch2 = runner2.epoch();
    assert_eq!(epoch2, epoch1 + 1);
    wait_drained(&runner2);
    let replayed = transport
        .outcomes()
        .into_iter()
        .find(|(sample, _)| sample.epoch == Epoch(epoch1) && sample.seq == Seq(1))
        .expect("spooled sample was not replayed after restart");
    assert_eq!(replayed.0.readings, crashed_sample.readings);
    assert_eq!(
        transport.samples_accepted(&machine_id),
        2,
        "tick 1 + replayed tick 2"
    );
    let totals_after_replay = transport.totals(&machine_id);
    assert_eq!(totals_after_replay.cpu_ns, 250_000_000);
    assert_eq!(totals_after_replay.net_tx_bytes, 500);
    assert_eq!(totals_after_replay.net_rx_bytes, 700);

    // A duplicate HTTP delivery (same epoch/seq) is a no-op in the ledger.
    transport.send(&crashed_sample).unwrap();
    assert_eq!(
        transport
            .outcomes()
            .iter()
            .filter(|(sample, outcome)| sample.epoch == Epoch(epoch1)
                && sample.seq == Seq(1)
                && matches!(outcome, ApplyOutcome::Duplicate))
            .count(),
        1
    );
    assert_eq!(transport.totals(&machine_id), totals_after_replay);
    assert_eq!(transport.samples_accepted(&machine_id), 2);

    // The first new-epoch tick after the crash carries state_lost=true and
    // rebaselines to zero instead of double-counting the blind window.
    clock.advance_ms(5_000);
    let out3 = runner2.tick(&metadata).unwrap();
    assert_eq!(out3.samples[0].epoch, Epoch(epoch2));
    assert_eq!(out3.samples[0].seq, Seq(2));
    assert!(out3.samples[0].state_lost);
    wait_drained(&runner2);
    match transport.outcome_for(Epoch(epoch2), Seq(2)).unwrap() {
        ApplyOutcome::Accepted {
            deltas,
            low_baselines,
            ..
        } => {
            assert_eq!(deltas.cpu_ns, 0);
            assert_eq!(deltas.net_rx_bytes, 0);
            assert_eq!(deltas.net_tx_bytes, 0);
            assert!(
                deltas.memory_byte_ns > 0,
                "the memory gauge integrates across the short crash gap"
            );
            assert!(!low_baselines.is_empty());
        }
        other => panic!("unexpected post-crash outcome: {other:?}"),
    }
    let totals_after_lost = transport.totals(&machine_id);
    assert_eq!(totals_after_lost.cpu_ns, totals_after_replay.cpu_ns);
    assert_eq!(
        totals_after_lost.net_rx_bytes,
        totals_after_replay.net_rx_bytes
    );
    assert_eq!(
        totals_after_lost.net_tx_bytes,
        totals_after_replay.net_tx_bytes
    );
    assert!(totals_after_lost.memory_byte_ns > totals_after_replay.memory_byte_ns);
    runner2.shutdown().unwrap();
}

#[test]
fn corrupt_or_missing_state_rebaselines_without_counting_gap() {
    let tmp = tempfile::tempdir().unwrap();
    let (proc_root, sys_class_net) = host_fixture(tmp.path());
    let state_dir = tmp.path().join("state");
    let clock = Arc::new(FakeClock::new(1_700_000_000_000));
    let transport = LedgerTransport::new();
    let config = test_config(&state_dir, &proc_root, &sys_class_net);
    let metadata = m1_metadata("running");
    let machine_id = MachineId::from(M1);

    // Seed a baseline through a normal fresh start.
    let mut runner = AgentRunner::new(config.clone(), clock.clone(), transport.clone()).unwrap();
    let epoch0 = runner.epoch();
    runner.tick(&metadata).unwrap();
    wait_drained(&runner);
    runner.shutdown().unwrap();
    drop(runner);
    let totals_before = transport.totals(&machine_id);

    // Corrupt state.json, advance counters, then start again.
    fs::write(state_dir.join("state.json"), "{ definitely not json").unwrap();
    let cpu0 = read_cpu_ticks(&proc_root);
    set_cpu_ticks_and_start(&proc_root, cpu0 + 200, read_starttime(&proc_root));
    let (host_rx0, host_tx0) = read_tap_counters(&sys_class_net);
    set_tap(&sys_class_net, 8, host_rx0 + 9_000, host_tx0 + 8_000);
    clock.advance_ms(5_000);

    let mut runner2 = AgentRunner::new(config.clone(), clock.clone(), transport.clone()).unwrap();
    assert_eq!(runner2.load_status(), LoadStatus::RecoveredCorrupt);
    let recovered_epoch = runner2.epoch();
    assert_ne!(recovered_epoch, epoch0);
    let backup_count = fs::read_dir(&state_dir)
        .unwrap()
        .filter_map(|entry| entry.ok())
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .contains("json.corrupt-")
        })
        .count();
    assert_eq!(
        backup_count, 1,
        "corrupt state must be preserved for diagnosis"
    );

    let out = runner2.tick(&metadata).unwrap();
    let sample = &out.samples[0];
    assert_eq!(sample.epoch, Epoch(recovered_epoch));
    assert_eq!(sample.seq, Seq(0));
    assert!(sample.state_lost);
    wait_drained(&runner2);
    match transport
        .outcome_for(Epoch(recovered_epoch), Seq(0))
        .unwrap()
    {
        ApplyOutcome::Accepted {
            deltas,
            low_baselines,
            anomalies,
        } => {
            assert_eq!(deltas.cpu_ns, 0);
            assert_eq!(deltas.net_rx_bytes, 0);
            assert_eq!(deltas.net_tx_bytes, 0);
            assert!(deltas.memory_byte_ns > 0);
            assert_eq!(low_baselines.len(), sample.readings.len());
            assert!(anomalies.is_empty());
        }
        other => panic!("unexpected recovered outcome: {other:?}"),
    }
    // Baselines now equal the post-recovery readings.
    for reading in &sample.readings {
        let baseline = transport
            .ledger
            .lock()
            .unwrap()
            .baseline(&machine_id, reading.kind, &reading.key)
            .expect("baseline missing after recovery")
            .clone();
        assert_eq!(baseline.value, reading.value);
        assert_eq!(baseline.gen, reading.gen);
    }
    let totals_after_recovery = transport.totals(&machine_id);
    assert_eq!(totals_after_recovery.cpu_ns, totals_before.cpu_ns);
    assert_eq!(
        totals_after_recovery.net_rx_bytes,
        totals_before.net_rx_bytes
    );
    assert_eq!(
        totals_after_recovery.net_tx_bytes,
        totals_before.net_tx_bytes
    );
    assert!(totals_after_recovery.memory_byte_ns > totals_before.memory_byte_ns);

    // The next healthy tick counts only new growth from that baseline.
    let cpu1 = read_cpu_ticks(&proc_root);
    set_cpu_ticks_and_start(&proc_root, cpu1 + 30, read_starttime(&proc_root));
    let (host_rx1, host_tx1) = read_tap_counters(&sys_class_net);
    set_tap(&sys_class_net, 8, host_rx1 + 100, host_tx1 + 200);
    clock.advance_ms(5_000);
    let out2 = runner2.tick(&metadata).unwrap();
    assert!(!out2.samples[0].state_lost);
    wait_drained(&runner2);
    let totals_after = transport.totals(&machine_id);
    assert_eq!(totals_after.cpu_ns, 300_000_000);
    assert_eq!(totals_after.net_tx_bytes, 100);
    assert_eq!(totals_after.net_rx_bytes, 200);
    runner2.shutdown().unwrap();
    drop(runner2);

    // Missing state file behaves like corrupt state: new epoch, loss note,
    // zero delta against existing baselines.
    fs::remove_file(state_dir.join("state.json")).unwrap();
    clock.advance_ms(1_000);
    set_cpu_ticks_and_start(&proc_root, cpu1 + 60, read_starttime(&proc_root));
    let mut runner3 = AgentRunner::new(config, clock, transport.clone()).unwrap();
    assert_eq!(runner3.load_status(), LoadStatus::Fresh);
    assert_ne!(runner3.epoch(), recovered_epoch);
    let out3 = runner3.tick(&metadata).unwrap();
    assert!(out3.samples[0].state_lost);
    wait_drained(&runner3);
    let totals_after_missing = transport.totals(&machine_id);
    assert_eq!(totals_after_missing.cpu_ns, totals_after.cpu_ns);
    assert_eq!(totals_after_missing.net_rx_bytes, totals_after.net_rx_bytes);
    assert_eq!(totals_after_missing.net_tx_bytes, totals_after.net_tx_bytes);
    assert!(totals_after_missing.memory_byte_ns > totals_after.memory_byte_ns);
    runner3.shutdown().unwrap();
}

#[test]
fn process_and_tap_generation_change_counts_full_new_value() {
    let tmp = tempfile::tempdir().unwrap();
    let (proc_root, sys_class_net) = host_fixture(tmp.path());
    let state_dir = tmp.path().join("state");
    let clock = Arc::new(FakeClock::new(1_700_000_000_000));
    let transport = LedgerTransport::new();
    let config = test_config(&state_dir, &proc_root, &sys_class_net);
    let metadata = m1_metadata("running");
    let machine_id = MachineId::from(M1);

    let mut runner = AgentRunner::new(config, clock.clone(), transport.clone()).unwrap();
    let epoch = runner.epoch();
    runner.tick(&metadata).unwrap(); // fresh: baselines
    wait_drained(&runner);
    clock.advance_ms(5_000);
    runner.tick(&metadata).unwrap();
    wait_drained(&runner);
    let totals_before = transport.totals(&machine_id);

    // Same PID reused with a new starttime (generation change), plus tap
    // recreated with a new ifindex and reset counters (generation change).
    set_cpu_ticks_and_start(&proc_root, 500, 999_999);
    let old_ifindex = read_u64(&tap_dir(&sys_class_net).join("ifindex")) as u32;
    set_tap(&sys_class_net, old_ifindex + 7, 7_000, 9_000);
    clock.advance_ms(5_000);

    let out3 = runner.tick(&metadata).unwrap();
    let sample3 = &out3.samples[0];
    assert_eq!(sample3.seq, Seq(2));
    assert!(!sample3.state_lost);
    assert_eq!(
        reading(sample3, SourceKind::Cpu, "pid=14895").gen,
        "pid=14895,start=999999"
    );
    assert_eq!(
        reading(sample3, SourceKind::Net, &format!("rx:{TAP}")).gen,
        format!("if={},name={TAP}", old_ifindex + 7)
    );
    wait_drained(&runner);
    match transport.outcome_for(Epoch(epoch), Seq(2)).unwrap() {
        ApplyOutcome::Accepted {
            deltas,
            low_baselines,
            anomalies,
        } => {
            assert!(low_baselines.is_empty());
            // New process generation: first reading counts from zero = full
            // 500 ticks * 10 ms.
            assert_eq!(deltas.cpu_ns, 5_000_000_000);
            // New tap generation: machine tx = host rx 7000, machine rx =
            // host tx 9000, both counted fully.
            assert_eq!(deltas.net_tx_bytes, 7_000);
            assert_eq!(deltas.net_rx_bytes, 9_000);
            assert!(anomalies.iter().any(|a| matches!(
                a,
                meter_core::Anomaly::GenerationChanged { key, new_gen, .. }
                    if key == "pid=14895" && new_gen == "pid=14895,start=999999"
            )));
            assert!(anomalies.iter().any(|a| matches!(
                a,
                meter_core::Anomaly::GenerationChanged { key, .. }
                    if key == &format!("rx:{TAP}")
            )));
            assert!(anomalies.iter().any(|a| matches!(
                a,
                meter_core::Anomaly::GenerationChanged { key, .. }
                    if key == &format!("tx:{TAP}")
            )));
        }
        other => panic!("unexpected generation outcome: {other:?}"),
    }
    let totals_after = transport.totals(&machine_id);
    assert_eq!(totals_after.cpu_ns, totals_before.cpu_ns + 5_000_000_000);
    assert_eq!(totals_after.net_tx_bytes, 7_000);
    assert_eq!(totals_after.net_rx_bytes, 9_000);
    runner.shutdown().unwrap();
}

#[test]
fn collector_outage_spools_then_recovers_in_order() {
    let tmp = tempfile::tempdir().unwrap();
    let (proc_root, sys_class_net) = host_fixture(tmp.path());
    let state_dir = tmp.path().join("state");
    let clock = Arc::new(FakeClock::new(1_700_000_000_000));
    let transport = LedgerTransport::new();
    transport.set_accept(false);
    let config = test_config(&state_dir, &proc_root, &sys_class_net);
    let metadata = m1_metadata("running");

    let mut runner = AgentRunner::new(config, clock.clone(), transport.clone()).unwrap();
    let epoch = runner.epoch();
    for i in 1..=4 {
        let started = Instant::now();
        runner.tick(&metadata).unwrap();
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "sampling tick {i} blocked on the down collector"
        );
        clock.advance_ms(5_000);
    }
    assert_eq!(runner.spool_len(), 4);
    let spool_lines = fs::read_to_string(runner.spool_path()).unwrap();
    assert_eq!(spool_lines.lines().count(), 4);
    assert!(
        wait_until(Duration::from_secs(2), || transport
            .attempts
            .load(Ordering::SeqCst)
            >= 5),
        "sender did not retry while collector was down"
    );

    // Collector returns: spool drains in seq order, nothing lost/duplicated.
    transport.set_accept(true);
    wait_drained(&runner);
    let keys: Vec<(u64, u64)> = transport.delivered_keys();
    assert_eq!(keys, vec![(epoch, 0), (epoch, 1), (epoch, 2), (epoch, 3)]);
    assert_eq!(transport.samples_accepted(&MachineId::from(M1)), 4);
    runner.shutdown().unwrap();
}

#[test]
fn spool_overflow_drops_oldest_and_records_dropped_span() {
    let tmp = tempfile::tempdir().unwrap();
    let (proc_root, sys_class_net) = host_fixture(tmp.path());
    let state_dir = tmp.path().join("state");
    let clock = Arc::new(FakeClock::new(1_700_000_000_000));
    let transport = LedgerTransport::new();
    transport.set_accept(false);
    let metadata = m1_metadata("running");

    // Measure one real sample line so the bound holds roughly two samples.
    let discovery = meter_agent::Discovery::new(
        meter_agent::ProcSource::new(&proc_root, 100),
        meter_agent::NetSource::new(&sys_class_net, "virtax-x"),
    );
    let snapshot = discovery.snapshot(&metadata).unwrap();
    let sample = Sample {
        machine_id: MachineId::from(M1),
        agent_id: AgentId::from("worker-test"),
        epoch: Epoch(clock.wall_ms() as u64),
        seq: Seq(0),
        ts_ms: clock.wall_ms(),
        mono_ns: clock.mono_ns(),
        state: RunState::Running,
        state_lost: true,
        readings: snapshot.machine(M1).unwrap().readings.clone(),
    };
    let line_len = serde_json::to_string(&sample).unwrap().len() + 1;
    let mut config = test_config(&state_dir, &proc_root, &sys_class_net);
    config.spool_max_bytes = (line_len * 2 + 32) as u64;
    let interval_ms = config.interval_ms;

    let mut runner = AgentRunner::new(config, clock.clone(), transport.clone()).unwrap();
    for _ in 0..5 {
        runner.tick(&metadata).unwrap();
        clock.advance_ms(5_000);
    }
    assert_eq!(runner.spool_len(), 2, "spool should keep only newest two");
    let kept: Vec<u64> = fs::read_to_string(runner.spool_path())
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Sample>(line).unwrap().seq.get())
        .collect();
    assert_eq!(kept, vec![3, 4]);

    let drops_text =
        fs::read_to_string(runner.spool_path().with_file_name("spool.drops.ndjson")).unwrap();
    let drops: Vec<meter_agent::DroppedSpan> = drops_text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(drops.len(), 3);
    assert_eq!(drops.iter().map(|d| d.dropped_samples).sum::<u64>(), 3);
    assert_eq!(
        drops.iter().map(|d| d.first_seq).collect::<Vec<_>>(),
        vec![0, 1, 2]
    );
    assert!(drops.iter().all(|d| d.max_lost_ms >= interval_ms));
    let in_memory = runner.dropped_spans();
    assert_eq!(in_memory.len(), 3);
    runner.shutdown().unwrap();
}

struct StallGate {
    released: Mutex<bool>,
    condvar: Condvar,
}

impl StallGate {
    fn release(&self) {
        let mut released = self.released.lock().unwrap();
        *released = true;
        self.condvar.notify_all();
    }
}

struct StallTransport {
    gate: Arc<StallGate>,
    entered: AtomicBool,
}

impl Transport for StallTransport {
    fn send(&self, _sample: &Sample) -> Result<()> {
        self.entered.store(true, Ordering::SeqCst);
        let mut released = self.gate.released.lock().unwrap();
        while !*released {
            released = self.gate.condvar.wait(released).unwrap();
        }
        Ok(())
    }
}

struct ReleaseOnDrop(Arc<StallGate>);

impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        self.0.release();
    }
}

#[test]
fn stalled_sender_does_not_block_sampling_ticks() {
    let tmp = tempfile::tempdir().unwrap();
    let (proc_root, sys_class_net) = host_fixture(tmp.path());
    let state_dir = tmp.path().join("state");
    let clock = Arc::new(FakeClock::new(1_700_000_000_000));
    let gate = Arc::new(StallGate {
        released: Mutex::new(false),
        condvar: Condvar::new(),
    });
    let transport = Arc::new(StallTransport {
        gate: gate.clone(),
        entered: AtomicBool::new(false),
    });
    let config = test_config(&state_dir, &proc_root, &sys_class_net);
    let metadata = m1_metadata("running");
    let mut runner = AgentRunner::new(config, clock.clone(), transport.clone()).unwrap();
    // Release the stalled sender before `runner` drops even if an assertion
    // panics below (locals drop in reverse declaration order).
    let _release = ReleaseOnDrop(gate.clone());

    let started = Instant::now();
    runner.tick(&metadata).unwrap();
    clock.advance_ms(5_000);
    runner.tick(&metadata).unwrap();
    clock.advance_ms(5_000);
    runner.tick(&metadata).unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "three ticks took {:?} while sender was stalled",
        started.elapsed()
    );
    assert!(transport.entered.load(Ordering::SeqCst));
    assert_eq!(runner.spool_len(), 3);
    gate.release();
    wait_drained(&runner);
    runner.shutdown().unwrap();
}

#[test]
fn stop_flag_flushes_state_and_drains_like_signal_shutdown() {
    let tmp = tempfile::tempdir().unwrap();
    let (proc_root, sys_class_net) = host_fixture(tmp.path());
    let state_dir = tmp.path().join("state");
    let clock = Arc::new(FakeClock::new(1_700_000_000_000));
    let transport = LedgerTransport::new();
    let mut config = test_config(&state_dir, &proc_root, &sys_class_net);
    config.interval_ms = 20;
    let metadata = m1_metadata("running");
    let stop = Arc::new(AtomicBool::new(false));

    // run_agent registers SIGTERM/SIGINT flags into an identical stop flag;
    // the loop path below is the same one used by the real signal handler.
    let mut runner = AgentRunner::new(config, clock, transport.clone()).unwrap();
    let stopper = {
        let stop = stop.clone();
        let transport = transport.clone();
        thread::spawn(move || {
            assert!(wait_until(Duration::from_secs(3), || {
                transport.outcomes().len() >= 2
            }));
            stop.store(true, Ordering::SeqCst);
        })
    };
    runner.run(&metadata, &stop).unwrap();
    stopper.join().unwrap();
    assert!(stop.load(Ordering::SeqCst));
    assert_eq!(runner.spool_len(), 0);
    let state = read_state(&state_dir);
    assert!(state.clean_shutdown);
    let delivered = transport.outcomes().len() as u64;
    assert!(delivered >= 2);
    assert_eq!(state.seqs.get(M1).copied(), Some(delivered));
    assert!(!state.pending_lost_all);
    drop(runner);

    // Restart after the clean stop resumes without a lost-state marker.
    let runner2 = AgentRunner::new(
        test_config(&state_dir, &proc_root, &sys_class_net),
        Arc::new(FakeClock::new(1_700_000_010_000)),
        transport,
    )
    .unwrap();
    assert_eq!(runner2.load_status(), LoadStatus::ResumedClean);
    assert_eq!(runner2.epoch(), 1_700_000_000_000 + 1);
}
