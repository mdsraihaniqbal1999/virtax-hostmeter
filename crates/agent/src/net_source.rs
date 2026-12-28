//! Host-side network counters for virtax worker taps.
//!
//! Day-one probe: `/sys/class/net/virtax-x.../statistics/{rx,tx}_bytes` count
//! all traffic traversing the tap, including traffic redirected by virtax's
//! eBPF network path; no eBPF fallback was needed.
//!
//! Direction is from the **host tap's** point of view, which is the opposite
//! of the **machine's** point of view:
//! - host `tx_bytes` (host writes into tap) = bytes received by the machine;
//! - host `rx_bytes` (host reads from tap) = bytes transmitted by the machine.
//!
//! A known 100,000-byte M1 -> M2 TCP send gave host tap deltas:
//! M1 tap rx +101,040, tx +1,040; M2 tap rx +1,040, tx +101,040.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TapCounters {
    pub name: String,
    pub ifindex: u32,
    /// Host-tap rx: frames sent by the guest and read by the host.
    pub host_rx_bytes: u64,
    /// Host-tap tx: frames written by the host and received by the guest.
    pub host_tx_bytes: u64,
}

impl TapCounters {
    /// Machine receive bytes (host -> guest) = host tap tx.
    pub fn machine_rx_bytes(&self) -> u64 {
        self.host_tx_bytes
    }

    /// Machine transmit bytes (guest -> host) = host tap rx.
    pub fn machine_tx_bytes(&self) -> u64 {
        self.host_rx_bytes
    }
}

#[derive(Debug, Clone)]
pub struct NetSource {
    sys_class_net: PathBuf,
    tap_prefix: String,
}

impl NetSource {
    pub fn new(sys_class_net: impl Into<PathBuf>, tap_prefix: impl Into<String>) -> Self {
        Self {
            sys_class_net: sys_class_net.into(),
            tap_prefix: tap_prefix.into(),
        }
    }

    pub fn sys_class_net(&self) -> &Path {
        &self.sys_class_net
    }

    pub fn tap_prefix(&self) -> &str {
        &self.tap_prefix
    }

    /// Enumerate host links whose names start with the worker tap prefix.
    pub fn list_taps(&self) -> Result<Vec<String>> {
        let entries = fs::read_dir(&self.sys_class_net)
            .with_context(|| format!("reading {}", self.sys_class_net.display()))?;
        let mut names = Vec::new();
        for entry in entries {
            let entry =
                entry.with_context(|| format!("scanning {}", self.sys_class_net.display()))?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if name.starts_with(&self.tap_prefix) {
                names.push(name.to_owned());
            }
        }
        names.sort();
        Ok(names)
    }

    pub fn read_all_taps(&self) -> Result<Vec<TapCounters>> {
        let mut taps = Vec::new();
        for name in self.list_taps()? {
            taps.push(self.read_tap(&name)?);
        }
        Ok(taps)
    }

    pub fn read_tap(&self, name: &str) -> Result<TapCounters> {
        let dir = self.sys_class_net.join(name);
        let ifindex_text = read_trim(&dir.join("ifindex"))?;
        let ifindex = ifindex_text
            .parse::<u32>()
            .with_context(|| format!("parsing {}/ifindex", dir.display()))?;
        let host_rx_bytes = read_u64(&dir.join("statistics/rx_bytes"))?;
        let host_tx_bytes = read_u64(&dir.join("statistics/tx_bytes"))?;
        Ok(TapCounters {
            name: name.to_owned(),
            ifindex,
            host_rx_bytes,
            host_tx_bytes,
        })
    }
}

fn read_trim(path: &Path) -> Result<String> {
    Ok(fs::read_to_string(path)
        .with_context(|| format!("reading {}", path.display()))?
        .trim()
        .to_owned())
}

fn read_u64(path: &Path) -> Result<u64> {
    let text = read_trim(path)?;
    text.parse::<u64>()
        .with_context(|| format!("parsing {} as u64", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direction_conversion_flips_host_counters() {
        let tap = TapCounters {
            name: "virtax-xabc".into(),
            ifindex: 8,
            host_rx_bytes: 101_040,
            host_tx_bytes: 1_040,
        };
        assert_eq!(tap.machine_tx_bytes(), 101_040);
        assert_eq!(tap.machine_rx_bytes(), 1_040);
    }

    #[test]
    fn read_tap_from_fixture() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sys/class/net");
        let source = NetSource::new(&root, "virtax-x");
        let names = source.list_taps().unwrap();
        assert!(names.iter().all(|name| name.starts_with("virtax-x")));
        assert!(names.contains(&"virtax-xb7fbf67".to_owned()));
        let tap = source.read_tap("virtax-xb7fbf67").unwrap();
        assert_eq!(tap.name, "virtax-xb7fbf67");
        assert!(tap.ifindex > 0);
        assert_eq!(tap.machine_rx_bytes(), tap.host_tx_bytes);
        assert_eq!(tap.machine_tx_bytes(), tap.host_rx_bytes);
    }
}
