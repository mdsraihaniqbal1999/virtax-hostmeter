//! Reading virtax VMM processes from procfs.
//!
//! The day-one probe confirmed:
//! - `virtax-vmm` uses fields 14+15 (`utime+stime`) of `/proc/<pid>/stat` for
//!   guest CPU time; `CLK_TCK` is 100 on the host (10 ms ticks).
//! - `/proc/<pid>/stat` field 22 (`starttime`) distinguishes a reused PID.
//! - `/proc/<pid>/smaps_rollup` supplies PSS (preferred) and RSS fallback.
//! - `/proc/<pid>/fdinfo/*` exposes `iff: <tap>` for the `/dev/net/tun` fd.
//!   A VMM with no `iff:` line is a pre-started spare, not a running machine.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatFields {
    pub utime_ticks: u64,
    pub stime_ticks: u64,
    pub starttime: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryFields {
    pub pss_bytes: u64,
    pub rss_bytes: u64,
    /// True when PSS was unavailable and RSS was substituted.
    pub used_rss_fallback: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VmmProcess {
    pub pid: u32,
    pub starttime: u64,
    pub cmdline: Vec<String>,
    pub cpu_ticks: u64,
    pub cpu_ns: u64,
    pub memory: MemoryFields,
    /// Tap names from `/proc/<pid>/fdinfo/*` `iff:` lines (sorted, unique).
    pub taps: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ProcSource {
    proc_root: PathBuf,
    clk_tck: u64,
}

impl ProcSource {
    pub fn new(proc_root: impl Into<PathBuf>, clk_tck: u64) -> Self {
        Self {
            proc_root: proc_root.into(),
            clk_tck: if clk_tck == 0 { 100 } else { clk_tck },
        }
    }

    pub fn with_default_clock(proc_root: impl Into<PathBuf>) -> Self {
        Self::new(proc_root, 100)
    }

    pub fn proc_root(&self) -> &Path {
        &self.proc_root
    }

    pub fn clk_tck(&self) -> u64 {
        self.clk_tck
    }

    /// Enumerate VDMs (virtax VMM processes) from `/proc`.
    ///
    /// Only processes whose argv[0] basename is `virtax-vmm` are returned.
    /// The worker process mentions `virtax-vmm` later in its argv, so a plain
    /// substring search would wrongly include the worker.
    pub fn list_vmm_processes(&self) -> Result<Vec<VmmProcess>> {
        let entries = fs::read_dir(&self.proc_root)
            .with_context(|| format!("reading {}", self.proc_root.display()))?;
        let mut pids = Vec::new();
        for entry in entries {
            let entry = entry.with_context(|| format!("scanning {}", self.proc_root.display()))?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if let Ok(pid) = name.parse::<u32>() {
                pids.push(pid);
            }
        }
        pids.sort_unstable();

        let mut processes = Vec::new();
        for pid in pids {
            match self.read_process(pid) {
                Ok(Some(process)) => processes.push(process),
                Ok(None) => {}
                Err(error) if is_not_found(&error) => {
                    // Process exited between listing /proc and reading it.
                }
                Err(error) => {
                    return Err(error).with_context(|| format!("reading procfs pid {pid}"));
                }
            }
        }
        Ok(processes)
    }

    /// Read one PID. Returns `Ok(None)` when it is not a virtax VMM or vanished.
    pub fn read_process(&self, pid: u32) -> Result<Option<VmmProcess>> {
        let dir = self.proc_root.join(pid.to_string());
        let cmdline_bytes = match fs::read(dir.join("cmdline")) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(error).with_context(|| format!("reading {}/cmdline", dir.display()));
            }
        };
        let cmdline = parse_cmdline(&cmdline_bytes);
        if !is_virtax_vmm(&cmdline) {
            return Ok(None);
        }

        let stat_text = match fs::read_to_string(dir.join("stat")) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(error).with_context(|| format!("reading {}/stat", dir.display()));
            }
        };
        let stat =
            parse_stat(&stat_text).with_context(|| format!("parsing {}/stat", dir.display()))?;

        let memory = match self.read_memory(&dir) {
            Ok(memory) => memory,
            Err(error) if is_not_found(&error) => return Ok(None),
            Err(error) => {
                return Err(error).with_context(|| format!("reading memory for pid {pid}"));
            }
        };

        let taps = match read_tap_names(&dir) {
            Ok(taps) => taps,
            Err(error) if is_not_found(&error) => return Ok(None),
            Err(error) => {
                return Err(error).with_context(|| format!("reading fdinfo for pid {pid}"));
            }
        };

        let cpu_ticks = stat
            .utime_ticks
            .checked_add(stat.stime_ticks)
            .ok_or_else(|| anyhow!("cpu tick sum overflow for pid {pid}"))?;
        let cpu_ns = ticks_to_ns(cpu_ticks, self.clk_tck)?;
        Ok(Some(VmmProcess {
            pid,
            starttime: stat.starttime,
            cmdline,
            cpu_ticks,
            cpu_ns,
            memory,
            taps,
        }))
    }

    fn read_memory(&self, dir: &Path) -> Result<MemoryFields> {
        let rollup_path = dir.join("smaps_rollup");
        match fs::read_to_string(&rollup_path) {
            Ok(text) => parse_smaps_rollup(&text)
                .with_context(|| format!("parsing {}", rollup_path.display())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                // Kernel or permission fallback: read VmRSS from status.
                let status_path = dir.join("status");
                let text = fs::read_to_string(&status_path)
                    .with_context(|| format!("reading {}", status_path.display()))?;
                parse_status_vmrss(&text)
                    .with_context(|| format!("parsing {}", status_path.display()))
            }
            Err(error) => Err(error).with_context(|| format!("reading {}", rollup_path.display())),
        }
    }
}

/// Parse `/proc/<pid>/stat` fields 14 (utime), 15 (stime), and 22 (starttime).
///
/// The comm field is enclosed in parentheses and may itself contain spaces or
/// `)`, so parsing anchors on the first `(` and the last `)`.
pub fn parse_stat(text: &str) -> Result<StatFields> {
    let line = text
        .lines()
        .next()
        .ok_or_else(|| anyhow!("empty stat file"))?;
    let open = line
        .find('(')
        .ok_or_else(|| anyhow!("stat line has no opening '('"))?;
    let close = line
        .rfind(')')
        .ok_or_else(|| anyhow!("stat line has no closing ')'"))?;
    if close <= open || close + 1 >= line.len() {
        bail!("malformed stat comm field");
    }
    let fields: Vec<&str> = line[close + 1..].split_whitespace().collect();
    // fields[0] is field 3 (state), so field N is fields[N - 3].
    if fields.len() <= 19 {
        bail!(
            "stat line has too few fields (need field 22, found {} total)",
            fields.len() + 2
        );
    }
    let utime_ticks = fields[11].parse::<u64>().context("stat field 14 (utime)")?;
    let stime_ticks = fields[12].parse::<u64>().context("stat field 15 (stime)")?;
    let starttime = fields[19]
        .parse::<u64>()
        .context("stat field 22 (starttime)")?;
    Ok(StatFields {
        utime_ticks,
        stime_ticks,
        starttime,
    })
}

/// Parse PSS and RSS from `/proc/<pid>/smaps_rollup`.
///
/// If `Pss:` is absent, RSS is used and `used_rss_fallback` is set true.
pub fn parse_smaps_rollup(text: &str) -> Result<MemoryFields> {
    let mut pss = None;
    let mut rss = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("Pss:") {
            pss = Some(parse_kb_value(rest).context("Pss line")?);
        } else if let Some(rest) = line.strip_prefix("Rss:") {
            rss = Some(parse_kb_value(rest).context("Rss line")?);
        }
    }
    let rss_bytes = rss.ok_or_else(|| anyhow!("smaps_rollup has no Rss line"))?;
    match pss {
        Some(pss_bytes) => Ok(MemoryFields {
            pss_bytes,
            rss_bytes,
            used_rss_fallback: false,
        }),
        None => Ok(MemoryFields {
            pss_bytes: rss_bytes,
            rss_bytes,
            used_rss_fallback: true,
        }),
    }
}

/// Parse `VmRSS:` from `/proc/<pid>/status` when smaps_rollup is unavailable.
pub fn parse_status_vmrss(text: &str) -> Result<MemoryFields> {
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let rss_bytes = parse_kb_value(rest).context("VmRSS line")?;
            return Ok(MemoryFields {
                pss_bytes: rss_bytes,
                rss_bytes,
                used_rss_fallback: true,
            });
        }
    }
    bail!("status has no VmRSS line")
}

fn parse_kb_value(rest: &str) -> Result<u64> {
    let parts: Vec<&str> = rest.split_whitespace().collect();
    if parts.len() != 2 || parts[1] != "kB" {
        bail!("expected '<number> kB', got {rest:?}");
    }
    let kb = parts[0]
        .parse::<u64>()
        .with_context(|| format!("parsing memory value {:?}", parts[0]))?;
    kb.checked_mul(1024)
        .ok_or_else(|| anyhow!("memory value {kb} kB overflows bytes"))
}

/// Parse `/proc/<pid>/cmdline` (NUL-separated arguments).
pub fn parse_cmdline(bytes: &[u8]) -> Vec<String> {
    bytes
        .split(|byte| *byte == 0)
        .filter(|part| !part.is_empty())
        .map(|part| String::from_utf8_lossy(part).into_owned())
        .collect()
}

fn is_virtax_vmm(args: &[String]) -> bool {
    args.first().is_some_and(|arg0| {
        Path::new(arg0)
            .file_name()
            .is_some_and(|name| name == "virtax-vmm")
    })
}

/// Read all `iff: <tap>` lines from `/proc/<pid>/fdinfo/*`.
pub fn read_tap_names(dir: &Path) -> Result<Vec<String>> {
    let fdinfo_dir = dir.join("fdinfo");
    let entries = match fs::read_dir(&fdinfo_dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(error).with_context(|| format!("reading {}", fdinfo_dir.display()));
        }
    };
    let mut taps = BTreeSet::new();
    for entry in entries {
        let entry = entry.with_context(|| format!("scanning {}", fdinfo_dir.display()))?;
        let text = match fs::read_to_string(entry.path()) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(error).with_context(|| format!("reading {}", entry.path().display()));
            }
        };
        if let Some(tap) = parse_fdinfo_iff(&text) {
            taps.insert(tap);
        }
    }
    Ok(taps.into_iter().collect())
}

/// Extract the interface name from a tun/tap fdinfo `iff:` line.
pub fn parse_fdinfo_iff(text: &str) -> Option<String> {
    for line in text.lines() {
        if let Some(rest) = line.trim_start().strip_prefix("iff:") {
            let name = rest.trim();
            if !name.is_empty() {
                return Some(name.to_owned());
            }
        }
    }
    None
}

/// Convert `/proc` clock ticks to nanoseconds using USER_HZ (`CLK_TCK`).
pub fn ticks_to_ns(ticks: u64, clk_tck: u64) -> Result<u64> {
    if clk_tck == 0 {
        bail!("CLK_TCK must be positive");
    }
    let ns = u128::from(ticks) * 1_000_000_000u128 / u128::from(clk_tck);
    Ok(u64::try_from(ns).unwrap_or(u64::MAX))
}

fn is_not_found(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause
            .downcast_ref::<io::Error>()
            .is_some_and(|io_error| io_error.kind() == io::ErrorKind::NotFound)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_stat(comm: &str, utime: u64, stime: u64, starttime: u64) -> String {
        // Fields 1-22 plus enough trailing fields to mimic a real stat line.
        let mut fields: Vec<String> = vec![
            "S".into(), // 3 state
            "1".into(),
            "1".into(),
            "1".into(),
            "0".into(),
            "-1".into(),
            "4194304".into(),
            "0".into(),
            "0".into(),
            "0".into(),
            "0".into(),
            utime.to_string(),     // 14
            stime.to_string(),     // 15
            "0".into(),            // 16 cutime
            "0".into(),            // 17 cstime
            "20".into(),           // 18 priority
            "0".into(),            // 19 nice
            "13".into(),           // 20 num_threads
            "0".into(),            // 21 itrealvalue
            starttime.to_string(), // 22 starttime
            "100".into(),
            "100".into(),
            "0".into(),
            "0".into(),
        ];
        while fields.len() < 49 {
            fields.push("0".into());
        }
        format!("1234 ({comm}) {}\n", fields.join(" "))
    }

    #[test]
    fn parse_stat_handles_parens_in_comm() {
        let stat = fake_stat("weird ) name ( vmm", 123, 45, 987654);
        let parsed = parse_stat(&stat).unwrap();
        assert_eq!(
            parsed,
            StatFields {
                utime_ticks: 123,
                stime_ticks: 45,
                starttime: 987654,
            }
        );
    }

    #[test]
    fn parse_stat_rejects_short_line() {
        assert!(parse_stat("1234 (vmm) S 1 2 3\n").is_err());
        assert!(parse_stat("").is_err());
    }

    #[test]
    fn parse_smaps_rollup_reads_pss_and_rss() {
        let text = "Rss: 125684 kB\nPss: 114157 kB\nPss_Anon: 1620 kB\n";
        let memory = parse_smaps_rollup(text).unwrap();
        assert_eq!(memory.pss_bytes, 114_157 * 1024);
        assert_eq!(memory.rss_bytes, 125_684 * 1024);
        assert!(!memory.used_rss_fallback);
    }

    #[test]
    fn parse_smaps_rollup_falls_back_to_rss() {
        let text = "Rss: 4096 kB\nPss_Anon: 10 kB\n";
        let memory = parse_smaps_rollup(text).unwrap();
        assert_eq!(memory.pss_bytes, 4096 * 1024);
        assert_eq!(memory.rss_bytes, 4096 * 1024);
        assert!(memory.used_rss_fallback);
    }

    #[test]
    fn parse_smaps_rollup_requires_rss() {
        assert!(parse_smaps_rollup("Pss: 1 kB\n").is_err());
        assert!(parse_smaps_rollup("Rss: nope kB\n").is_err());
    }

    #[test]
    fn parse_status_vmrss_fallback() {
        let status = "Name:\tvirtax-vmm\nVmRSS:\t    2048 kB\n";
        let memory = parse_status_vmrss(status).unwrap();
        assert_eq!(memory.rss_bytes, 2048 * 1024);
        assert_eq!(memory.pss_bytes, memory.rss_bytes);
        assert!(memory.used_rss_fallback);
    }

    #[test]
    fn parse_cmdline_splits_nul_and_filters_worker() {
        let vmm = parse_cmdline(b"/usr/local/bin/virtax-vmm\0--orders\0/run/x.sock\0");
        assert_eq!(vmm.len(), 3);
        assert!(is_virtax_vmm(&vmm));

        let worker =
            parse_cmdline(b"/usr/local/bin/virtax-worker\0--vmm\0/usr/local/bin/virtax-vmm\0");
        assert!(!is_virtax_vmm(&worker));
    }

    #[test]
    fn parse_fdinfo_iff_extracts_interface_name() {
        let text = "pos:\t0\nflags:\t02104002\niff:\tvirtax-xb7fbf67\n";
        assert_eq!(parse_fdinfo_iff(text).as_deref(), Some("virtax-xb7fbf67"));
        assert_eq!(parse_fdinfo_iff("pos:\t0\n"), None);
    }

    #[test]
    fn ticks_to_ns_uses_clk_tck() {
        assert_eq!(ticks_to_ns(1, 100).unwrap(), 10_000_000);
        assert_eq!(ticks_to_ns(302, 100).unwrap(), 3_020_000_000);
        assert!(ticks_to_ns(1, 0).is_err());
    }
}
