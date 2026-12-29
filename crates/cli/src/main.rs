use std::fs;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use meter_agent::{parse_duration_ms, run_agent, validate_config, AgentConfig};
use meter_collector::{run_collector, CollectorConfig, UsageResponse};

mod torture;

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
    Collector {
        /// SQLite database path.
        #[arg(long, default_value = "/var/lib/virtax-meter/meter.db")]
        db: PathBuf,
        /// Listen address (non-loopback binds require --token-file).
        #[arg(long, default_value = "127.0.0.1:9090")]
        listen: SocketAddr,
        /// Optional bearer token file; required for non-loopback binds.
        #[arg(long)]
        token_file: Option<PathBuf>,
        /// Nominal sample interval in milliseconds, used to bound loss/state rows.
        #[arg(long, default_value_t = 5000)]
        sample_interval_ms: u64,
        /// Maximum memory-integral gap in milliseconds.
        #[arg(long, default_value_t = 15000)]
        max_gap_ms: u64,
        /// Test-only: disable dedupe/stale checks to prove the negative control.
        #[arg(long)]
        unsafe_disable_dedupe: bool,
    },
    /// Show accumulated usage for one machine.
    Usage {
        /// Machine ID reported by virtax.
        machine: String,
        /// Print JSON (same schema as GET /machines/{id}/usage).
        #[arg(long)]
        json: bool,
        /// Collector base URL.
        #[arg(long, default_value = "http://127.0.0.1:9090")]
        collector: String,
        /// Optional bearer token file for collector requests.
        #[arg(long)]
        token_file: Option<PathBuf>,
        /// Inclusive range start, Unix milliseconds.
        #[arg(long)]
        from: Option<i64>,
        /// Inclusive range end, Unix milliseconds.
        #[arg(long)]
        to: Option<i64>,
    },
    /// Run the randomized torture test.
    Torture(torture::TortureArgs),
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
        Command::Collector {
            db,
            listen,
            token_file,
            sample_interval_ms,
            max_gap_ms,
            unsafe_disable_dedupe,
        } => {
            let config = CollectorConfig {
                db_path: db,
                listen,
                token_file,
                unsafe_disable_dedupe,
                sample_interval_ms,
                max_gap_ns: max_gap_ms.saturating_mul(1_000_000),
            };
            run_collector(config)
        }
        Command::Usage {
            machine,
            json,
            collector,
            token_file,
            from,
            to,
        } => {
            let usage = fetch_usage(&collector, &machine, token_file.as_ref(), from, to)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&usage)?);
            } else {
                print_human_usage(&usage);
            }
            Ok(())
        }
        Command::Torture(args) => torture::run(args),
    }
}

fn read_token(token_file: Option<&PathBuf>) -> Result<Option<String>> {
    match token_file {
        Some(path) => {
            let token = fs::read_to_string(path)
                .with_context(|| format!("reading token file {}", path.display()))?
                .trim()
                .to_owned();
            if token.is_empty() {
                bail!("token file {} is empty", path.display());
            }
            Ok(Some(token))
        }
        None => Ok(None),
    }
}

fn fetch_usage(
    collector: &str,
    machine: &str,
    token_file: Option<&PathBuf>,
    from: Option<i64>,
    to: Option<i64>,
) -> Result<UsageResponse> {
    let base = collector.trim_end_matches('/');
    if base.is_empty() {
        bail!("collector URL is empty");
    }
    let mut url = format!("{base}/machines/{machine}/usage");
    match (from, to) {
        (Some(from), Some(to)) => url.push_str(&format!("?from={from}&to={to}")),
        (Some(from), None) => url.push_str(&format!("?from={from}")),
        (None, Some(to)) => url.push_str(&format!("?to={to}")),
        (None, None) => {}
    }
    let token = read_token(token_file)?;
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(3))
        .timeout_read(Duration::from_secs(5))
        .build();
    let mut request = agent.get(&url).set("Accept", "application/json");
    if let Some(token) = &token {
        request = request.set("Authorization", &format!("Bearer {token}"));
    }
    match request.call() {
        Ok(response) => {
            let text = response
                .into_string()
                .with_context(|| format!("reading usage JSON from {url}"))?;
            serde_json::from_str::<UsageResponse>(&text)
                .with_context(|| format!("parsing usage JSON from {url}"))
        }
        Err(ureq::Error::Status(code, response)) => {
            let body = response.into_string().unwrap_or_default();
            bail!(
                "collector returned HTTP {code} for machine {machine}: {}",
                body.trim()
            )
        }
        Err(ureq::Error::Transport(error)) => {
            bail!("collector request to {url} failed: {error}")
        }
    }
}

fn print_human_usage(usage: &UsageResponse) {
    println!("machine: {}", usage.machine_id);
    println!("cpu_ns: {}", usage.cpu_ns);
    println!("memory_byte_seconds: {}", usage.memory_byte_seconds);
    println!("net_rx_bytes: {}", usage.net_rx_bytes);
    println!("net_tx_bytes: {}", usage.net_tx_bytes);
    println!("running_ms: {}", usage.running_ms);
    println!("hibernated_ms: {}", usage.hibernated_ms);
    println!("unobserved_ms: {}", usage.unobserved_ms);
    println!("max_lost_ms: {}", usage.max_lost_ms);
    println!("samples_accepted: {}", usage.samples_accepted);
    println!("updated_at_ms: {}", usage.updated_at_ms);
}
