//! `vx --json` metadata adapter plus worker-log tap mapping.
//!
//! The virtax CLI is the day-one fallback metadata source. Phase polling via
//! `vx machine list --json` is the reconciliation source of truth; the worker
//! journal supplies the deterministic tap -> machine relation.

use std::collections::BTreeMap;
use std::process::Command;

use anyhow::{anyhow, Context, Result};
use serde_json::Value;

use crate::metadata::{MachineInfo, MetadataSource};

#[derive(Debug, Clone)]
pub struct VxCliAdapter {
    vx_bin: String,
    journal_unit: String,
}

impl Default for VxCliAdapter {
    fn default() -> Self {
        Self::new("vx", "virtax-worker")
    }
}

impl VxCliAdapter {
    pub fn new(vx_bin: impl Into<String>, journal_unit: impl Into<String>) -> Self {
        Self {
            vx_bin: vx_bin.into(),
            journal_unit: journal_unit.into(),
        }
    }

    pub fn from_env() -> Self {
        let vx_bin = std::env::var("VIRTAX_METER_VX_BIN").unwrap_or_else(|_| "vx".to_owned());
        let journal_unit = std::env::var("VIRTAX_METER_JOURNAL_UNIT")
            .unwrap_or_else(|_| "virtax-worker".to_owned());
        Self::new(vx_bin, journal_unit)
    }

    pub fn vx_bin(&self) -> &str {
        &self.vx_bin
    }

    pub fn journal_unit(&self) -> &str {
        &self.journal_unit
    }

    fn run_vx_machine_list(&self) -> Result<String> {
        let output = Command::new(&self.vx_bin)
            .args(["machine", "list", "--json"])
            .output()
            .with_context(|| format!("running `{} machine list --json`", self.vx_bin))?;
        if !output.status.success() {
            return Err(anyhow!(
                "`{} machine list --json` failed ({}): {}",
                self.vx_bin,
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    fn run_worker_journal(&self) -> Result<String> {
        let output = Command::new("journalctl")
            .args(["-u", &self.journal_unit, "-o", "cat", "--no-pager"])
            .env("SYSTEMD_COLORS", "0")
            .output()
            .with_context(|| format!("running journalctl for {}", self.journal_unit))?;
        if !output.status.success() {
            return Err(anyhow!(
                "`journalctl -u {}` failed ({}): {}",
                self.journal_unit,
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

impl MetadataSource for VxCliAdapter {
    fn machines(&self) -> Result<Vec<MachineInfo>> {
        let json = self.run_vx_machine_list()?;
        parse_machine_list(&json)
    }

    fn tap_mappings(&self) -> Result<BTreeMap<String, String>> {
        let log = self.run_worker_journal()?;
        Ok(parse_tap_mappings(&log))
    }
}

/// Parse `vx machine list --json` (object with `machines`, or top-level array).
pub fn parse_machine_list(json: &str) -> Result<Vec<MachineInfo>> {
    let root: Value = serde_json::from_str(json).context("parsing `vx machine list --json`")?;
    let array = if let Some(machines) = root.get("machines").and_then(Value::as_array) {
        machines
    } else if let Some(machines) = root.as_array() {
        machines
    } else {
        return Err(anyhow!("machine list JSON has no `machines` array"));
    };

    let mut machines = Vec::with_capacity(array.len());
    for item in array {
        let id = item
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("machine entry has no string `id`"))?;
        let name = item.get("name").and_then(Value::as_str).map(str::to_owned);
        let phase = item
            .get("phase")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let worker = item.get("on").and_then(Value::as_str).map(str::to_owned);
        machines.push(MachineInfo::from_phase(id, name, worker, phase));
    }
    Ok(machines)
}

/// Build tap -> machine ID from worker journal `-o cat` output.
///
/// Handles the two relevant messages in order:
/// - `the tap carries its net tap=<tap> ...` inside a
///   `virtax.machine.id=<id>` span: binds the tap;
/// - `the tap is gone tap=<tap>`: retires it (for example on hibernate).
///
/// Journald `-o cat` emits one full log record per line in order. Taps that
/// never had a carry message remain unmapped and are reported by discovery.
///
/// Output may contain ANSI color sequences (journalctl emits them even when
/// redirected in some configurations), so color escapes are stripped before
/// matching field names.
pub fn parse_tap_mappings(log_text: &str) -> BTreeMap<String, String> {
    let mut mappings = BTreeMap::new();
    for raw_line in log_text.lines() {
        let line = strip_ansi(raw_line);
        if line.contains("the tap carries its net") {
            if let (Some(tap), Some(machine)) = (
                token_after(&line, "tap="),
                token_after(&line, "virtax.machine.id="),
            ) {
                mappings.insert(tap.to_owned(), machine.to_owned());
            }
        } else if line.contains("the tap is gone") {
            if let Some(tap) = token_after(&line, "tap=") {
                mappings.remove(tap);
            }
        }
    }
    mappings
}

/// Remove ANSI CSI escape sequences such as `\x1b[3m`, `\x1b[0m`, `\x1b[2m=`.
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
    if token.is_empty() {
        None
    } else {
        Some(token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use meter_core::RunState;
    use std::path::Path;

    #[test]
    fn parse_real_machine_list_fixture() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/vx/machines.json");
        let json = std::fs::read_to_string(path).unwrap();
        let machines = parse_machine_list(&json).unwrap();
        assert!(!machines.is_empty());
        let m1 = machines
            .iter()
            .find(|m| m.id == "mch_9eb5857f020203808e05")
            .unwrap();
        assert_eq!(m1.name.as_deref(), Some("meter-m1"));
        assert_eq!(m1.state, RunState::Running);
        assert_eq!(m1.worker.as_deref(), Some("worker-0"));
    }

    #[test]
    fn parse_machine_list_rejects_malformed_json() {
        assert!(parse_machine_list("not json").is_err());
        assert!(parse_machine_list("{\"machines\":[{\"name\":\"x\"}]}").is_err());
    }

    #[test]
    fn parse_real_journal_fixture_maps_taps() {
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/vx/journal-snippet.log");
        let log = std::fs::read_to_string(path).unwrap();
        let mappings = parse_tap_mappings(&log);
        // Current active taps from the fixture capture: M1, M2, M3.
        assert_eq!(
            mappings.get("virtax-xb7fbf67").map(String::as_str),
            Some("mch_9eb5857f020203808e05")
        );
        assert_eq!(
            mappings.get("virtax-x6cf21ec").map(String::as_str),
            Some("mch_699f7dc83a80252c3bf8")
        );
        assert_eq!(
            mappings.get("virtax-x91d2dbd").map(String::as_str),
            Some("mch_94f56446a7683673b558")
        );
    }

    #[test]
    fn parse_tap_mappings_handles_create_gone_recreate() {
        let log = "\
2026-12-28T19:11:04Z INFO virtax.machine{otel.name=\"virtax.machine.start\" virtax.machine.id=mch_a}: virtax_network::network: the tap carries its net tap=virtax-xaaaa index=6
2026-12-28T19:14:35Z INFO virtax.machine{otel.name=\"virtax.machine.hibernate\" virtax.machine.id=mch_a}: virtax_network::network: the tap is gone tap=virtax-xaaaa
2026-12-28T19:14:46Z INFO virtax.machine{otel.name=\"virtax.machine.carry_on\" virtax.machine.id=mch_b}: virtax_network::network: the tap carries its net tap=virtax-xaaaa index=8 address=10.64.0.2 made=true
";
        let mappings = parse_tap_mappings(log);
        assert_eq!(
            mappings.get("virtax-xaaaa").map(String::as_str),
            Some("mch_b")
        );
        assert_eq!(mappings.len(), 1);
    }

    #[test]
    fn parse_tap_mappings_reports_simple_hex_tokens() {
        let log = "INFO virtax.machine{ virtax.machine.id=mch_123}: the tap carries its net tap=virtax-xabcdef01 index=9 address=10.64.0.4";
        let mappings = parse_tap_mappings(log);
        assert_eq!(
            mappings.get("virtax-xabcdef01").map(String::as_str),
            Some("mch_123")
        );
    }

    #[test]
    fn parse_tap_mappings_strips_ansi_colors() {
        let log = "\u{1b}[2m2026-12-28T19:11:04Z\u{1b}[0m \u{1b}[32m INFO\u{1b}[0m \u{1b}[1mvirtax.machine\u{1b}[0m{ virtax.machine.id\u{1b}[2m=\u{1b}[0mmch_abc}: the tap carries its net \u{1b}[3mtap\u{1b}[0m\u{1b}[2m=\u{1b}[0mvirtax-x12345678 index=9\n";
        let mappings = parse_tap_mappings(log);
        assert_eq!(
            mappings.get("virtax-x12345678").map(String::as_str),
            Some("mch_abc")
        );
    }
}
