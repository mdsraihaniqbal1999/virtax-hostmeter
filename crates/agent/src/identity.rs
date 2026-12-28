//! Convert host sampler records into `meter-core` source readings.
//!
//! Identity choices established by the day-one probe:
//! - process key: `pid=<pid>`; generation: `pid=<pid>,start=<starttime>`.
//   Reusing a PID with a new starttime changes the generation, so the core
//   treats the new process as starting from zero rather than subtracting the
//   previous process's counters.
//! - tap key: the tap name (`virtax-x...`) with `rx:`/`tx:` prefixes added by
//!   `SourceReading::net_rx/net_tx`; generation: `if=<ifindex>,name=<tap>`.
//!   Hibernate/wake reuses the tap name but assigns a new ifindex and resets
//!   sysfs counters, so the generation changes.
//! - network direction: machine rx = host tap tx; machine tx = host tap rx.

use meter_core::SourceReading;

use crate::net_source::TapCounters;
use crate::proc_source::VmmProcess;

pub fn process_key(pid: u32) -> String {
    format!("pid={pid}")
}

pub fn process_gen(pid: u32, starttime: u64) -> String {
    format!("pid={pid},start={starttime}")
}

pub fn tap_gen(ifindex: u32, name: &str) -> String {
    format!("if={ifindex},name={name}")
}

pub fn process_readings(process: &VmmProcess) -> [SourceReading; 2] {
    let key = process_key(process.pid);
    let gen = process_gen(process.pid, process.starttime);
    [
        SourceReading::cpu(key.clone(), gen.clone(), process.cpu_ns),
        SourceReading::memory(key, gen, process.memory.pss_bytes),
    ]
}

pub fn tap_readings(tap: &TapCounters) -> [SourceReading; 2] {
    let gen = tap_gen(tap.ifindex, &tap.name);
    [
        SourceReading::net_rx(&tap.name, gen.clone(), tap.machine_rx_bytes()),
        SourceReading::net_tx(&tap.name, gen, tap.machine_tx_bytes()),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proc_source::MemoryFields;

    #[test]
    fn process_readings_have_expected_keys_and_gen() {
        let process = VmmProcess {
            pid: 14895,
            starttime: 274336,
            cmdline: vec!["/usr/local/bin/virtax-vmm".into()],
            cpu_ticks: 302,
            cpu_ns: 3_020_000_000,
            memory: MemoryFields {
                pss_bytes: 200 * 1024 * 1024,
                rss_bytes: 210 * 1024 * 1024,
                used_rss_fallback: false,
            },
            taps: vec!["virtax-xb7fbf67".into()],
        };
        let [cpu, memory] = process_readings(&process);
        assert_eq!(cpu.kind, meter_core::SourceKind::Cpu);
        assert_eq!(cpu.key, "pid=14895");
        assert_eq!(cpu.gen, "pid=14895,start=274336");
        assert_eq!(cpu.value, 3_020_000_000);
        assert_eq!(memory.kind, meter_core::SourceKind::Mem);
        assert_eq!(memory.key, "pid=14895");
        assert_eq!(memory.gen, cpu.gen);
        assert_eq!(memory.value, 200 * 1024 * 1024);
    }

    #[test]
    fn tap_readings_swap_host_directions_and_encode_gen() {
        let tap = TapCounters {
            name: "virtax-xb7fbf67".into(),
            ifindex: 8,
            host_rx_bytes: 101_040,
            host_tx_bytes: 1_040,
        };
        let [rx, tx] = tap_readings(&tap);
        assert_eq!(rx.kind, meter_core::SourceKind::Net);
        assert_eq!(rx.key, "rx:virtax-xb7fbf67");
        assert_eq!(rx.gen, "if=8,name=virtax-xb7fbf67");
        assert_eq!(rx.value, 1_040, "machine rx is host tap tx");
        assert_eq!(tx.key, "tx:virtax-xb7fbf67");
        assert_eq!(tx.gen, "if=8,name=virtax-xb7fbf67");
        assert_eq!(tx.value, 101_040, "machine tx is host tap rx");
    }
}
