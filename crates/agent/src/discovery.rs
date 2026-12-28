//! Join procfs VMMs, sysfs taps and virtax metadata into per-machine snapshots.

use std::collections::{BTreeMap, BTreeSet};

use meter_core::SourceReading;

use crate::identity;
use crate::metadata::{MachineInfo, MetadataSource};
use crate::net_source::{NetSource, TapCounters};
use crate::proc_source::{ProcSource, VmmProcess};

#[derive(Debug, Clone)]
pub struct Discovery {
    proc_source: ProcSource,
    net_source: NetSource,
}

impl Discovery {
    pub fn new(proc_source: ProcSource, net_source: NetSource) -> Self {
        Self {
            proc_source,
            net_source,
        }
    }

    pub fn proc_source(&self) -> &ProcSource {
        &self.proc_source
    }

    pub fn net_source(&self) -> &NetSource {
        &self.net_source
    }

    /// Read all host sources and attribute them to machines.
    pub fn snapshot(
        &self,
        metadata: &dyn MetadataSource,
    ) -> Result<DiscoverySnapshot, anyhow::Error> {
        let mut machines = BTreeMap::new();
        for info in metadata.machines()? {
            if machines.contains_key(&info.id) {
                continue;
            }
            let id = info.id.clone();
            machines.insert(
                id.clone(),
                MachineSnapshot {
                    machine_id: id,
                    info,
                    processes: Vec::new(),
                    taps: Vec::new(),
                    readings: Vec::new(),
                },
            );
        }

        let tap_mappings = metadata.tap_mappings()?;
        let tap_counters: BTreeMap<String, TapCounters> = self
            .net_source
            .read_all_taps()?
            .into_iter()
            .map(|tap| (tap.name.clone(), tap))
            .collect();
        let processes = self.proc_source.list_vmm_processes()?;

        let mut spare_pids = Vec::new();
        let mut unmapped_pids = Vec::new();
        let mut unmapped_taps = BTreeSet::new();

        for process in processes {
            if process.taps.is_empty() {
                // Pre-started spare VMM: no tap yet, no machine work.
                spare_pids.push(process.pid);
                continue;
            }

            let mut resolved: Option<String> = None;
            let mut conflict = false;
            let mut missing_mapping = false;
            for tap in &process.taps {
                match tap_mappings.get(tap) {
                    Some(machine_id) if machines.contains_key(machine_id) => match &resolved {
                        None => resolved = Some(machine_id.clone()),
                        Some(existing) if existing == machine_id => {}
                        Some(_) => conflict = true,
                    },
                    _ => {
                        missing_mapping = true;
                        unmapped_taps.insert(tap.clone());
                    }
                }
            }

            if conflict || missing_mapping {
                unmapped_pids.push(process.pid);
                continue;
            }

            match resolved.as_deref().and_then(|id| machines.get_mut(id)) {
                Some(machine) => {
                    for reading in identity::process_readings(&process) {
                        machine.readings.push(reading);
                    }
                    machine.processes.push(process);
                }
                None => unmapped_pids.push(process.pid),
            }
        }

        for (name, tap) in tap_counters {
            let mapped = tap_mappings
                .get(&name)
                .and_then(|machine_id| machines.get_mut(machine_id));
            match mapped {
                Some(machine) => {
                    for reading in identity::tap_readings(&tap) {
                        machine.readings.push(reading);
                    }
                    machine.taps.push(tap);
                }
                None => {
                    unmapped_taps.insert(name);
                }
            }
        }

        // Order within each machine deterministically: process pids, tap names,
        // and readings (process readings in pid order followed by tap readings).
        for machine in machines.values_mut() {
            machine.processes.sort_by_key(|process| process.pid);
            machine.taps.sort_by(|a, b| a.name.cmp(&b.name));
        }

        Ok(DiscoverySnapshot {
            machines,
            spare_pids,
            unmapped_pids,
            unmapped_taps: unmapped_taps.into_iter().collect(),
        })
    }

    /// Resolve source maps and report every source that did not map uniquely.
    pub fn resolve(&self, metadata: &dyn MetadataSource) -> Result<ResolvedSources, anyhow::Error> {
        Ok(self.snapshot(metadata)?.resolved())
    }
}

#[derive(Debug, Clone)]
pub struct MachineSnapshot {
    pub machine_id: String,
    pub info: MachineInfo,
    pub processes: Vec<VmmProcess>,
    pub taps: Vec<TapCounters>,
    /// Core readings for one sample: CPU+memory per process, rx+tx per tap.
    pub readings: Vec<SourceReading>,
}

#[derive(Debug, Clone)]
pub struct DiscoverySnapshot {
    pub machines: BTreeMap<String, MachineSnapshot>,
    /// Pre-started VMMs with no tap (not machines; benign).
    pub spare_pids: Vec<u32>,
    /// VMMs that own a tap but could not be attributed uniquely.
    pub unmapped_pids: Vec<u32>,
    /// Host taps whose machine attribution is missing/ambiguous.
    pub unmapped_taps: Vec<String>,
}

impl DiscoverySnapshot {
    pub fn machine(&self, machine_id: &str) -> Option<&MachineSnapshot> {
        self.machines.get(machine_id)
    }

    pub fn resolved(&self) -> ResolvedSources {
        let mut pid_to_machine = BTreeMap::new();
        let mut tap_to_machine = BTreeMap::new();
        for machine in self.machines.values() {
            for process in &machine.processes {
                pid_to_machine.insert(process.pid, machine.machine_id.clone());
            }
            for tap in &machine.taps {
                tap_to_machine.insert(tap.name.clone(), machine.machine_id.clone());
            }
        }
        ResolvedSources {
            pid_to_machine,
            tap_to_machine,
            spare_pids: self.spare_pids.clone(),
            unmapped_pids: self.unmapped_pids.clone(),
            unmapped_taps: self.unmapped_taps.clone(),
        }
    }

    /// Every source is either mapped to exactly one machine or reported as
    /// unmapped/spare; this is the invariant checked by tests and the probe.
    pub fn all_sources_accounted(&self, observed_pids: &[u32], observed_taps: &[String]) -> bool {
        let resolved = self.resolved();
        let pid_count = resolved.pid_to_machine.len()
            + resolved.unmapped_pids.len()
            + resolved.spare_pids.len();
        let tap_count = resolved.tap_to_machine.len() + resolved.unmapped_taps.len();
        let pids_unique: BTreeSet<u32> = resolved
            .pid_to_machine
            .keys()
            .copied()
            .chain(resolved.unmapped_pids.iter().copied())
            .chain(resolved.spare_pids.iter().copied())
            .collect();
        let taps_unique: BTreeSet<String> = resolved
            .tap_to_machine
            .keys()
            .cloned()
            .chain(resolved.unmapped_taps.iter().cloned())
            .collect();
        pid_count == pids_unique.len()
            && tap_count == taps_unique.len()
            && pids_unique.len() == observed_pids.len()
            && pids_unique.iter().all(|pid| observed_pids.contains(pid))
            && taps_unique.len() == observed_taps.len()
            && taps_unique.iter().all(|tap| observed_taps.contains(tap))
    }
}

#[derive(Debug, Clone)]
pub struct ResolvedSources {
    pub pid_to_machine: BTreeMap<u32, String>,
    pub tap_to_machine: BTreeMap<String, String>,
    pub spare_pids: Vec<u32>,
    pub unmapped_pids: Vec<u32>,
    pub unmapped_taps: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::FixtureAdapter;
    use crate::metadata::MachineInfo;
    use crate::net_source::NetSource;
    use crate::proc_source::ProcSource;
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::Path;

    fn fixture_root() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
    }

    fn real_fixture_adapter() -> FixtureAdapter {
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
        let machines = vec![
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
        ];
        FixtureAdapter::new(machines, mappings)
    }

    fn discovery_for_fixture_root(root: &Path) -> Discovery {
        Discovery::new(
            ProcSource::with_default_clock(root.join("proc")),
            NetSource::new(root.join("sys/class/net"), "virtax-x"),
        )
    }

    #[test]
    fn real_fixture_maps_every_source_and_handles_spares() {
        let root = fixture_root();
        let metadata = real_fixture_adapter();
        let discovery = discovery_for_fixture_root(&root);
        let snapshot = discovery.snapshot(&metadata).unwrap();

        // M1: VMM 14895 and tap virtax-xb7fbf67 (from real capture).
        let m1 = snapshot.machine("mch_9eb5857f020203808e05").unwrap();
        assert_eq!(m1.processes.len(), 1);
        assert_eq!(m1.processes[0].pid, 14895);
        assert_eq!(m1.processes[0].taps, vec!["virtax-xb7fbf67"]);
        assert_eq!(m1.taps.len(), 1);
        assert_eq!(m1.taps[0].name, "virtax-xb7fbf67");
        assert_eq!(m1.readings.len(), 4); // cpu, mem, rx, tx

        let m2 = snapshot.machine("mch_699f7dc83a80252c3bf8").unwrap();
        assert_eq!(m2.processes.len(), 1);
        assert_eq!(m2.processes[0].pid, 14836);
        assert_eq!(m2.taps[0].name, "virtax-x6cf21ec");

        let m3 = snapshot.machine("mch_94f56446a7683673b558").unwrap();
        assert_eq!(m3.processes[0].pid, 17727);
        assert_eq!(m3.taps[0].name, "virtax-x91d2dbd");

        // Real capture includes spare 8914 (no tap fd).
        assert_eq!(snapshot.spare_pids, vec![8914]);
        assert!(snapshot.unmapped_pids.is_empty());
        assert!(snapshot.unmapped_taps.is_empty());

        let all_pids = vec![8914, 14836, 14895, 17727];
        let all_taps = vec![
            "virtax-x6cf21ec".to_owned(),
            "virtax-x91d2dbd".to_owned(),
            "virtax-xb7fbf67".to_owned(),
        ];
        assert!(snapshot.all_sources_accounted(&all_pids, &all_taps));

        let resolved = snapshot.resolved();
        assert_eq!(resolved.pid_to_machine.len(), 3);
        assert_eq!(resolved.tap_to_machine.len(), 3);
        assert_eq!(
            resolved.pid_to_machine.get(&14895).map(String::as_str),
            Some("mch_9eb5857f020203808e05")
        );
    }

    fn write(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, content).unwrap();
    }

    fn write_vmm(root: &Path, pid: u32, starttime: u64, taps: &[(&str, &str)]) {
        let proc_dir = root.join("proc").join(pid.to_string());
        fs::create_dir_all(proc_dir.join("fdinfo")).unwrap();
        write(
            &proc_dir.join("cmdline"),
            "/usr/local/bin/virtax-vmm\0--orders\0/run/virtax/vmm/x.sock\0",
        );
        let mut fields = vec!["S".to_owned()];
        for _ in 2..=21 {
            fields.push("0".into());
        }
        fields[11] = "100".into(); // utime (field 14)
        fields[12] = "50".into(); // stime (field 15)
        fields[19] = starttime.to_string(); // starttime (field 22)
        while fields.len() < 49 {
            fields.push("0".into());
        }
        write(
            &proc_dir.join("stat"),
            &format!("{} (virtax-vmm) {}\n", pid, fields.join(" ")),
        );
        write(
            &proc_dir.join("smaps_rollup"),
            "Rss: 2000 kB\nPss: 1000 kB\n",
        );
        for (fd, (_, tap)) in taps.iter().enumerate() {
            write(
                &proc_dir.join("fdinfo").join((fd + 10).to_string()),
                &format!("pos:\t0\nflags:\t02104002\niff:\t{tap}\n"),
            );
        }
    }

    fn write_tap(root: &Path, name: &str, ifindex: u32, rx: u64, tx: u64) {
        let dir = root.join("sys/class/net").join(name);
        write(&dir.join("ifindex"), &format!("{ifindex}\n"));
        write(&dir.join("statistics/rx_bytes"), &format!("{rx}\n"));
        write(&dir.join("statistics/tx_bytes"), &format!("{tx}\n"));
    }

    #[test]
    fn two_taps_on_one_machine_and_unmapped_reported() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_vmm(
            root,
            1000,
            111,
            &[("a", "virtax-xaaa"), ("b", "virtax-xbbb")],
        );
        write_vmm(root, 1001, 222, &[("a", "virtax-xunknown")]);
        write_vmm(root, 1002, 333, &[]); // spare
        write_tap(root, "virtax-xaaa", 10, 100, 200);
        write_tap(root, "virtax-xbbb", 11, 300, 400);
        write_tap(root, "virtax-xunknown", 12, 1, 2);
        write_tap(root, "virtax-xorphan", 13, 3, 4);

        let metadata = FixtureAdapter::new(
            vec![MachineInfo::from_phase("mch_one", None, None, "running")],
            BTreeMap::from([
                ("virtax-xaaa".into(), "mch_one".into()),
                ("virtax-xbbb".into(), "mch_one".into()),
            ]),
        );
        let discovery = Discovery::new(
            ProcSource::with_default_clock(root.join("proc")),
            NetSource::new(root.join("sys/class/net"), "virtax-x"),
        );
        let snapshot = discovery.snapshot(&metadata).unwrap();

        let machine = snapshot.machine("mch_one").unwrap();
        assert_eq!(machine.processes.len(), 1);
        assert_eq!(machine.processes[0].pid, 1000);
        assert_eq!(machine.taps.len(), 2);
        assert_eq!(machine.readings.len(), 2 + 4); // 2 process + 2 taps * 2

        assert_eq!(snapshot.spare_pids, vec![1002]);
        assert_eq!(snapshot.unmapped_pids, vec![1001]);
        assert_eq!(
            snapshot.unmapped_taps,
            vec!["virtax-xorphan".to_owned(), "virtax-xunknown".to_owned()]
        );

        let observed_pids = vec![1000, 1001, 1002];
        let observed_taps = vec![
            "virtax-xaaa".to_owned(),
            "virtax-xbbb".to_owned(),
            "virtax-xorphan".to_owned(),
            "virtax-xunknown".to_owned(),
        ];
        assert!(snapshot.all_sources_accounted(&observed_pids, &observed_taps));

        let resolved = snapshot.resolved();
        assert_eq!(resolved.pid_to_machine.len(), 1);
        assert_eq!(resolved.tap_to_machine.len(), 2);
    }

    #[test]
    fn process_with_two_machines_is_ambiguous_and_reported() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_vmm(root, 2000, 1, &[("a", "virtax-xone"), ("b", "virtax-xtwo")]);
        write_tap(root, "virtax-xone", 1, 0, 0);
        write_tap(root, "virtax-xtwo", 2, 0, 0);
        let metadata = FixtureAdapter::new(
            vec![
                MachineInfo::from_phase("mch_1", None, None, "running"),
                MachineInfo::from_phase("mch_2", None, None, "running"),
            ],
            BTreeMap::from([
                ("virtax-xone".into(), "mch_1".into()),
                ("virtax-xtwo".into(), "mch_2".into()),
            ]),
        );
        let discovery = Discovery::new(
            ProcSource::with_default_clock(root.join("proc")),
            NetSource::new(root.join("sys/class/net"), "virtax-x"),
        );
        let snapshot = discovery.snapshot(&metadata).unwrap();
        assert_eq!(snapshot.unmapped_pids, vec![2000]);
        // Taps still have unambiguous machine attribution from metadata.
        assert_eq!(snapshot.machine("mch_1").unwrap().taps.len(), 1);
        assert_eq!(snapshot.machine("mch_2").unwrap().taps.len(), 1);
        assert!(snapshot.machine("mch_1").unwrap().processes.is_empty());
    }

    #[test]
    fn missing_smaps_rollup_falls_back_to_status_and_process_disappears() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_vmm(root, 3000, 42, &[]);
        let proc_dir = root.join("proc/3000");
        fs::remove_file(proc_dir.join("smaps_rollup")).unwrap();
        write(
            &proc_dir.join("status"),
            "Name:\tvirtax-vmm\nVmRSS:\t   4096 kB\n",
        );
        write_tap(root, "virtax-xunused", 1, 0, 0);

        let discovery = Discovery::new(
            ProcSource::with_default_clock(root.join("proc")),
            NetSource::new(root.join("sys/class/net"), "virtax-x"),
        );
        let processes = discovery.proc_source().list_vmm_processes().unwrap();
        assert_eq!(processes.len(), 1);
        assert_eq!(processes[0].memory.rss_bytes, 4096 * 1024);
        assert_eq!(processes[0].memory.pss_bytes, 4096 * 1024);
        assert!(processes[0].memory.used_rss_fallback);

        // Remove the process; it must vanish rather than error or be reused.
        fs::remove_dir_all(&proc_dir).unwrap();
        assert!(discovery
            .proc_source()
            .list_vmm_processes()
            .unwrap()
            .is_empty());
    }

    #[test]
    fn pid_reuse_with_new_starttime_changes_generation() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_vmm(root, 4000, 100, &[]);
        write_tap(root, "virtax-xunused", 1, 0, 0);
        let discovery = Discovery::new(
            ProcSource::with_default_clock(root.join("proc")),
            NetSource::new(root.join("sys/class/net"), "virtax-x"),
        );
        let first = discovery.proc_source().read_process(4000).unwrap().unwrap();
        write_vmm(root, 4000, 999, &[]);
        let second = discovery.proc_source().read_process(4000).unwrap().unwrap();
        let [cpu1, mem1] = identity::process_readings(&first);
        let [cpu2, mem2] = identity::process_readings(&second);
        assert_eq!(cpu1.key, cpu2.key);
        assert_eq!(mem1.key, mem2.key);
        assert_ne!(cpu1.gen, cpu2.gen);
        assert_eq!(cpu1.gen, "pid=4000,start=100");
        assert_eq!(cpu2.gen, "pid=4000,start=999");
    }
}
