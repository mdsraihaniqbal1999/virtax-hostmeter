use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};
use meter_agent::{parse_duration_ms, run_agent, validate_config, AgentConfig};

#[derive(Debug, Parser)]
#[command(
    name = "virtax-meter",
    version,
    about = "Host-side usage meter for virtax machines"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
#[allow(clippy::large_enum_variant)]
enum Command {
    /// Run the host-side sampler agent.
    Agent {
        /// Collector base URL.
        #[arg(long, default_value = "http://127.0.0.1:9090")]
        collector: String,
        /// Logical worker ID reported in samples.
        #[arg(long, default_value = "worker-0")]
        worker_id: String,
        /// Sampling interval (for example 5s or 250ms).
        #[arg(long, default_value = "5s", value_parser = parse_duration_ms)]
        interval: u64,
        /// Directory for state.json and spool files.
        #[arg(long, default_value = "/var/lib/virtax-meter/agent")]
        state_dir: PathBuf,
        /// procfs root.
        #[arg(long, default_value = "/proc")]
        proc_root: PathBuf,
        /// sysfs network class directory (also accepts --sys-root).
        #[arg(
            long = "sys-class-net",
            alias = "sys-root",
            default_value = "/sys/class/net"
        )]
        sys_class_net: PathBuf,
        /// Prefix of worker tap devices.
        #[arg(long, default_value = "virtax-x")]
        tap_prefix: String,
        /// USER_HZ for /proc/<pid>/stat.
        #[arg(long, default_value_t = 100)]
        clk_tck: u64,
        /// Path or name of the vx CLI.
        #[arg(long, default_value = "vx")]
        vx_bin: String,
        /// systemd worker unit whose journal carries tap mappings.
        #[arg(long, default_value = "virtax-worker")]
        journal_unit: String,
        /// Max age of an unacked spool sample (for example 1h).
        #[arg(long, default_value = "1h", value_parser = parse_duration_ms)]
        spool_max_age: u64,
        /// Max bytes of unacked spool samples.
        #[arg(long, default_value_t = 16 * 1024 * 1024)]
        spool_max_bytes: u64,
        /// Optional bearer token file for collector requests.
        #[arg(long)]
        token_file: Option<PathBuf>,
        /// Run one sampling tick and exit.
        #[arg(long)]
        once: bool,
    },
    /// Run the collector API and SQLite ledger.
    Collector,
    /// Show accumulated usage for one machine.
    Usage {
        /// Machine ID reported by virtax.
        machine: String,
    },
    /// Run the randomized torture test.
    Torture,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Agent {
            collector,
            worker_id,
            interval,
            state_dir,
            proc_root,
            sys_class_net,
            tap_prefix,
            clk_tck,
            vx_bin,
            journal_unit,
            spool_max_age,
            spool_max_bytes,
            token_file,
            once,
        } => {
            let config = AgentConfig {
                proc_root,
                sys_class_net,
                tap_prefix,
                clk_tck,
                worker_id,
                interval_ms: interval,
                collector_url: collector,
                state_dir,
                token_file,
                vx_bin,
                journal_unit,
                spool_max_age_ms: spool_max_age,
                spool_max_bytes,
                once,
                ..AgentConfig::default()
            };
            validate_config(&config)?;
            run_agent(config)
        }
        Command::Collector => anyhow::bail!("collector is not implemented yet (C4)"),
        Command::Usage { .. } => anyhow::bail!("usage is not implemented yet (C6)"),
        Command::Torture => anyhow::bail!("torture is not implemented yet (C7)"),
    }
}
