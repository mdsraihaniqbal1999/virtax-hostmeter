//! C7 seeded torture driver and dedupe-off negative control.
//!
//! The driver is a harness, not part of the counting path: it drives `vx`,
//! kills/restarts the agent and collector through pid files + restart helper
//! commands, replays raw HTTP samples, and compares the collector's usage with
//! the independent reference meter snapshot and the action timeline.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Context, Result};
use clap::Args;
use meter_collector::UsageResponse;
use rusqlite::{params, Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Debug, Clone, Args)]
pub struct TortureArgs {
    /// Collector base URL (for example http://127.0.0.1:9093).
    #[arg(long)]
    pub collector: String,
    /// Number of seeded action cycles.
    #[arg(long, default_value_t = 50)]
    pub cycles: u32,
    /// Seed for the deterministic action RNG (recorded in the report).
    #[arg(long, default_value_t = 42)]
    pub seed: u64,
    /// Target machine ID.
    #[arg(long)]
    pub machine: String,
    /// Collector SQLite database path (used for read-only replay and audits).
    #[arg(long)]
    pub db: PathBuf,
    /// Independent reference meter JSON output file.
    #[arg(long)]
    pub ref_file: Option<PathBuf>,
    /// Report output directory.
    #[arg(long, default_value = "docs/results")]
    pub report_dir: PathBuf,
    /// Dedupe-off negative-control mode.
    #[arg(long)]
    pub negctl: bool,
    /// vx CLI path.
    #[arg(long, default_value = "vx")]
    pub vx_bin: String,
    /// Agent pid file controlled by the orchestrator.
    #[arg(long)]
    pub agent_pid_file: Option<PathBuf>,
    /// Shell command that starts the agent and updates its pid file.
    #[arg(long)]
    pub restart_agent_cmd: Option<String>,
    /// Collector pid file controlled by the orchestrator.
    #[arg(long)]
    pub collector_pid_file: Option<PathBuf>,
    /// Shell command that starts the collector and updates its pid file.
    #[arg(long)]
    pub restart_collector_cmd: Option<String>,
    /// Peer machine IP for in-guest network load (M2).
    #[arg(long, default_value = "10.64.0.3")]
    pub peer_ip: String,
    /// Poll bound in milliseconds used for state-transition checks.
    #[arg(long, default_value_t = 5000)]
    pub poll_bound_ms: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
struct RefTotals {
    machine_id: String,
    updated_at_ms: i64,
    ticks: u64,
    cpu_ns: u64,
    net_rx_bytes: u64,
    net_tx_bytes: u64,
    memory_byte_seconds: u64,
    #[serde(default)]
    active_vmm_pids: Vec<u32>,
    #[serde(default)]
    active_taps: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
struct Check {
    name: String,
    pass: bool,
    detail: String,
}

#[derive(Debug, Clone, Serialize)]
struct Checkpoint {
    label: String,
    at_ms: i64,
    usage: UsageResponse,
    reference: Option<RefTotals>,
}

#[derive(Debug, Clone, Serialize)]
struct ForkEvidence {
    child_id: String,
    parent_before: UsageResponse,
    child_first: UsageResponse,
    child_after: UsageResponse,
    parent_after: UsageResponse,
    first_spawn_ms: i64,
    child_after_ms: i64,
}

#[derive(Debug, Clone, Serialize)]
struct TimelineEvent {
    cycle: u32,
    at_ms: i64,
    action: String,
    ok: bool,
    detail: String,
}

#[derive(Debug, Clone)]
struct ForkCleanup {
    child_id: String,
    point_id: String,
    disk_id: String,
}

struct SplitMix64(u64);

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_add(0x9e37_79b9_7f4a_7c15))
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn pick(&mut self, max: u64) -> u64 {
        if max <= 1 {
            0
        } else {
            self.next() % max
        }
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(3))
        .timeout_read(Duration::from_secs(5))
        .build()
}

fn usage_url(collector: &str, machine: &str) -> String {
    format!(
        "{}/machines/{}/usage",
        collector.trim_end_matches('/'),
        machine
    )
}

fn get_usage_opt(collector: &str, machine: &str) -> Result<Option<UsageResponse>> {
    let url = usage_url(collector, machine);
    match agent().get(&url).call() {
        Ok(response) => {
            let text = response.into_string().context("reading usage response")?;
            let usage = serde_json::from_str::<UsageResponse>(&text)
                .with_context(|| format!("parsing usage JSON from {url}"))?;
            Ok(Some(usage))
        }
        Err(ureq::Error::Status(404, _)) => Ok(None),
        Err(ureq::Error::Status(code, response)) => bail!(
            "GET {url} returned HTTP {code}: {}",
            response.into_string().unwrap_or_default().trim()
        ),
        Err(ureq::Error::Transport(error)) => Err(anyhow!("GET {url} failed: {error}")),
    }
}

fn get_usage(collector: &str, machine: &str) -> Result<UsageResponse> {
    get_usage_opt(collector, machine)?.ok_or_else(|| anyhow!("usage 404 for {machine}"))
}

fn post_sample(collector: &str, raw: &str) -> Result<(u16, String)> {
    let url = format!("{}/samples", collector.trim_end_matches('/'));
    match agent()
        .post(&url)
        .set("Content-Type", "application/json")
        .send_string(raw)
    {
        Ok(response) => {
            let status = response.status();
            let text = response.into_string().unwrap_or_default();
            Ok((status, text))
        }
        Err(ureq::Error::Status(code, response)) => {
            Ok((code, response.into_string().unwrap_or_default()))
        }
        Err(ureq::Error::Transport(error)) => Err(anyhow!("POST {url} failed: {error}")),
    }
}

fn parse_status(text: &str) -> String {
    serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|v| v.get("status").and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_else(|| text.trim().to_owned())
}

fn read_ref(path: &Path) -> Result<RefTotals> {
    let text = fs::read_to_string(path)
        .with_context(|| format!("reading reference totals {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
}

fn wait_ref_fresh(path: &Path, max_age_ms: i64, timeout: Duration) -> Result<RefTotals> {
    let deadline = Instant::now() + timeout;
    loop {
        let reference = read_ref(path)?;
        if now_ms() - reference.updated_at_ms <= max_age_ms {
            return Ok(reference);
        }
        if Instant::now() >= deadline {
            bail!(
                "reference meter {} is stale (age {} ms)",
                path.display(),
                now_ms() - reference.updated_at_ms
            );
        }
        thread::sleep(Duration::from_millis(100));
    }
}

fn open_readonly(db: &Path) -> Result<Connection> {
    let conn = Connection::open_with_flags(
        db,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    )
    .with_context(|| format!("opening collector DB {} read-only", db.display()))?;
    conn.busy_timeout(Duration::from_millis(2_000))?;
    Ok(conn)
}

fn read_raw_samples(db: &Path, machine: &str, limit: usize, newest: bool) -> Result<Vec<String>> {
    let conn = open_readonly(db)?;
    let sql = if newest {
        "SELECT raw_json FROM samples WHERE machine_id = ?1
         ORDER BY ts_ms DESC, seq DESC LIMIT ?2"
    } else {
        "SELECT raw_json FROM samples WHERE machine_id = ?1
         ORDER BY ts_ms ASC, seq ASC LIMIT ?2"
    };
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map(params![machine, limit as i64], |row| {
        row.get::<_, String>(0)
    })?;
    let mut raws = Vec::new();
    for row in rows {
        raws.push(row?);
    }
    if newest {
        raws.reverse();
    }
    Ok(raws)
}

/// Pick a chronological batch for the dedupe-off control. Prefer a window
/// that contains real CPU/network deltas from the captured stream, falling
/// back to the first samples only when the stream is completely idle.
fn read_negctl_samples(db: &Path, machine: &str) -> Result<Vec<String>> {
    let conn = open_readonly(db)?;
    let anchor: Option<i64> = conn.query_row(
        "SELECT MIN(ts_ms) FROM deltas
         WHERE machine_id = ?1
           AND (cpu_ns > 0 OR net_rx_bytes > 0 OR net_tx_bytes > 0)",
        params![machine],
        |row| row.get(0),
    )?;
    let mut raws = Vec::new();
    if let Some(ts) = anchor {
        let start = ts.saturating_sub(500);
        let mut stmt = conn.prepare(
            "SELECT raw_json FROM samples
             WHERE machine_id = ?1 AND ts_ms >= ?2
             ORDER BY ts_ms ASC, seq ASC LIMIT 20",
        )?;
        let rows = stmt.query_map(params![machine, start], |row| row.get::<_, String>(0))?;
        for row in rows {
            raws.push(row?);
        }
    }
    if raws.len() < 2 {
        raws = read_raw_samples(db, machine, 20, false)?;
    }
    Ok(raws)
}

fn first_state_ts(db: &Path, machine: &str) -> Result<Option<i64>> {
    let conn = open_readonly(db)?;
    let value: Option<i64> = conn.query_row(
        "SELECT MIN(ts_ms) FROM state_events WHERE machine_id = ?1",
        params![machine],
        |row| row.get(0),
    )?;
    Ok(value)
}

fn max_state_ts(db: &Path, machine: &str, state: &str) -> Result<Option<i64>> {
    let conn = open_readonly(db)?;
    let value: Option<i64> = conn.query_row(
        "SELECT MAX(ts_ms) FROM state_events WHERE machine_id = ?1 AND state = ?2",
        params![machine, state],
        |row| row.get(0),
    )?;
    Ok(value)
}

fn wait_state_observed(
    db: &Path,
    machine: &str,
    state: &str,
    previous_max: i64,
    timeout: Duration,
) -> Result<Option<i64>> {
    let deadline = Instant::now() + timeout;
    loop {
        let current = max_state_ts(db, machine, state)?.unwrap_or(0);
        if current > previous_max {
            return Ok(Some(current));
        }
        if Instant::now() >= deadline {
            return Ok(None);
        }
        thread::sleep(Duration::from_millis(25));
    }
}

fn wait_pid_gone(pid: u32, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if !Path::new(&format!("/proc/{pid}")).exists() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(25));
    }
}

fn wait_pid_file_new(path: &Path, old: u32, timeout: Duration) -> Result<u32> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(text) = fs::read_to_string(path) {
            if let Ok(pid) = text.trim().parse::<u32>() {
                if pid != old && Path::new(&format!("/proc/{pid}")).exists() {
                    return Ok(pid);
                }
            }
        }
        if Instant::now() >= deadline {
            bail!("timed out waiting for new pid in {}", path.display());
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn fmt_utc(ms: i64) -> String {
    // Civil date from Unix milliseconds (Howard Hinnant's algorithm).
    let days = ms.div_euclid(86_400_000);
    let rem = ms.rem_euclid(86_400_000);
    let seconds = rem / 1000;
    let (hour, minute, second) = (seconds / 3600, (seconds % 3600) / 60, seconds % 60);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let year = y + i64::from(m <= 2);
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}

struct Runner {
    args: TortureArgs,
    rng: SplitMix64,
    timeline: Vec<TimelineEvent>,
    checkpoints: Vec<Checkpoint>,
    action_counts: BTreeMap<String, u32>,
    hibernated: bool,
    hib_start_ms: Option<i64>,
    hib_intervals: Vec<(i64, i64)>,
    state_changes: u32,
    agent_kills: u32,
    collector_restarts: u32,
    replay_batches: u32,
    replay_deliveries: u32,
    transition_latencies: Vec<(String, i64)>,
    max_poll_ms: i64,
    fork: Option<ForkCleanup>,
    fork_evidence: Vec<ForkEvidence>,
    baseline: Option<(UsageResponse, RefTotals)>,
    previous: Option<UsageResponse>,
    invariant_monotonic_ok: bool,
    invariant_ledger_ok: bool,
    invariant_conservation_ok: bool,
    invariant_state_ok: bool,
    invariant_loss_bound_ok: bool,
    invariant_errors: Vec<String>,
    replay_ok: bool,
    replay_errors: Vec<String>,
    fork_ok: bool,
    fork_errors: Vec<String>,
    final_usage: Option<UsageResponse>,
    final_ref: Option<RefTotals>,
    started_at_ms: i64,
    finished_at_ms: i64,
}

impl Runner {
    fn new(args: TortureArgs) -> Self {
        let seed = args.seed;
        Self {
            rng: SplitMix64::new(seed),
            args,
            timeline: Vec::new(),
            checkpoints: Vec::new(),
            action_counts: BTreeMap::new(),
            hibernated: false,
            hib_start_ms: None,
            hib_intervals: Vec::new(),
            state_changes: 0,
            agent_kills: 0,
            collector_restarts: 0,
            replay_batches: 0,
            replay_deliveries: 0,
            transition_latencies: Vec::new(),
            max_poll_ms: 0,
            fork: None,
            fork_evidence: Vec::new(),
            baseline: None,
            previous: None,
            invariant_monotonic_ok: true,
            invariant_ledger_ok: true,
            invariant_conservation_ok: true,
            invariant_state_ok: true,
            invariant_loss_bound_ok: true,
            invariant_errors: Vec::new(),
            replay_ok: true,
            replay_errors: Vec::new(),
            fork_ok: true,
            fork_errors: Vec::new(),
            final_usage: None,
            final_ref: None,
            started_at_ms: now_ms(),
            finished_at_ms: 0,
        }
    }

    fn push_event(&mut self, cycle: u32, action: &str, ok: bool, detail: impl Into<String>) {
        self.timeline.push(TimelineEvent {
            cycle,
            at_ms: now_ms(),
            action: action.to_owned(),
            ok,
            detail: detail.into(),
        });
    }

    fn fail_invariant(&mut self, kind: &str, message: String) {
        match kind {
            "monotonic" => self.invariant_monotonic_ok = false,
            "ledger" => self.invariant_ledger_ok = false,
            "conservation" => self.invariant_conservation_ok = false,
            "state" => self.invariant_state_ok = false,
            "loss_bound" => self.invariant_loss_bound_ok = false,
            _ => {}
        }
        self.invariant_errors.push(message);
    }

    fn vx_output(&self, args: &[&str]) -> Result<String> {
        let output = Command::new(&self.args.vx_bin)
            .args(args)
            .output()
            .with_context(|| format!("running `{} {}`", self.args.vx_bin, args.join(" ")))?;
        if !output.status.success() {
            bail!(
                "`{} {}` failed ({}): {}",
                self.args.vx_bin,
                args.join(" "),
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    fn vx_json(&self, args: &[&str]) -> Result<Value> {
        let text = self.vx_output(args)?;
        serde_json::from_str(&text).with_context(|| {
            format!(
                "parsing JSON from `{} {}`",
                self.args.vx_bin,
                args.join(" ")
            )
        })
    }

    fn phase(&self) -> Result<String> {
        let value = self.vx_json(&["machine", "get", &self.args.machine, "--json"])?;
        Ok(value
            .get("phase")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_owned())
    }

    fn ensure_phase(&mut self) -> Result<String> {
        let phase = self.phase()?;
        self.hibernated = phase == "hibernated";
        Ok(phase)
    }

    fn expected_hibernated_ms(&self) -> i64 {
        let closed: i64 = self
            .hib_intervals
            .iter()
            .map(|(start, end)| (end - start).max(0))
            .sum();
        let open = self
            .hib_start_ms
            .map(|start| (now_ms() - start).max(0))
            .unwrap_or(0);
        closed + open
    }

    fn checkpoint(&mut self, label: &str, require_fresh_ref: bool) -> Result<()> {
        let usage = get_usage(&self.args.collector, &self.args.machine)?;
        let reference = match &self.args.ref_file {
            Some(path) => Some(if require_fresh_ref {
                wait_ref_fresh(path, 2_000, Duration::from_secs(5))?
            } else {
                read_ref(path)?
            }),
            None => None,
        };

        if let Some(prev) = &self.previous {
            let comparisons = [
                ("cpu_ns", prev.cpu_ns, usage.cpu_ns),
                ("net_rx_bytes", prev.net_rx_bytes, usage.net_rx_bytes),
                ("net_tx_bytes", prev.net_tx_bytes, usage.net_tx_bytes),
                (
                    "memory_byte_seconds",
                    prev.memory_byte_seconds,
                    usage.memory_byte_seconds,
                ),
                ("running_ms", prev.running_ms, usage.running_ms),
                ("hibernated_ms", prev.hibernated_ms, usage.hibernated_ms),
                ("unobserved_ms", prev.unobserved_ms, usage.unobserved_ms),
                (
                    "samples_accepted",
                    prev.samples_accepted,
                    usage.samples_accepted,
                ),
            ];
            for (field, before, after) in comparisons {
                if after < before {
                    self.fail_invariant(
                        "monotonic",
                        format!("{label}: {field} decreased {before} -> {after}"),
                    );
                }
            }
        }

        // Aggregate delta ledger must equal query totals exactly.
        match open_readonly(&self.args.db).and_then(|conn| {
            let (cpu, rx, tx, mem): (i64, i64, i64, i64) = conn.query_row(
                "SELECT COALESCE(SUM(cpu_ns),0), COALESCE(SUM(net_rx_bytes),0),
                        COALESCE(SUM(net_tx_bytes),0), COALESCE(SUM(mem_byte_ms),0)
                 FROM deltas WHERE machine_id = ?1",
                params![self.args.machine],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )?;
            Ok((
                cpu.max(0) as u64,
                rx.max(0) as u64,
                tx.max(0) as u64,
                mem.max(0) as u64,
            ))
        }) {
            Ok((cpu, rx, tx, mem)) => {
                if cpu != usage.cpu_ns
                    || rx != usage.net_rx_bytes
                    || tx != usage.net_tx_bytes
                    || mem / 1000 != usage.memory_byte_seconds
                {
                    self.fail_invariant(
                        "ledger",
                        format!(
                            "{label}: API totals do not match delta ledger: api(cpu={}, rx={}, tx={}, mem_s={}) sql(cpu={}, rx={}, tx={}, mem_s={})",
                            usage.cpu_ns,
                            usage.net_rx_bytes,
                            usage.net_tx_bytes,
                            usage.memory_byte_seconds,
                            cpu,
                            rx,
                            tx,
                            mem / 1000
                        ),
                    );
                }
            }
            Err(error) => {
                self.fail_invariant("ledger", format!("{label}: ledger query failed: {error:#}"));
            }
        }

        // I4: state time conservation over the observed span.
        match first_state_ts(&self.args.db, &self.args.machine) {
            Ok(Some(first)) => {
                let covered = usage.updated_at_ms - first;
                let total = usage.running_ms + usage.hibernated_ms + usage.unobserved_ms;
                if i64::try_from(total).unwrap_or(i64::MAX) != covered {
                    self.fail_invariant(
                        "conservation",
                        format!("{label}: running+hib+unobs={total} != covered={covered}"),
                    );
                }
            }
            Ok(None) => self.fail_invariant("conservation", format!("{label}: no state events")),
            Err(error) => self.fail_invariant(
                "conservation",
                format!("{label}: reading state events failed: {error:#}"),
            ),
        }

        // State timeline comparison (actual poll latency is recorded separately).
        if self.state_changes > 0 || self.hibernated || !self.hib_intervals.is_empty() {
            let expected = self.expected_hibernated_ms().max(0);
            let actual = usage.hibernated_ms as i64;
            let bound = self.args.poll_bound_ms as i64 * (self.state_changes as i64 * 2 + 2).max(1);
            if (actual - expected).abs() > bound {
                self.fail_invariant(
                    "state",
                    format!(
                        "{label}: hibernated_ms {actual} vs timeline {expected} (bound {bound})"
                    ),
                );
            }
        }

        // Loss bounds: every row must be a bounded event (≤ 5 s nominal).
        match open_readonly(&self.args.db).and_then(|conn| {
            let bad: i64 = conn.query_row(
                "SELECT COUNT(*) FROM losses
                 WHERE (machine_id = ?1 OR machine_id IS NULL) AND max_lost_ms > 5000",
                params![self.args.machine],
                |row| row.get(0),
            )?;
            Ok(bad)
        }) {
            Ok(0) => {}
            Ok(bad) => self.fail_invariant(
                "loss_bound",
                format!("{label}: {bad} loss rows exceed max_lost_ms=5000"),
            ),
            Err(error) => self.fail_invariant(
                "loss_bound",
                format!("{label}: loss query failed: {error:#}"),
            ),
        }

        if self.baseline.is_none() {
            if let Some(reference) = &reference {
                self.baseline = Some((usage.clone(), reference.clone()));
            }
        }
        self.previous = Some(usage.clone());
        self.checkpoints.push(Checkpoint {
            label: label.to_owned(),
            at_ms: now_ms(),
            usage: usage.clone(),
            reference: reference.clone(),
        });
        self.final_usage = Some(usage);
        self.final_ref = reference;
        Ok(())
    }

    fn wait_usage_advance(
        &self,
        previous_updated: i64,
        previous_samples: u64,
        timeout: Duration,
    ) -> Result<UsageResponse> {
        let deadline = Instant::now() + timeout;
        loop {
            match get_usage_opt(&self.args.collector, &self.args.machine) {
                Ok(Some(usage))
                    if usage.updated_at_ms > previous_updated
                        && usage.samples_accepted > previous_samples =>
                {
                    return Ok(usage)
                }
                _ => {}
            }
            if Instant::now() >= deadline {
                bail!(
                    "timed out waiting for a new accepted sample after {previous_updated} / {previous_samples}"
                );
            }
            thread::sleep(Duration::from_millis(100));
        }
    }

    fn do_wait(&mut self, cycle: u32) -> Result<()> {
        let duration_ms = 4_000 + self.rng.pick(4_001);
        let start = now_ms();
        thread::sleep(Duration::from_millis(duration_ms));
        self.push_event(
            cycle,
            "wait",
            true,
            format!("slept {} ms ({} ms elapsed)", duration_ms, now_ms() - start),
        );
        Ok(())
    }

    fn do_hibernate(&mut self, cycle: u32) -> Result<()> {
        let phase = self.ensure_phase()?;
        if phase == "hibernated" {
            return self.do_wake(cycle);
        }
        if phase != "running" && phase != "paused" {
            bail!("cannot hibernate machine in phase {phase}");
        }
        let previous = max_state_ts(&self.args.db, &self.args.machine, "hibernated")?;
        let started = now_ms();
        let value = self.vx_json(&[
            "machine",
            "hibernate",
            &self.args.machine,
            "--wait",
            "--json",
        ])?;
        let done = now_ms();
        let observed = wait_state_observed(
            &self.args.db,
            &self.args.machine,
            "hibernated",
            previous.unwrap_or(0),
            Duration::from_millis(self.args.poll_bound_ms.max(1000)),
        )?;
        let latency = observed.map(|ts| (ts - done).max(0)).unwrap_or(-1);
        if latency >= 0 {
            self.max_poll_ms = self.max_poll_ms.max(latency);
            self.transition_latencies
                .push(("hibernate".to_owned(), latency));
        }
        if latency < 0 || latency > self.args.poll_bound_ms as i64 {
            self.fail_invariant(
                "state",
                format!("hibernate cycle {cycle}: poll latency {latency} ms > bound"),
            );
        }
        self.hibernated = true;
        self.hib_start_ms = Some(done);
        self.state_changes += 1;
        self.push_event(
            cycle,
            "hibernate",
            true,
            format!(
                "phase={} cmd_ms={} observed_poll_ms={} result={}",
                value.get("phase").and_then(Value::as_str).unwrap_or("?"),
                done - started,
                latency,
                value
            ),
        );
        Ok(())
    }

    fn do_wake(&mut self, cycle: u32) -> Result<()> {
        let phase = self.ensure_phase()?;
        if phase != "hibernated" {
            if phase == "running" {
                return self.do_hibernate(cycle);
            }
            bail!("cannot wake machine in phase {phase}");
        }
        let wake_started = now_ms();
        if let Some(start) = self.hib_start_ms.take() {
            self.hib_intervals.push((start, wake_started));
        }
        let previous = max_state_ts(&self.args.db, &self.args.machine, "running")?;
        let started = now_ms();
        let value = self.vx_json(&["machine", "wake", &self.args.machine, "--wait", "--json"])?;
        let done = now_ms();
        let observed = wait_state_observed(
            &self.args.db,
            &self.args.machine,
            "running",
            previous.unwrap_or(0),
            Duration::from_millis(self.args.poll_bound_ms.max(1000)),
        )?;
        let latency = observed.map(|ts| (ts - done).max(0)).unwrap_or(-1);
        if latency >= 0 {
            self.max_poll_ms = self.max_poll_ms.max(latency);
            self.transition_latencies.push(("wake".to_owned(), latency));
        }
        if latency < 0 || latency > self.args.poll_bound_ms as i64 {
            self.fail_invariant(
                "state",
                format!("wake cycle {cycle}: poll latency {latency} ms > bound"),
            );
        }
        self.hibernated = false;
        self.state_changes += 1;
        self.push_event(
            cycle,
            "wake",
            true,
            format!(
                "phase={} cmd_ms={} observed_poll_ms={} result={}",
                value.get("phase").and_then(Value::as_str).unwrap_or("?"),
                done - started,
                latency,
                value
            ),
        );
        Ok(())
    }

    fn do_load(&mut self, cycle: u32) -> Result<()> {
        let phase = self.ensure_phase()?;
        if phase == "hibernated" {
            return self.do_wake(cycle);
        }
        let which = self.rng.pick(3);
        let command = match which {
            0 => "timeout 2 yes > /dev/null || true".to_owned(),
            1 => format!(
                "dd if=/dev/zero bs=1000 count=200 2>/dev/null | nc -w 2 {} 9000",
                self.args.peer_ip
            ),
            _ => {
                "dd if=/dev/zero of=/dev/shm/c7-blob bs=1M count=64 2>/dev/null; sync; sleep 2; rm -f /dev/shm/c7-blob; sync".to_owned()
            }
        };
        let kind = ["cpu", "net", "mem"][which as usize];
        let started = now_ms();
        let output = Command::new(&self.args.vx_bin)
            .args([
                "machine",
                "exec",
                "--timeout",
                "12s",
                &self.args.machine,
                "--",
                "sh",
                "-c",
                &command,
            ])
            .output()
            .context("running guest load")?;
        let ok = output.status.success();
        let detail = format!(
            "kind={kind} cmd_ms={} rc={} stdout={:?} stderr={:?}",
            now_ms() - started,
            output.status,
            String::from_utf8_lossy(&output.stdout).trim(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
        self.push_event(cycle, "load", ok, detail);
        if !ok {
            // A load failure is a harness failure, not silently ignored.
            self.replay_errors
                .push(format!("cycle {cycle}: guest load command failed"));
            self.replay_ok = false;
        }
        Ok(())
    }

    fn do_replay(&mut self, cycle: u32) -> Result<()> {
        let raws = read_raw_samples(&self.args.db, &self.args.machine, 5, true)?;
        if raws.is_empty() {
            bail!("no stored samples available to replay");
        }
        let before = get_usage(&self.args.collector, &self.args.machine)?;
        let mut statuses: BTreeMap<String, u32> = BTreeMap::new();
        let mut deliveries = 0u32;
        for _ in 0..2 {
            for raw in &raws {
                let (code, body) = post_sample(&self.args.collector, raw)?;
                let status = if code == 200 {
                    parse_status(&body)
                } else {
                    format!("http_{code}:{}", body.trim())
                };
                *statuses.entry(status).or_insert(0) += 1;
                deliveries += 1;
            }
        }
        let after = get_usage(&self.args.collector, &self.args.machine)?;
        self.replay_batches += 1;
        self.replay_deliveries += deliveries;
        let all_duplicate = statuses.len() == 1 && statuses.contains_key("duplicate");
        let sample_count_unchanged = after.samples_accepted == before.samples_accepted;
        let unchanged = !sample_count_unchanged || before == after;
        if !all_duplicate || !unchanged {
            self.replay_ok = false;
            self.replay_errors.push(format!(
                "cycle {cycle}: replay statuses={statuses:?} samples {}->{} usage_changed={}",
                before.samples_accepted,
                after.samples_accepted,
                before != after
            ));
        }
        self.push_event(
            cycle,
            "replay",
            all_duplicate && unchanged,
            format!(
                "samples={} deliveries={} statuses={:?} samples_accepted {}->{} usage_unchanged={}",
                raws.len(),
                deliveries,
                statuses,
                before.samples_accepted,
                after.samples_accepted,
                unchanged
            ),
        );
        Ok(())
    }

    fn do_kill_agent(&mut self, cycle: u32) -> Result<()> {
        let pid_file = self
            .args
            .agent_pid_file
            .as_ref()
            .ok_or_else(|| anyhow!("--agent-pid-file is required for kill-agent action"))?;
        let restart_cmd = self
            .args
            .restart_agent_cmd
            .as_ref()
            .ok_or_else(|| anyhow!("--restart-agent-cmd is required for kill-agent action"))?;
        let pid: u32 = fs::read_to_string(pid_file)
            .with_context(|| format!("reading agent pid file {}", pid_file.display()))?
            .trim()
            .parse()
            .context("parsing agent pid")?;
        let before = get_usage(&self.args.collector, &self.args.machine)?;
        let status = Command::new("kill")
            .args(["-9", &pid.to_string()])
            .status()
            .context("running kill -9 agent")?;
        if !status.success() {
            bail!("kill -9 agent pid {pid} failed");
        }
        let gone = wait_pid_gone(pid, Duration::from_secs(5));
        if !gone {
            bail!("agent pid {pid} did not exit after SIGKILL");
        }
        let started = now_ms();
        let restart = Command::new("sh")
            .args(["-c", restart_cmd])
            .status()
            .context("running agent restart command")?;
        if !restart.success() {
            bail!("agent restart command failed: {restart_cmd}");
        }
        let new_pid = wait_pid_file_new(pid_file, pid, Duration::from_secs(15))?;
        let after = self.wait_usage_advance(
            before.updated_at_ms,
            before.samples_accepted,
            Duration::from_secs(20),
        )?;
        self.agent_kills += 1;
        self.push_event(
            cycle,
            "kill_agent",
            true,
            format!(
                "SIGKILL pid={pid} gone={gone} new_pid={new_pid} restart_ms={} samples {}->{} epoch_recovery={}",
                now_ms() - started,
                before.samples_accepted,
                after.samples_accepted,
                after.samples_accepted > before.samples_accepted
            ),
        );
        Ok(())
    }

    fn do_restart_collector(&mut self, cycle: u32) -> Result<()> {
        let pid_file = self
            .args
            .collector_pid_file
            .as_ref()
            .ok_or_else(|| anyhow!("--collector-pid-file is required for restart action"))?;
        let restart_cmd = self
            .args
            .restart_collector_cmd
            .as_ref()
            .ok_or_else(|| anyhow!("--restart-collector-cmd is required for restart action"))?;
        let pid: u32 = fs::read_to_string(pid_file)
            .with_context(|| format!("reading collector pid file {}", pid_file.display()))?
            .trim()
            .parse()
            .context("parsing collector pid")?;
        let before = get_usage(&self.args.collector, &self.args.machine)?;
        let status = Command::new("kill")
            .args(["-9", &pid.to_string()])
            .status()
            .context("running kill -9 collector")?;
        if !status.success() {
            bail!("kill -9 collector pid {pid} failed");
        }
        if !wait_pid_gone(pid, Duration::from_secs(5)) {
            bail!("collector pid {pid} did not exit after SIGKILL");
        }
        let started = now_ms();
        let restart = Command::new("sh")
            .args(["-c", restart_cmd])
            .status()
            .context("running collector restart command")?;
        if !restart.success() {
            bail!("collector restart command failed: {restart_cmd}");
        }
        let new_pid = wait_pid_file_new(pid_file, pid, Duration::from_secs(15))?;
        let after = self.wait_usage_advance(
            before.updated_at_ms,
            before.samples_accepted,
            Duration::from_secs(20),
        )?;
        self.collector_restarts += 1;
        self.push_event(
            cycle,
            "restart_collector",
            true,
            format!(
                "SIGKILL pid={pid} new_pid={new_pid} restart_replay_ms={} samples {}->{}",
                now_ms() - started,
                before.samples_accepted,
                after.samples_accepted
            ),
        );
        Ok(())
    }

    fn cleanup_fork_resources(&self, resources: &ForkCleanup) {
        let _ = self.vx_output(&[
            "machine",
            "stop",
            &resources.child_id,
            "--force",
            "--wait",
            "--json",
        ]);
        let _ = self.vx_output(&[
            "machine",
            "remove",
            &resources.child_id,
            "--disks",
            "all",
            "--json",
        ]);
        let _ = self.vx_output(&["point", "remove", &resources.point_id, "--json"]);
        let _ = self.vx_output(&["disk", "remove", &resources.disk_id, "--json"]);
    }

    fn do_fork(&mut self, cycle: u32) -> Result<()> {
        let mut phase = self.ensure_phase()?;
        if phase == "hibernated" {
            self.do_wake(cycle)?;
            phase = self.ensure_phase()?;
        }
        if phase != "running" {
            bail!("cannot fork machine in phase {phase}");
        }
        if let Some(old) = self.fork.take() {
            self.cleanup_fork_resources(&old);
        }
        let parent_before = get_usage(&self.args.collector, &self.args.machine)?;
        let name = format!("meter-fork-{}-{cycle}", self.args.seed);
        let capture = self.vx_json(&[
            "machine",
            "capture",
            &self.args.machine,
            "--name",
            &format!("meter-torture-point-{}-{cycle}", self.args.seed),
            "--json",
        ])?;
        let point_id = capture
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("capture JSON has no id"))?
            .to_owned();

        // Wait for point ready (frozen disks complete).
        let ready_deadline = Instant::now() + Duration::from_secs(25);
        let point = loop {
            let point = self.vx_json(&["point", "get", &point_id, "--json"])?;
            if point.get("ready").and_then(Value::as_bool) == Some(true) {
                break point;
            }
            if Instant::now() >= ready_deadline {
                bail!("timed out waiting for point {point_id} to become ready");
            }
            thread::sleep(Duration::from_millis(250));
        };

        let frozen_disk = point
            .get("disks")
            .and_then(Value::as_array)
            .and_then(|disks| disks.first())
            .and_then(|disk| disk.get("disk"))
            .and_then(Value::as_str)
            .or_else(|| {
                capture
                    .get("disks")
                    .and_then(Value::as_array)
                    .and_then(|disks| disks.first())
                    .and_then(|disk| disk.get("disk"))
                    .and_then(Value::as_str)
            })
            .ok_or_else(|| anyhow!("point/capture JSON has no boot disk id"))?
            .to_owned();
        let network = point
            .get("shape")
            .and_then(|shape| shape.get("devices"))
            .and_then(Value::as_array)
            .and_then(|devices| {
                devices
                    .iter()
                    .find(|device| device.get("kind").and_then(Value::as_str) == Some("net"))
            })
            .and_then(|device| device.get("network"))
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("point JSON has no network device"))?
            .to_owned();

        let disk_copy = self.vx_json(&[
            "disk",
            "copy",
            &frozen_disk,
            "--name",
            &format!("{name}-boot"),
            "--json",
        ])?;
        let disk_id = disk_copy
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("disk copy JSON has no id"))?
            .to_owned();
        let created = self.vx_json(&[
            "machine",
            "create",
            &disk_id,
            "--point",
            &point_id,
            "--name",
            &name,
            "--net",
            &format!("eth0={network}"),
            "--wait",
            "--json",
        ])?;
        let child_id = created
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("machine create JSON has no id"))?
            .to_owned();
        self.fork = Some(ForkCleanup {
            child_id: child_id.clone(),
            point_id: point_id.clone(),
            disk_id: disk_id.clone(),
        });

        // Wait for the child's first accepted sample (starts from its own
        // empty collector baseline; no parent baselines are shared).
        let first_deadline = Instant::now() + Duration::from_secs(25);
        let first = loop {
            if let Some(usage) = get_usage_opt(&self.args.collector, &child_id)? {
                break usage;
            }
            if Instant::now() >= first_deadline {
                bail!("timed out waiting for fork child {child_id} first sample");
            }
            thread::sleep(Duration::from_millis(50));
        };
        let first_spawn_ms = now_ms();
        // Two more sample ticks so the child accrues its own running/memory.
        thread::sleep(Duration::from_millis(1_000));
        let after_deadline = Instant::now() + Duration::from_secs(10);
        let child_after = loop {
            let usage = get_usage(&self.args.collector, &child_id)?;
            if usage.samples_accepted > first.samples_accepted
                && usage.running_ms > 0
                && usage.memory_byte_seconds > 0
            {
                break usage;
            }
            if Instant::now() >= after_deadline {
                bail!(
                    "fork child {child_id} did not accrue its own usage: first={first:?} latest={usage:?}"
                );
            }
            thread::sleep(Duration::from_millis(100));
        };
        let child_after_ms = now_ms();
        let parent_after = get_usage(&self.args.collector, &self.args.machine)?;

        let first_ok = first.running_ms == 0
            && first.hibernated_ms == 0
            && first.memory_byte_seconds == 0
            && first.samples_accepted == 1
            && first.cpu_ns <= 2_000_000_000
            && first.net_rx_bytes == 0
            && first.net_tx_bytes == 0;
        let accrues_ok = child_after.samples_accepted > first.samples_accepted
            && child_after.running_ms > 0
            && child_after.memory_byte_seconds > 0;
        let parent_ok = parent_after.cpu_ns >= parent_before.cpu_ns
            && parent_after.net_rx_bytes >= parent_before.net_rx_bytes
            && parent_after.net_tx_bytes >= parent_before.net_tx_bytes
            && parent_after.memory_byte_seconds >= parent_before.memory_byte_seconds;
        if !first_ok || !accrues_ok || !parent_ok {
            self.fork_ok = false;
            self.fork_errors.push(format!(
                "cycle {cycle}: child={child_id} first_ok={first_ok} accrues_ok={accrues_ok} parent_ok={parent_ok} first={first:?} after={child_after:?}"
            ));
        }
        self.fork_evidence.push(ForkEvidence {
            child_id: child_id.clone(),
            parent_before,
            child_first: first,
            child_after,
            parent_after,
            first_spawn_ms,
            child_after_ms,
        });
        self.push_event(
            cycle,
            "fork",
            first_ok && accrues_ok && parent_ok,
            format!(
                "child={child_id} point={point_id} disk={disk_id} first_ok={first_ok} accrues_ok={accrues_ok} parent_ok={parent_ok}"
            ),
        );
        Ok(())
    }

    fn choose_action(&mut self) -> &'static str {
        // Weighted seeded choice. Hibernate/Wake alternate by actual phase;
        // Fork/Load on a hibernated target wake it instead.
        let roll = self.rng.pick(100);
        match roll {
            0..=35 => "wait",
            36..=50 => "load",
            51..=61 => "replay",
            62..=71 => "hibernate", // or wake, depending on phase
            72..=80 => "fork",
            81..=88 => "kill_agent",
            _ => "restart_collector",
        }
    }

    fn run_cycle(&mut self, cycle: u32) -> Result<()> {
        let action = self.choose_action();
        *self.action_counts.entry(action.to_owned()).or_insert(0) += 1;
        match action {
            "wait" => self.do_wait(cycle)?,
            "load" => self.do_load(cycle)?,
            "replay" => self.do_replay(cycle)?,
            "hibernate" => {
                let phase = self.ensure_phase()?;
                if phase == "hibernated" {
                    *self.action_counts.entry("wake".to_owned()).or_insert(0) += 1;
                    self.do_wake(cycle)?
                } else {
                    self.do_hibernate(cycle)?
                }
            }
            "fork" => self.do_fork(cycle)?,
            "kill_agent" => self.do_kill_agent(cycle)?,
            "restart_collector" => self.do_restart_collector(cycle)?,
            other => bail!("unknown action {other}"),
        }
        // Small settle so a checkpoint sees the effect of quick actions.
        thread::sleep(Duration::from_millis(350));
        self.checkpoint(&format!("cycle-{cycle}"), false)?;
        Ok(())
    }

    fn final_checks(&mut self) -> Result<()> {
        // Ensure a fresh final sample + fresh reference snapshot.
        let before = self
            .final_usage
            .clone()
            .ok_or_else(|| anyhow!("no final usage snapshot"))?;
        let _ = self.wait_usage_advance(
            before.updated_at_ms,
            before.samples_accepted,
            Duration::from_secs(10),
        )?;
        self.checkpoint("final", true)?;

        let usage = self.final_usage.clone().unwrap();
        let reference = self.final_ref.clone().unwrap();
        let (base_usage, base_ref) = self
            .baseline
            .clone()
            .ok_or_else(|| anyhow!("no baseline checkpoint"))?;

        // Reference comparison over the common baseline -> final window.
        let meter_cpu = usage.cpu_ns.saturating_sub(base_usage.cpu_ns);
        let meter_rx = usage.net_rx_bytes.saturating_sub(base_usage.net_rx_bytes);
        let meter_tx = usage.net_tx_bytes.saturating_sub(base_usage.net_tx_bytes);
        let meter_mem = usage
            .memory_byte_seconds
            .saturating_sub(base_usage.memory_byte_seconds);
        let ref_cpu = reference.cpu_ns.saturating_sub(base_ref.cpu_ns);
        let ref_rx = reference.net_rx_bytes.saturating_sub(base_ref.net_rx_bytes);
        let ref_tx = reference.net_tx_bytes.saturating_sub(base_ref.net_tx_bytes);
        let ref_mem = reference
            .memory_byte_seconds
            .saturating_sub(base_ref.memory_byte_seconds);
        let elapsed_ms = (usage.updated_at_ms - base_usage.updated_at_ms).max(1) as u128;
        let events = u128::from(self.agent_kills + self.state_changes + self.collector_restarts);
        let tail_factor = events * 5_000;
        let cpu_allow =
            (u128::from(ref_cpu) / 100) + (tail_factor * u128::from(ref_cpu) / elapsed_ms);
        let rx_allow = (u128::from(ref_rx) / 100) + (tail_factor * u128::from(ref_rx) / elapsed_ms);
        let tx_allow = (u128::from(ref_tx) / 100) + (tail_factor * u128::from(ref_tx) / elapsed_ms);
        let mem_allow = u128::from(ref_mem) / 50;
        let cpu_diff = u128::from(meter_cpu.abs_diff(ref_cpu));
        let rx_diff = u128::from(meter_rx.abs_diff(ref_rx));
        let tx_diff = u128::from(meter_tx.abs_diff(ref_tx));
        let mem_diff = u128::from(meter_mem.abs_diff(ref_mem));
        let cpu_ok = cpu_diff <= cpu_allow;
        let rx_ok = rx_diff <= rx_allow;
        let tx_ok = tx_diff <= tx_allow;
        let mem_ok = mem_diff <= mem_allow;

        // Loss ownership: expected loss kinds must be present after events.
        let (losses, anomalies, sums, event_counts, integrity) = self.db_summary()?;
        let reason_count = |reason: &str| {
            losses
                .iter()
                .find(|row| row.get("reason").and_then(Value::as_str) == Some(reason))
                .and_then(|row| row.get("count").and_then(Value::as_u64))
                .unwrap_or(0)
        };
        let losses_owned = !losses.is_empty()
            && (self.agent_kills == 0 || reason_count("lost_agent_state") > 0)
            && (self.state_changes == 0 || reason_count("state_transition_latency") > 0);
        let hib_gap_ok = self.state_changes == 0 || reason_count("hibernate_gap") > 0;
        let anomaly_count = |kind: &str| {
            anomalies
                .iter()
                .find(|row| row.get("kind").and_then(Value::as_str) == Some(kind))
                .and_then(|row| row.get("count").and_then(Value::as_u64))
                .unwrap_or(0)
        };
        let unexpected_kinds = anomalies.iter().any(|row| {
            !matches!(
                row.get("kind").and_then(Value::as_str),
                Some("generation_changed" | "counter_rose_while_hibernated")
            )
        });
        let unexplained_hib_rises = sums
            .get("unexplained_hibernated_rises")
            .and_then(Value::as_i64)
            .unwrap_or(1);
        let forbidden_anomalies =
            !unexpected_kinds && anomaly_count("state_conflict") == 0 && unexplained_hib_rises == 0;

        let mut checks = Vec::new();
        checks.push(Check {
            name: "I1 totals monotonic non-decreasing".to_owned(),
            pass: self.invariant_monotonic_ok,
            detail: if self.invariant_monotonic_ok {
                "all checkpoint snapshots monotonic".to_owned()
            } else {
                self.invariant_errors.join("; ")
            },
        });
        checks.push(Check {
            name: "I3 API totals equal delta ledger".to_owned(),
            pass: self.invariant_ledger_ok,
            detail: if self.invariant_ledger_ok {
                "every checkpoint matched SQLite SUM(deltas)".to_owned()
            } else {
                self.invariant_errors.join("; ")
            },
        });
        checks.push(Check {
            name: "I4 state time conservation exact".to_owned(),
            pass: self.invariant_conservation_ok,
            detail: if self.invariant_conservation_ok {
                "running+hib+unobserved == covered wall time at every checkpoint".to_owned()
            } else {
                self.invariant_errors.join("; ")
            },
        });
        checks.push(Check {
            name: "state transitions match timeline within poll bound".to_owned(),
            pass: self.invariant_state_ok,
            detail: format!(
                "state changes={} max observed poll={} ms bound={} ms{}",
                self.state_changes,
                self.max_poll_ms,
                self.args.poll_bound_ms,
                if self.invariant_state_ok {
                    String::new()
                } else {
                    format!("; {}", self.invariant_errors.join("; "))
                }
            ),
        });
        checks.push(Check {
            name: "every loss row bounded <= 5 s".to_owned(),
            pass: self.invariant_loss_bound_ok,
            detail: if self.invariant_loss_bound_ok {
                "all losses.max_lost_ms <= 5000".to_owned()
            } else {
                self.invariant_errors.join("; ")
            },
        });
        checks.push(Check {
            name: "loss ownership / expected loss kinds present".to_owned(),
            pass: losses_owned && hib_gap_ok,
            detail: format!(
                "agent_kills={} state_changes={} losses={} losses_owned={} hibernate_gap_present={}",
                self.agent_kills,
                self.state_changes,
                losses.len(),
                losses_owned,
                hib_gap_ok
            ),
        });
        checks.push(Check {
            name: "no unexplained anomalies (wake-race rises must resolve to running within poll bound)"
                .to_owned(),
            pass: forbidden_anomalies,
            detail: format!(
                "anomalies={anomalies:?} unexplained_hibernated_rises={unexplained_hib_rises}"
            ),
        });
        checks.push(Check {
            name: "I5 fork child starts empty and accrues independently".to_owned(),
            pass: self.fork_ok && !self.fork_evidence.is_empty(),
            detail: if self.fork_ok {
                format!("{} fork observations passed", self.fork_evidence.len())
            } else {
                self.fork_errors.join("; ")
            },
        });
        checks.push(Check {
            name: "replay/dedupe zero effect on accepted usage".to_owned(),
            pass: self.replay_ok && self.replay_batches > 0,
            detail: if self.replay_ok {
                format!(
                    "{} batches / {} duplicate deliveries, all duplicate",
                    self.replay_batches, self.replay_deliveries
                )
            } else {
                self.replay_errors.join("; ")
            },
        });
        checks.push(Check {
            name: "reference CPU within 1% + 5s tail per event".to_owned(),
            pass: cpu_ok,
            detail: format!(
                "meter={meter_cpu} ref={ref_cpu} diff={cpu_diff} allowed={cpu_allow} (events={events}, elapsed_ms={elapsed_ms})"
            ),
        });
        checks.push(Check {
            name: "reference net RX within 1% + 5s tail per event".to_owned(),
            pass: rx_ok,
            detail: format!("meter={meter_rx} ref={ref_rx} diff={rx_diff} allowed={rx_allow}"),
        });
        checks.push(Check {
            name: "reference net TX within 1% + 5s tail per event".to_owned(),
            pass: tx_ok,
            detail: format!("meter={meter_tx} ref={ref_tx} diff={tx_diff} allowed={tx_allow}"),
        });
        checks.push(Check {
            name: "reference memory integral within 2%".to_owned(),
            pass: mem_ok,
            detail: format!(
                "meter={meter_mem} B*s ref={ref_mem} B*s diff={mem_diff} allowed={mem_allow}"
            ),
        });
        checks.push(Check {
            name: "SQLite integrity_check ok".to_owned(),
            pass: integrity == "ok",
            detail: integrity,
        });

        let verdict = if checks.iter().all(|check| check.pass) {
            "PASS"
        } else {
            "FAIL"
        };
        self.finished_at_ms = now_ms();
        let report = self.build_positive_report(
            verdict,
            &checks,
            &losses,
            &anomalies,
            &sums,
            &event_counts,
            &reference,
            &usage,
            &base_usage,
            &base_ref,
            &[
                ("cpu", meter_cpu, ref_cpu, cpu_diff, cpu_allow),
                ("net_rx", meter_rx, ref_rx, rx_diff, rx_allow),
                ("net_tx", meter_tx, ref_tx, tx_diff, tx_allow),
                (
                    "memory_byte_seconds",
                    meter_mem,
                    ref_mem,
                    mem_diff,
                    mem_allow,
                ),
            ],
        );
        let report_dir = &self.args.report_dir;
        fs::create_dir_all(report_dir)?;
        let json_path = report_dir.join(format!("run-{}.json", self.args.seed));
        let md_path = report_dir.join(format!("run-{}.md", self.args.seed));
        fs::write(&json_path, serde_json::to_string_pretty(&report)?)?;
        fs::write(&md_path, self.render_positive_markdown(&report))?;
        if verdict == "PASS" {
            Ok(())
        } else {
            bail!(
                "torture verdict FAIL; see report in {}",
                report_dir.display()
            )
        }
    }

    // Separate field would require initialization; store paths externally in run_positive.
    #[allow(clippy::type_complexity)]
    fn db_summary(&self) -> Result<(Vec<Value>, Vec<Value>, Value, (u64, u64), String)> {
        let conn = open_readonly(&self.args.db)?;
        let mut losses = Vec::new();
        {
            let mut stmt = conn.prepare(
                "SELECT reason, COUNT(*) AS count, COALESCE(MAX(max_lost_ms),0) AS max_bound_ms,
                        COALESCE(SUM(max_lost_ms),0) AS sum_max_lost_ms
                 FROM losses WHERE machine_id = ?1 OR machine_id IS NULL
                 GROUP BY reason ORDER BY reason",
            )?;
            let rows = stmt.query_map(params![self.args.machine], |row| {
                let reason: String = row.get(0)?;
                let count: i64 = row.get(1)?;
                let max_bound_ms: i64 = row.get(2)?;
                let sum_max_lost_ms: i64 = row.get(3)?;
                Ok(json!({
                    "reason": reason,
                    "count": count,
                    "max_bound_ms": max_bound_ms,
                    "sum_max_lost_ms": sum_max_lost_ms
                }))
            })?;
            for row in rows {
                losses.push(row?);
            }
        }
        let mut anomalies = Vec::new();
        {
            let mut stmt = conn.prepare(
                "SELECT kind, COUNT(*) FROM anomalies WHERE machine_id = ?1
                 GROUP BY kind ORDER BY kind",
            )?;
            let rows = stmt.query_map(params![self.args.machine], |row| {
                let kind: String = row.get(0)?;
                let count: i64 = row.get(1)?;
                Ok(json!({"kind": kind, "count": count}))
            })?;
            for row in rows {
                anomalies.push(row?);
            }
        }
        let losses_excerpt: Vec<Value> = {
            let mut stmt = conn.prepare(
                "SELECT id, at_ms, reason, max_lost_ms, detail FROM losses
                 WHERE machine_id = ?1 OR machine_id IS NULL
                 ORDER BY id DESC LIMIT 20",
            )?;
            let rows = stmt.query_map(params![self.args.machine], |row| {
                let id: i64 = row.get(0)?;
                let at_ms: Option<i64> = row.get(1)?;
                let reason: String = row.get(2)?;
                let max_lost_ms: Option<i64> = row.get(3)?;
                let detail: Option<String> = row.get(4)?;
                Ok(json!({
                    "id": id, "at_ms": at_ms, "reason": reason,
                    "max_lost_ms": max_lost_ms, "detail": detail
                }))
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            out
        };
        let sums: Value = conn.query_row(
            "SELECT COALESCE(SUM(cpu_ns),0), COALESCE(SUM(net_rx_bytes),0),
                    COALESCE(SUM(net_tx_bytes),0), COALESCE(SUM(mem_byte_ms),0)
             FROM deltas WHERE machine_id = ?1",
            params![self.args.machine],
            |row| {
                let cpu: i64 = row.get(0)?;
                let rx: i64 = row.get(1)?;
                let tx: i64 = row.get(2)?;
                let mem: i64 = row.get(3)?;
                Ok(json!({"cpu_ns": cpu, "net_rx_bytes": rx, "net_tx_bytes": tx, "mem_byte_ms": mem}))
            },
        )?;
        let events_count = (
            conn.query_row(
                "SELECT COUNT(*) FROM state_events WHERE machine_id = ?1",
                params![self.args.machine],
                |row| row.get::<_, i64>(0),
            )? as u64,
            conn.query_row(
                "SELECT COUNT(*) FROM samples WHERE machine_id = ?1",
                params![self.args.machine],
                |row| row.get::<_, i64>(0),
            )? as u64,
        );
        let unexplained_hibernated_rises: i64 = conn.query_row(
            "SELECT COUNT(*) FROM anomalies a
             WHERE a.machine_id = ?1 AND a.kind = 'counter_rose_while_hibernated'
               AND NOT EXISTS (
                 SELECT 1 FROM state_events e
                 WHERE e.machine_id = a.machine_id
                   AND e.state = 'running'
                   AND e.ts_ms >= a.ts_ms
                   AND e.ts_ms <= a.ts_ms + ?2
               )",
            params![self.args.machine, self.args.poll_bound_ms as i64],
            |row| row.get(0),
        )?;
        let integrity: String = conn.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
        Ok((
            losses,
            anomalies,
            json!({
                "ledger_sums": sums,
                "loss_excerpt": losses_excerpt,
                "unexplained_hibernated_rises": unexplained_hibernated_rises
            }),
            events_count,
            integrity,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn build_positive_report(
        &self,
        verdict: &str,
        checks: &[Check],
        losses: &[Value],
        anomalies: &[Value],
        sums: &Value,
        event_counts: &(u64, u64),
        reference: &RefTotals,
        usage: &UsageResponse,
        base_usage: &UsageResponse,
        base_ref: &RefTotals,
        comparison: &[(&str, u64, u64, u128, u128)],
    ) -> Value {
        let mut comparison_json = Vec::new();
        for (metric, meter, refv, diff, allow) in comparison {
            comparison_json.push(json!({
                "metric": metric,
                "meter_delta": meter,
                "reference_delta": refv,
                "abs_diff": diff.to_string(),
                "allowed": allow.to_string(),
                "pass": diff <= allow
            }));
        }
        json!({
            "kind": "positive-torture",
            "verdict": verdict,
            "seed": self.args.seed,
            "cycles": self.args.cycles,
            "machine": self.args.machine,
            "collector": self.args.collector,
            "db": self.args.db.display().to_string(),
            "reference_file": self.args.ref_file.as_ref().map(|p| p.display().to_string()),
            "started_at_ms": self.started_at_ms,
            "finished_at_ms": self.finished_at_ms,
            "started_at": fmt_utc(self.started_at_ms),
            "finished_at": fmt_utc(self.finished_at_ms),
            "duration_ms": self.finished_at_ms - self.started_at_ms,
            "action_counts": &self.action_counts,
            "events": {
                "agent_kills": self.agent_kills,
                "collector_restarts": self.collector_restarts,
                "state_changes": self.state_changes,
                "replay_batches": self.replay_batches,
                "replay_deliveries": self.replay_deliveries,
                "state_events": event_counts.0,
                "samples": event_counts.1,
            },
            "transition_latency_ms": &self.transition_latencies,
            "max_observed_transition_latency_ms": self.max_poll_ms,
            "baseline_usage": base_usage,
            "final_usage": usage,
            "baseline_reference": base_ref,
            "final_reference": reference,
            "reference_comparison": comparison_json,
            "checks": checks,
            "losses": losses,
            "loss_excerpt": sums.get("loss_excerpt"),
            "anomalies": anomalies,
            "fork_evidence": &self.fork_evidence,
            "timeline": &self.timeline,
            "checkpoints": &self.checkpoints,
            "raw_paths": {
                "reference_final_copy": self.args.report_dir.join(format!("ref-{}.json", self.args.seed)),
                "collector_db": self.args.db.display().to_string(),
            }
        })
    }

    fn render_positive_markdown(&self, report: &Value) -> String {
        let mut out = String::new();
        out.push_str(&format!("# Torture run — seed {}\n\n", self.args.seed));
        out.push_str(&format!(
            "- **Verdict:** **{}**\n- Machine: `{}`\n- Cycles: {}\n- Duration: {:.1} s ({} → {})\n- Collector: `{}`\n- Reference: independent 200 ms meter, no core/agent code, no dedupe/spool\n\n",
            report["verdict"].as_str().unwrap_or("?"),
            self.args.machine,
            self.args.cycles,
            report["duration_ms"].as_i64().unwrap_or(0) as f64 / 1000.0,
            report["started_at"].as_str().unwrap_or("?"),
            report["finished_at"].as_str().unwrap_or("?"),
            self.args.collector
        ));
        out.push_str("## Actions executed\n\n");
        out.push_str("| Action | Count |\n|---|---:|\n");
        for (name, count) in &self.action_counts {
            out.push_str(&format!("| {name} | {count} |\n"));
        }
        out.push_str(&format!(
            "\nInjected events: {} agent SIGKILL+restarts, {} collector SIGKILL+restarts, {} state transitions, {} replay batches ({} duplicate deliveries).\n\n",
            self.agent_kills, self.collector_restarts, self.state_changes, self.replay_batches, self.replay_deliveries
        ));
        out.push_str("## Reference vs meter (baseline → final)\n\n");
        out.push_str("| Metric | Meter delta | Reference delta | Abs diff | Allowed | Pass |\n|---|---:|---:|---:|---:|---|\n");
        if let Some(rows) = report["reference_comparison"].as_array() {
            for row in rows {
                out.push_str(&format!(
                    "| {} | {} | {} | {} | {} | {} |\n",
                    row["metric"].as_str().unwrap_or("?"),
                    row["meter_delta"],
                    row["reference_delta"],
                    row["abs_diff"],
                    row["allowed"],
                    if row["pass"].as_bool().unwrap_or(false) {
                        "✅"
                    } else {
                        "❌"
                    }
                ));
            }
        }
        out.push_str("\n## Checks\n\n");
        out.push_str("| Check | Pass | Detail |\n|---|---|---|\n");
        if let Some(checks) = report["checks"].as_array() {
            for check in checks {
                out.push_str(&format!(
                    "| {} | {} | {} |\n",
                    check["name"].as_str().unwrap_or("?"),
                    if check["pass"].as_bool().unwrap_or(false) {
                        "✅"
                    } else {
                        "❌"
                    },
                    check["detail"].as_str().unwrap_or("").replace('|', "\\|")
                ));
            }
        }
        out.push_str("\n## Loss ledger excerpt\n\n");
        out.push_str("| Reason | Count | Max bound ms | Sum bound ms |\n|---|---:|---:|---:|\n");
        if let Some(losses) = report["losses"].as_array() {
            for row in losses {
                out.push_str(&format!(
                    "| {} | {} | {} | {} |\n",
                    row["reason"].as_str().unwrap_or("?"),
                    row["count"],
                    row["max_bound_ms"],
                    row["sum_max_lost_ms"]
                ));
            }
        }
        out.push_str("\n## Anomalies\n\n");
        out.push_str(&format!(
            "`{}`\n\n",
            report["anomalies"]
                .as_array()
                .map(|rows| rows
                    .iter()
                    .map(|row| format!("{}={}", row["kind"].as_str().unwrap_or("?"), row["count"]))
                    .collect::<Vec<_>>()
                    .join(", "))
                .unwrap_or_default()
        ));
        if let Some(forks) = report["fork_evidence"].as_array() {
            out.push_str("## Fork isolation evidence\n\n");
            for fork in forks {
                out.push_str(&format!(
                    "- child `{}`: first cpu={} ns, running={} ms, mem={} B*s, samples={}; after running={} ms, mem={} B*s\n",
                    fork["child_id"].as_str().unwrap_or("?"),
                    fork["child_first"]["cpu_ns"],
                    fork["child_first"]["running_ms"],
                    fork["child_first"]["memory_byte_seconds"],
                    fork["child_first"]["samples_accepted"],
                    fork["child_after"]["running_ms"],
                    fork["child_after"]["memory_byte_seconds"]
                ));
            }
            out.push('\n');
        }
        out.push_str(&format!(
            "## Transition latency\n\n- Max observed poll latency: **{} ms** (bound {} ms)\n- Recorded transitions: `{}`\n\n",
            self.max_poll_ms,
            self.args.poll_bound_ms,
            serde_json::to_string(&self.transition_latencies).unwrap_or_default()
        ));
        out.push_str("## Raw paths\n\n");
        out.push_str(&format!(
            "- Collector DB: `{}`\n- Reference output: `{}`\n- JSON report: `{}`\n\n",
            self.args.db.display(),
            self.args
                .ref_file
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            self.args
                .report_dir
                .join(format!("run-{}.json", self.args.seed))
                .display()
        ));
        out
    }
}

// Tiny helper to avoid keeping an uninitialized field in Runner; this wrapper
// is expanded below via a local variable-free design: final_check stores paths.
impl Runner {}

fn wait_initial_agent(collector: &str, machine: &str, min_samples: u64) -> Result<UsageResponse> {
    let deadline = Instant::now() + Duration::from_secs(45);
    loop {
        if let Some(usage) = get_usage_opt(collector, machine)? {
            if usage.samples_accepted >= min_samples {
                return Ok(usage);
            }
        }
        if Instant::now() >= deadline {
            bail!("timed out waiting for {min_samples} initial accepted samples for {machine}");
        }
        thread::sleep(Duration::from_millis(150));
    }
}

fn run_positive(mut runner: Runner) -> Result<()> {
    let args = runner.args.clone();
    let harness_ready = args.agent_pid_file.is_some()
        && args.restart_agent_cmd.is_some()
        && args.collector_pid_file.is_some()
        && args.restart_collector_cmd.is_some()
        && args.ref_file.is_some();
    if !harness_ready {
        bail!(
            "positive torture requires --ref-file, --agent-pid-file, --restart-agent-cmd, \
             --collector-pid-file and --restart-collector-cmd"
        );
    }
    wait_initial_agent(&args.collector, &args.machine, 3)?;
    runner.hibernated = runner.ensure_phase()? == "hibernated";
    if runner.hibernated {
        runner.do_wake(0)?;
    }
    thread::sleep(Duration::from_millis(600));
    runner.checkpoint("baseline", true)?;

    for cycle in 1..=args.cycles {
        runner.run_cycle(cycle)?;
    }

    // Clean up the last fork before the final snapshot.
    if let Some(resources) = runner.fork.take() {
        runner.cleanup_fork_resources(&resources);
        runner.push_event(
            args.cycles,
            "cleanup_fork",
            true,
            format!("removed {}", resources.child_id),
        );
    }
    // Close an open hibernate interval for state timeline comparison; leave
    // the machine hibernated? Prefer wake it so final usage accrues and the
    // harness leaves the lab running.
    if runner.ensure_phase()? == "hibernated" {
        runner.do_wake(args.cycles)?;
        thread::sleep(Duration::from_millis(500));
    }
    runner.final_checks()?;
    Ok(())
}

fn run_negctl(args: TortureArgs) -> Result<()> {
    let raws = read_negctl_samples(&args.db, &args.machine)?;
    if raws.len() < 2 {
        bail!(
            "negative control needs at least 2 stored samples for {}, found {} in {}",
            args.machine,
            raws.len(),
            args.db.display()
        );
    }
    let before = get_usage(&args.collector, &args.machine)?;
    let mut statuses: BTreeMap<String, u64> = BTreeMap::new();
    let mut deliveries = 0u64;
    for _ in 0..args.cycles {
        for raw in &raws {
            let (code, body) = post_sample(&args.collector, raw)?;
            let status = if code == 200 {
                parse_status(&body)
            } else {
                format!("http_{code}:{}", body.trim())
            };
            *statuses.entry(status).or_insert(0) += 1;
            deliveries += 1;
        }
    }
    let after = get_usage(&args.collector, &args.machine)?;
    let diffs = json!({
        "cpu_ns": after.cpu_ns.saturating_sub(before.cpu_ns),
        "net_rx_bytes": after.net_rx_bytes.saturating_sub(before.net_rx_bytes),
        "net_tx_bytes": after.net_tx_bytes.saturating_sub(before.net_tx_bytes),
        "memory_byte_seconds": after.memory_byte_seconds.saturating_sub(before.memory_byte_seconds),
        "running_ms": after.running_ms.saturating_sub(before.running_ms),
        "hibernated_ms": after.hibernated_ms.saturating_sub(before.hibernated_ms),
    });
    let doubled = after.cpu_ns > before.cpu_ns
        || after.net_rx_bytes > before.net_rx_bytes
        || after.net_tx_bytes > before.net_tx_bytes
        || after.memory_byte_seconds > before.memory_byte_seconds;
    let verdict = if doubled { "FAIL" } else { "PASS" };
    let report = json!({
        "kind": "negative-control",
        "verdict": verdict,
        "failure_mode": if doubled { Some("double_count_detected_as_designed") } else { None },
        "expected": "FAIL (dedupe disabled + forced replay must double count)",
        "seed": args.seed,
        "cycles": args.cycles,
        "machine": args.machine,
        "collector": args.collector,
        "db": args.db,
        "stored_samples_replayed": raws.len(),
        "deliveries": deliveries,
        "statuses": statuses,
        "before": before,
        "after": after,
        "differences": diffs,
        "note": "Collector was started with --unsafe-disable-dedupe and a fresh DB; the driver replayed stored raw samples in ascending order so the first sample rebaselines downward and subsequent samples re-add counter deltas."
    });
    let dir = &args.report_dir;
    fs::create_dir_all(dir)?;
    let json_path = dir.join(format!("negctl-{}.json", args.seed));
    let md_path = dir.join(format!("negctl-{}.md", args.seed));
    fs::write(&json_path, serde_json::to_string_pretty(&report)?)?;
    let md = format!(
        "# Dedupe-off negative control — seed {}\n\n- **Verdict:** **{}** (expected FAIL by double count)\n- Machine: `{}`\n- Replayed batches/cycles: {}\n- Samples per batch: {}\n- Deliveries: {}\n- Statuses: `{}`\n\n## Totals before → after\n\n| Field | Before | After | Difference |\n|---|---:|---:|---:|\n| cpu_ns | {} | {} | {} |\n| net_rx_bytes | {} | {} | {} |\n| net_tx_bytes | {} | {} | {} |\n| memory_byte_seconds | {} | {} | {} |\n\n{}",
        args.seed,
        verdict,
        args.machine,
        args.cycles,
        raws.len(),
        deliveries,
        serde_json::to_string(&statuses).unwrap_or_default(),
        before.cpu_ns,
        after.cpu_ns,
        diffs["cpu_ns"],
        before.net_rx_bytes,
        after.net_rx_bytes,
        diffs["net_rx_bytes"],
        before.net_tx_bytes,
        after.net_tx_bytes,
        diffs["net_tx_bytes"],
        before.memory_byte_seconds,
        after.memory_byte_seconds,
        diffs["memory_byte_seconds"],
        if doubled {
            "**Double counting detected with dedupe disabled — the protection is doing real work.**"
        } else {
            "**Unexpected: no double counting observed with dedupe disabled.**"
        }
    );
    fs::write(&md_path, md)?;
    if doubled {
        Ok(())
    } else {
        bail!(
            "negative control did NOT double count; report {} verdict PASS",
            json_path.display()
        )
    }
}

pub fn run(args: TortureArgs) -> Result<()> {
    if args.negctl {
        return run_negctl(args);
    }
    let runner = Runner::new(args);
    run_positive(runner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rng_is_deterministic_for_seed() {
        let mut a = SplitMix64::new(42);
        let mut b = SplitMix64::new(42);
        let left: Vec<u64> = (0..8).map(|_| a.pick(100)).collect();
        let right: Vec<u64> = (0..8).map(|_| b.pick(100)).collect();
        assert_eq!(left, right);
        assert!(left.iter().all(|value| *value < 100));
    }

    #[test]
    fn utc_formatting_matches_known_epoch() {
        assert_eq!(fmt_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(fmt_utc(1_798_521_013_126), "2026-12-29T05:10:13Z");
    }
}
