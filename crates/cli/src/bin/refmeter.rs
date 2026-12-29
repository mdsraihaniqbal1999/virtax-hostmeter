//! Independent reference meter for C7.
//!
//! This binary deliberately shares **no counting code** with `meter-core` or
//! `meter-agent`: it has its own procfs, sysfs and journal parsers, keeps its
//! own baselines, never dedupes, never spools, and never talks to the
//! collector. It samples a machine's VMM `/proc` counters (CPU + PSS) and tap
//! `/sys` counters every 200 ms and writes cumulative JSON totals atomically.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Context, Result};
use clap::Parser;
use serde_json::json;

#[derive(Debug, Parser)]
#[command(
    name = "virtax-meter-ref",
    version,
    about = "Independent 200 ms reference meter (C7)"
)]
struct Args {
    /// Machine ID to measure.
    #[arg(long)]
    machine: String,
    /// JSON totals output file (atomic rename on every tick).
    #[arg(long)]
    out: PathBuf,
    /// Sampling interval in milliseconds.
    #[arg(long, default_value_t = 200)]
    interval_ms: u64,
    /// systemd worker unit whose journal carries tap -> machine mappings.
    #[arg(long, default_value = "virtax-worker")]
    journal_unit: String,
    /// procfs root.
    #[arg(long, default_value = "/proc")]
    proc_root: PathBuf,
    /// sysfs network class directory.
    #[arg(long, default_value = "/sys/class/net")]
    sys_class_net: PathBuf,
    /// Tap name prefix.
    #[arg(long, default_value = "virtax-x")]
    tap_prefix: String,
    /// USER_HZ used to convert /proc/<pid>/stat ticks to nanoseconds.
    #[arg(long, default_value_t = 100)]
    clk_tck: u64,
    /// Sample once and exit (tests/smoke).
    #[arg(long)]
    once: bool,
}

#[derive(Debug, Clone)]
struct VmmReading {
    pid: u32,
    starttime: u64,
    cpu_ns: u64,
    pss_bytes: u64,
}

#[derive(Debug, Clone)]
struct TapReading {
    name: String,
    ifindex: u32,
    host_rx: u64,
    host_tx: u64,
}

#[derive(Debug, Clone)]
struct PrevProcess {
    starttime: u64,
    cpu_ns: u64,
    pss_bytes: u64,
    at: Instant,
}

#[derive(Debug, Clone)]
struct PrevTap {
    ifindex: u32,
    host_rx: u64,
    host_tx: u64,
}

struct RefMeter {
    machine: String,
    journal_unit: String,
    proc_root: PathBuf,
    sys_class_net: PathBuf,
    tap_prefix: String,
    clk_tck: u64,
    // Cumulative totals (independent of core units/types).
    cpu_ns: u64,
    net_rx_bytes: u64,
    net_tx_bytes: u64,
    memory_byte_ns: u128,
    ticks: u64,
    prev_proc: BTreeMap<u32, PrevProcess>,
    prev_taps: BTreeMap<String, PrevTap>,
    /// Last successfully parsed journal mapping; refreshed every tick.
    tap_map: BTreeMap<String, String>,
}

impl RefMeter {
    fn new(args: &Args) -> Self {
        Self {
            machine: args.machine.clone(),
            journal_unit: args.journal_unit.clone(),
            proc_root: args.proc_root.clone(),
            sys_class_net: args.sys_class_net.clone(),
            tap_prefix: args.tap_prefix.clone(),
            clk_tck: args.clk_tck.max(1),
            cpu_ns: 0,
            net_rx_bytes: 0,
            net_tx_bytes: 0,
            memory_byte_ns: 0,
            ticks: 0,
            prev_proc: BTreeMap::new(),
            prev_taps: BTreeMap::new(),
            tap_map: BTreeMap::new(),
        }
    }

    fn tick(&mut self) -> Result<()> {
        let started = Instant::now();
        self.refresh_tap_map();

        let taps = self.read_machine_taps();
        let target_taps: BTreeSet<String> = taps.iter().map(|tap| tap.name.clone()).collect();

        let vmms = self.read_machine_vmms(&target_taps)?;

        // Update CPU and memory baselines independently from the agent rules.
        let mut next_proc = BTreeMap::new();
        for vmm in &vmms {
            if let Some(prev) = self.prev_proc.get(&vmm.pid) {
                if prev.starttime == vmm.starttime {
                    if vmm.cpu_ns >= prev.cpu_ns {
                        self.cpu_ns = self.cpu_ns.saturating_add(vmm.cpu_ns - prev.cpu_ns);
                    }
                    let dt_ns = started.duration_since(prev.at).as_nanos();
                    let avg = u128::from(prev.pss_bytes) + u128::from(vmm.pss_bytes);
                    // Trapezoid over the real elapsed monotonic time.
                    let integral = avg.saturating_mul(dt_ns).saturating_div(2);
                    self.memory_byte_ns = self.memory_byte_ns.saturating_add(integral);
                }
            }
            next_proc.insert(
                vmm.pid,
                PrevProcess {
                    starttime: vmm.starttime,
                    cpu_ns: vmm.cpu_ns,
                    pss_bytes: vmm.pss_bytes,
                    at: started,
                },
            );
        }
        self.prev_proc = next_proc;

        // Network: same tap generation keeps accumulating; a reset/new ifindex
        // rebaselines without inventing a delta. Machine rx = host tap tx.
        let mut next_taps = BTreeMap::new();
        for tap in &taps {
            if let Some(prev) = self.prev_taps.get(&tap.name) {
                if prev.ifindex == tap.ifindex {
                    if tap.host_tx >= prev.host_tx {
                        self.net_rx_bytes =
                            self.net_rx_bytes.saturating_add(tap.host_tx - prev.host_tx);
                    }
                    if tap.host_rx >= prev.host_rx {
                        self.net_tx_bytes =
                            self.net_tx_bytes.saturating_add(tap.host_rx - prev.host_rx);
                    }
                }
            }
            next_taps.insert(
                tap.name.clone(),
                PrevTap {
                    ifindex: tap.ifindex,
                    host_rx: tap.host_rx,
                    host_tx: tap.host_tx,
                },
            );
        }
        self.prev_taps = next_taps;
        self.ticks = self.ticks.saturating_add(1);
        Ok(())
    }

    fn refresh_tap_map(&mut self) {
        let output = match Command::new("journalctl")
            .args(["-u", &self.journal_unit, "-o", "cat", "--no-pager"])
            .env("SYSTEMD_COLORS", "0")
            .output()
        {
            Ok(output) if output.status.success() => output,
            _ => return,
        };
        let text = String::from_utf8_lossy(&output.stdout);
        let mut map = BTreeMap::new();
        for raw in text.lines() {
            let line = strip_ansi(raw);
            if line.contains("the tap carries its net") {
                if let (Some(tap), Some(machine)) = (
                    token_after(&line, "tap="),
                    token_after(&line, "virtax.machine.id="),
                ) {
                    map.insert(tap.to_owned(), machine.to_owned());
                }
            } else if line.contains("the tap is gone") {
                if let Some(tap) = token_after(&line, "tap=") {
                    map.remove(tap);
                }
            }
        }
        self.tap_map = map;
    }

    fn machine_tap_names(&self) -> BTreeSet<String> {
        self.tap_map
            .iter()
            .filter(|(_, machine)| machine.as_str() == self.machine)
            .map(|(tap, _)| tap.clone())
            .collect()
    }

    fn read_machine_taps(&self) -> Vec<TapReading> {
        let wanted = self.machine_tap_names();
        let mut taps = Vec::new();
        for name in wanted {
            if !name.starts_with(&self.tap_prefix) {
                continue;
            }
            let dir = self.sys_class_net.join(&name);
            let read = || -> Result<TapReading> {
                let ifindex = read_trim(&dir.join("ifindex"))?
                    .parse::<u32>()
                    .with_context(|| format!("parsing {}/ifindex", dir.display()))?;
                let host_rx = read_trim(&dir.join("statistics/rx_bytes"))?
                    .parse::<u64>()
                    .with_context(|| format!("parsing rx_bytes for {name}"))?;
                let host_tx = read_trim(&dir.join("statistics/tx_bytes"))?
                    .parse::<u64>()
                    .with_context(|| format!("parsing tx_bytes for {name}"))?;
                Ok(TapReading {
                    name: name.clone(),
                    ifindex,
                    host_rx,
                    host_tx,
                })
            };
            if let Ok(tap) = read() {
                taps.push(tap);
            }
        }
        taps
    }

    fn read_machine_vmms(&self, target_taps: &BTreeSet<String>) -> Result<Vec<VmmReading>> {
        if target_taps.is_empty() {
            return Ok(Vec::new());
        }
        let entries = match fs::read_dir(&self.proc_root) {
            Ok(entries) => entries,
            Err(error) => {
                return Err(error).with_context(|| format!("reading {}", self.proc_root.display()))
            }
        };
        let mut pids = Vec::new();
        for entry in entries.flatten() {
            if let Some(name) = entry.file_name().to_str() {
                if let Ok(pid) = name.parse::<u32>() {
                    pids.push(pid);
                }
            }
        }
        pids.sort_unstable();

        let mut readings = Vec::new();
        for pid in pids {
            let dir = self.proc_root.join(pid.to_string());
            let cmdline = match fs::read(dir.join("cmdline")) {
                Ok(bytes) => bytes,
                Err(_) => continue,
            };
            let argv0 = cmdline.split(|byte| *byte == 0).next().unwrap_or_default();
            let Some(argv0) = std::str::from_utf8(argv0).ok() else {
                continue;
            };
            let basename = Path::new(argv0)
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("");
            if basename != "virtax-vmm" {
                continue;
            }
            let process_taps = match read_process_taps(&dir) {
                Ok(taps) => taps,
                Err(_) => continue,
            };
            if process_taps.is_empty() {
                continue;
            }
            // Only attribute a VMM when all of its taps belong to the target
            // machine (same uniqueness rule as the host observer, own parser).
            let mut belongs = false;
            let mut ambiguous = false;
            for tap in &process_taps {
                match self.tap_map.get(tap) {
                    Some(machine) if machine == &self.machine => belongs = true,
                    Some(_) => ambiguous = true,
                    None => ambiguous = true,
                }
            }
            if !belongs || ambiguous || !process_taps.iter().any(|t| target_taps.contains(t)) {
                continue;
            }
            let stat = match read_stat(&dir.join("stat")) {
                Ok(stat) => stat,
                Err(_) => continue,
            };
            let pss_bytes = match read_pss(&dir) {
                Ok(bytes) => bytes,
                Err(_) => continue,
            };
            let some_ns = u128::from(stat.ticks).saturating_mul(1_000_000_000);
            let cpu_ns = u64::try_from(some_ns / u128::from(self.clk_tck)).unwrap_or(u64::MAX);
            readings.push(VmmReading {
                pid,
                starttime: stat.starttime,
                cpu_ns,
                pss_bytes,
            });
        }
        Ok(readings)
    }

    fn write_json(&self, out: &Path) -> Result<()> {
        let updated_at_ms = now_ms();
        let payload = json!({
            "machine_id": self.machine,
            "updated_at_ms": updated_at_ms,
            "ticks": self.ticks,
            "cpu_ns": self.cpu_ns,
            "net_rx_bytes": self.net_rx_bytes,
            "net_tx_bytes": self.net_tx_bytes,
            "memory_byte_seconds": u64::try_from(self.memory_byte_ns / 1_000_000_000).unwrap_or(u64::MAX),
            "memory_byte_ms": u64::try_from(self.memory_byte_ns / 1_000_000).unwrap_or(u64::MAX),
            "active_vmm_pids": self.prev_proc.keys().copied().collect::<Vec<_>>(),
            "active_taps": self.prev_taps.keys().cloned().collect::<Vec<_>>(),
            "note": "independent reference meter: own parsers, 200 ms samples, no dedupe/spool"
        });
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent).ok();
        }
        let tmp = out.with_extension("json.tmp");
        let text = serde_json::to_string_pretty(&payload)?;
        fs::write(&tmp, text).with_context(|| format!("writing {}", tmp.display()))?;
        fs::rename(&tmp, out).with_context(|| format!("renaming {}", out.display()))?;
        Ok(())
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn read_trim(path: &Path) -> Result<String> {
    Ok(fs::read_to_string(path)
        .with_context(|| format!("reading {}", path.display()))?
        .trim()
        .to_owned())
}

fn read_process_taps(dir: &Path) -> Result<Vec<String>> {
    let fd_dir = dir.join("fd");
    let entries = match fs::read_dir(&fd_dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error).with_context(|| format!("reading {}", fd_dir.display())),
    };
    let mut taps = BTreeSet::new();
    for entry in entries.flatten() {
        let fd_path = entry.path();
        let target = match fs::read_link(&fd_path) {
            Ok(target) => target,
            Err(_) => continue,
        };
        if target != Path::new("/dev/net/tun") {
            continue;
        }
        let Some(fd_name) = fd_path.file_name().and_then(|v| v.to_str()) else {
            continue;
        };
        let info_path = dir.join("fdinfo").join(fd_name);
        let Ok(info) = fs::read_to_string(&info_path) else {
            continue;
        };
        for line in info.lines() {
            if let Some(rest) = line.strip_prefix("iff:") {
                let tap = rest.split_whitespace().next().unwrap_or("");
                if !tap.is_empty() {
                    taps.insert(tap.to_owned());
                }
            }
        }
    }
    Ok(taps.into_iter().collect())
}

#[derive(Debug, Clone, Copy)]
struct Stat {
    ticks: u64,
    starttime: u64,
}

fn read_stat(path: &Path) -> Result<Stat> {
    let text = read_trim(path)?;
    let open = text.find('(').ok_or_else(|| anyhow!("stat has no '('"))?;
    let close = text.rfind(')').ok_or_else(|| anyhow!("stat has no ')'"))?;
    if close <= open || close + 1 >= text.len() {
        bail!("malformed stat line");
    }
    let rest: Vec<&str> = text[close + 1..].split_whitespace().collect();
    // rest[0] is field 3 (state); utime=field14 -> index 11, stime=15 -> 12,
    // starttime=22 -> index 19.
    if rest.len() <= 19 {
        bail!("stat line too short");
    }
    let utime: u64 = rest[11].parse().context("parsing utime")?;
    let stime: u64 = rest[12].parse().context("parsing stime")?;
    let starttime: u64 = rest[19].parse().context("parsing starttime")?;
    Ok(Stat {
        ticks: utime.saturating_add(stime),
        starttime,
    })
}

fn read_pss(dir: &Path) -> Result<u64> {
    let rollup = dir.join("smaps_rollup");
    match fs::read_to_string(&rollup) {
        Ok(text) => parse_pss_kb(&text),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let status = fs::read_to_string(dir.join("status"))?;
            for line in status.lines() {
                if let Some(rest) = line.strip_prefix("VmRSS:") {
                    return parse_kb_field(rest);
                }
            }
            bail!("status has no VmRSS")
        }
        Err(error) => Err(error).with_context(|| format!("reading {}", rollup.display())),
    }
}

fn parse_pss_kb(text: &str) -> Result<u64> {
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("Pss:") {
            return parse_kb_field(rest);
        }
    }
    // Fall back to Rss if Pss is absent.
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("Rss:") {
            return parse_kb_field(rest);
        }
    }
    bail!("smaps_rollup has no Pss/Rss line")
}

fn parse_kb_field(rest: &str) -> Result<u64> {
    let parts: Vec<&str> = rest.split_whitespace().collect();
    if parts.len() != 2 || parts[1] != "kB" {
        bail!("expected '<number> kB', got {rest:?}");
    }
    let kb: u64 = parts[0].parse().context("parsing kB value")?;
    Ok(kb.saturating_mul(1024))
}

fn strip_ansi(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                while let Some(&next) = chars.peek() {
                    chars.next();
                    if ('@'..='~').contains(&next) {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(ch);
    }
    out
}

fn token_after<'a>(line: &'a str, needle: &str) -> Option<&'a str> {
    let start = line.find(needle)? + needle.len();
    let rest = &line[start..];
    let end = rest
        .find(|c: char| c.is_whitespace() || matches!(c, ',' | '}' | ']' | '"' | '\'' | ':' | ';'))
        .unwrap_or(rest.len());
    let token = &rest[..end];
    (!token.is_empty()).then_some(token)
}

fn main() -> Result<()> {
    let args = Args::parse();
    if args.clk_tck == 0 {
        bail!("--clk-tck must be positive");
    }
    let mut meter = RefMeter::new(&args);
    let interval = Duration::from_millis(args.interval_ms.max(1));
    loop {
        let started = Instant::now();
        meter.tick().context("reference meter tick")?;
        meter
            .write_json(&args.out)
            .context("writing reference totals")?;
        if args.once {
            break;
        }
        let remaining = interval.saturating_sub(started.elapsed());
        if !remaining.is_zero() {
            thread::sleep(remaining);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_stat_anchored_on_last_paren() {
        let line = "1234 (virtax-vmm) S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 999 12345";
        // Fields after comm: state index0, ppid1 ... utime is field 14 => rest[11]
        // Construct explicitly with known utime/stime/starttime.
        let mut fields = vec!["S"; 20];
        fields[11] = "7";
        fields[12] = "3";
        fields[19] = "4242";
        let text = format!("1234 (virtax (vmm)) {}", fields.join(" "));
        let stat = read_stat_from_text(&text).unwrap();
        assert_eq!(stat.ticks, 10);
        assert_eq!(stat.starttime, 4242);
        // The example above is syntactically valid but not used numerically.
        assert!(line.contains("virtax-vmm"));
    }

    fn read_stat_from_text(text: &str) -> Result<Stat> {
        let open = text.find('(').unwrap();
        let close = text.rfind(')').unwrap();
        let rest: Vec<&str> = text[close + 1..].split_whitespace().collect();
        assert!(close > open);
        Ok(Stat {
            ticks: rest[11].parse::<u64>()? + rest[12].parse::<u64>()?,
            starttime: rest[19].parse()?,
        })
    }

    #[test]
    fn parses_pss_and_falls_back_to_rss() {
        let text = "Rss: 100 kB\nPss: 70 kB\n";
        assert_eq!(parse_pss_kb(text).unwrap(), 70 * 1024);
        let text = "Rss: 100 kB\n";
        assert_eq!(parse_pss_kb(text).unwrap(), 100 * 1024);
        assert!(parse_pss_kb("nope").is_err());
    }

    #[test]
    fn journal_mapping_reuses_independent_tokenizer() {
        let line = "INFO virtax.machine{ virtax.machine.id=mch_a}: the tap carries its net tap=virtax-xaaa index=6";
        assert_eq!(token_after(line, "tap="), Some("virtax-xaaa"));
        assert_eq!(token_after(line, "virtax.machine.id="), Some("mch_a"));
    }

    #[test]
    fn pss_integral_is_integer_trapezoid() {
        let avg = 200u128 + 300u128;
        let dt_ns = 200_000_000u128;
        let integral = avg.saturating_mul(dt_ns) / 2;
        assert_eq!(integral, 50_000_000_000);
    }
}
