//! Runtime configuration for the host-side agent and the probe tool.
//!
//! Paths are explicit so tests can point the agent at captured `/proc` and
//! `/sys` fixtures without needing root or a live virtax cluster.

use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentConfig {
    /// Root of the procfs tree to inspect (normally `/proc`).
    pub proc_root: PathBuf,
    /// sysfs network class directory (normally `/sys/class/net`).
    pub sys_class_net: PathBuf,
    /// Prefix of virtax worker taps (worker starts with `--taps virtax-x`).
    pub tap_prefix: String,
    /// USER_HZ used by `/proc/<pid>/stat` (the virtax host probe measured 100).
    pub clk_tck: u64,
    /// Logical worker ID reported in samples.
    pub worker_id: String,
    /// Sampling interval in milliseconds.
    pub interval_ms: u64,
    /// Collector base URL.
    pub collector_url: String,
    /// Directory for the agent's write-ahead state and spool.
    pub state_dir: PathBuf,
    /// Optional shared bearer token file.
    pub token_file: Option<PathBuf>,
    /// Path or name of the `vx` CLI.
    pub vx_bin: String,
    /// systemd unit whose journal carries worker tap-to-machine messages.
    pub journal_unit: String,
    /// Maximum age of an unacknowledged spooled sample (default 1 hour).
    pub spool_max_age_ms: u64,
    /// Maximum size of the unacknowledged spool in bytes (default 16 MiB).
    pub spool_max_bytes: u64,
    /// Initial retry delay for the sender in milliseconds.
    pub retry_initial_ms: u64,
    /// Maximum retry delay for the sender in milliseconds.
    pub retry_max_ms: u64,
    /// Per-request HTTP timeout in milliseconds.
    pub http_timeout_ms: u64,
    /// Run a single tick and exit (used by smoke tests).
    pub once: bool,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            proc_root: PathBuf::from("/proc"),
            sys_class_net: PathBuf::from("/sys/class/net"),
            tap_prefix: "virtax-x".to_owned(),
            clk_tck: 100,
            worker_id: "worker-0".to_owned(),
            interval_ms: 5_000,
            collector_url: "http://127.0.0.1:9090".to_owned(),
            state_dir: PathBuf::from("/var/lib/virtax-meter/agent"),
            token_file: None,
            vx_bin: "vx".to_owned(),
            journal_unit: "virtax-worker".to_owned(),
            spool_max_age_ms: 3_600_000,
            spool_max_bytes: 16 * 1024 * 1024,
            retry_initial_ms: 250,
            retry_max_ms: 30_000,
            http_timeout_ms: 5_000,
            once: false,
        }
    }
}

/// Parse a short duration such as `5s`, `250ms`, `1m` or plain milliseconds.
pub fn parse_duration_ms(text: &str) -> Result<u64, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("duration is empty".to_owned());
    }
    let (number, multiplier) = if let Some(value) = text.strip_suffix("ms") {
        (value, 1u64)
    } else if let Some(value) = text.strip_suffix('s') {
        (value, 1_000u64)
    } else if let Some(value) = text.strip_suffix('m') {
        (value, 60_000u64)
    } else if let Some(value) = text.strip_suffix('h') {
        (value, 3_600_000u64)
    } else {
        (text, 1u64)
    };
    let value = number
        .trim()
        .parse::<u64>()
        .map_err(|_| format!("invalid duration {text:?}"))?;
    value
        .checked_mul(multiplier)
        .filter(|ms| *ms > 0)
        .ok_or_else(|| format!("duration {text:?} must be positive and not overflow"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duration_parser_handles_units() {
        assert_eq!(parse_duration_ms("5s").unwrap(), 5_000);
        assert_eq!(parse_duration_ms("250ms").unwrap(), 250);
        assert_eq!(parse_duration_ms("2m").unwrap(), 120_000);
        assert_eq!(parse_duration_ms("1h").unwrap(), 3_600_000);
        assert_eq!(parse_duration_ms("100").unwrap(), 100);
        assert!(parse_duration_ms("0s").is_err());
        assert!(parse_duration_ms("nope").is_err());
        assert!(parse_duration_ms("").is_err());
    }
}
