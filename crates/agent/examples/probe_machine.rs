//! Print CPU, memory, and network readings for one live virtax machine.
//!
//! Run on the virtax worker host as root with virtax environment loaded:
//! `sudo --preserve-env=VIRTAX_API,VIRTAX_API_KEY \
//!   cargo run -p meter-agent --example probe_machine -- --machine mch_...`

use std::path::PathBuf;

use anyhow::{bail, Result};
use clap::Parser;
use meter_agent::{Discovery, NetSource, ProcSource, VxCliAdapter};

#[derive(Debug, Parser)]
#[command(
    name = "probe_machine",
    about = "Print host-side readings for one virtax machine"
)]
struct Args {
    /// Machine ID reported by virtax (mch_...).
    #[arg(long)]
    machine: String,
    /// procfs root (override for fixture tests).
    #[arg(long, default_value = "/proc")]
    proc_root: PathBuf,
    /// sysfs network class directory.
    #[arg(long, default_value = "/sys/class/net")]
    sys_class_net: PathBuf,
    /// Prefix of virtax worker tap devices.
    #[arg(long, default_value = "virtax-x")]
    tap_prefix: String,
    /// USER_HZ for /proc/<pid>/stat (day-one host measured 100).
    #[arg(long, default_value_t = 100)]
    clk_tck: u64,
    /// vx CLI binary.
    #[arg(long, default_value = "vx")]
    vx_bin: String,
    /// systemd unit whose journal has tap-to-machine messages.
    #[arg(long, default_value = "virtax-worker")]
    journal_unit: String,
}

fn main() -> Result<()> {
    let args = Args::parse();
    let metadata = VxCliAdapter::new(args.vx_bin, args.journal_unit);
    let discovery = Discovery::new(
        ProcSource::new(args.proc_root, args.clk_tck),
        NetSource::new(args.sys_class_net, args.tap_prefix),
    );
    let snapshot = discovery.snapshot(&metadata)?;

    let Some(machine) = snapshot.machine(&args.machine) else {
        let known: Vec<&str> = snapshot.machines.keys().map(String::as_str).collect();
        bail!(
            "machine {} not found in `vx machine list` (known: {})",
            args.machine,
            known.join(", ")
        );
    };

    println!("machine_id={}", machine.machine_id);
    println!("name={}", machine.info.name.as_deref().unwrap_or("-"));
    println!("phase={}", machine.info.phase);
    println!("state={}", machine.info.state);
    println!("worker={}", machine.info.worker.as_deref().unwrap_or("-"));
    for process in &machine.processes {
        println!(
            "process pid={} gen=pid={},start={} cpu_ticks={} cpu_ns={} pss_bytes={} rss_bytes={} pss_fallback={} taps={}",
            process.pid,
            process.pid,
            process.starttime,
            process.cpu_ticks,
            process.cpu_ns,
            process.memory.pss_bytes,
            process.memory.rss_bytes,
            process.memory.used_rss_fallback,
            process.taps.join(",")
        );
    }
    for tap in &machine.taps {
        println!(
            "tap name={} gen=if={},name={} ifindex={} host_rx_bytes={} host_tx_bytes={} machine_rx_bytes={} machine_tx_bytes={}",
            tap.name,
            tap.ifindex,
            tap.name,
            tap.ifindex,
            tap.host_rx_bytes,
            tap.host_tx_bytes,
            tap.machine_rx_bytes(),
            tap.machine_tx_bytes()
        );
    }
    println!("readings:");
    for reading in &machine.readings {
        println!(
            "  kind={} key={} gen={} value={}",
            reading.kind, reading.key, reading.gen, reading.value
        );
    }
    println!("spare_pids={:?}", snapshot.spare_pids);
    println!("unmapped_pids={:?}", snapshot.unmapped_pids);
    println!("unmapped_taps={:?}", snapshot.unmapped_taps);
    Ok(())
}
