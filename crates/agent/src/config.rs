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
            state_dir: PathBuf::from("/var/lib/virtax-meter"),
            token_file: None,
            vx_bin: "vx".to_owned(),
            journal_unit: "virtax-worker".to_owned(),
        }
    }
}
