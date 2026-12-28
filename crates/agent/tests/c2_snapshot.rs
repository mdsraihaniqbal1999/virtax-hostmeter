//! C2 acceptance checks using the captured real host fixtures.

use std::collections::BTreeMap;
use std::path::Path;

use meter_agent::{Discovery, FixtureAdapter, MachineInfo, NetSource, ProcSource};
use meter_core::{Ledger, MachineId, RunState};

fn fixture_root() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

#[test]
fn fixture_snapshot_feeds_core_ledger_once() {
    let mappings = BTreeMap::from([
        (
            "virtax-xb7fbf67".to_owned(),
            "mch_9eb5857f020203808e05".to_owned(),
        ),
        (
            "virtax-x6cf21ec".to_owned(),
            "mch_699f7dc83a80252c3bf8".to_owned(),
        ),
        (
            "virtax-x91d2dbd".to_owned(),
            "mch_94f56446a7683673b558".to_owned(),
        ),
    ]);
    let metadata = FixtureAdapter::new(
        vec![
            MachineInfo::from_phase(
                "mch_9eb5857f020203808e05",
                Some("meter-m1".into()),
                Some("worker-0".into()),
                "running",
            ),
            MachineInfo::from_phase(
                "mch_699f7dc83a80252c3bf8",
                Some("meter-m2".into()),
                Some("worker-0".into()),
                "running",
            ),
            MachineInfo::from_phase(
                "mch_94f56446a7683673b558",
                Some("meter-m3".into()),
                Some("worker-0".into()),
                "running",
            ),
        ],
        mappings,
    );
    let root = fixture_root();
    let discovery = Discovery::new(
        ProcSource::with_default_clock(root.join("proc")),
        NetSource::new(root.join("sys/class/net"), "virtax-x"),
    );
    let snapshot = discovery.snapshot(&metadata).unwrap();
    assert!(snapshot.unmapped_pids.is_empty());
    assert!(snapshot.unmapped_taps.is_empty());

    let machine = snapshot.machine("mch_9eb5857f020203808e05").unwrap();
    assert_eq!(machine.info.state, RunState::Running);

    // Feed the captured readings through the pure core ledger and make sure
    // a duplicate delivery changes nothing.
    let sample = meter_core::Sample {
        machine_id: MachineId::from(machine.machine_id.clone()),
        agent_id: meter_core::AgentId::from("probe"),
        epoch: meter_core::Epoch(1),
        seq: meter_core::Seq(0),
        ts_ms: 1000,
        mono_ns: 1_000_000_000,
        state: machine.info.state,
        state_lost: false,
        readings: machine.readings.clone(),
    };
    let mut ledger = Ledger::default();
    let first = ledger.apply(&sample);
    assert!(matches!(first, meter_core::ApplyOutcome::Accepted { .. }));
    let totals = ledger.totals(&sample.machine_id);
    let expected_cpu: u128 = machine
        .readings
        .iter()
        .filter(|r| r.kind == meter_core::SourceKind::Cpu)
        .map(|r| u128::from(r.value))
        .sum();
    let expected_rx: u128 = machine
        .readings
        .iter()
        .filter(|r| r.key.starts_with(meter_core::NET_RX_PREFIX))
        .map(|r| u128::from(r.value))
        .sum();
    assert_eq!(totals.cpu_ns, expected_cpu);
    assert_eq!(totals.net_rx_bytes, expected_rx);
    // First memory sample only establishes a baseline.
    assert_eq!(totals.memory_byte_ns, 0);

    let second = ledger.apply(&sample);
    assert_eq!(second, meter_core::ApplyOutcome::Duplicate);
    assert_eq!(ledger.totals(&sample.machine_id), totals);
}
