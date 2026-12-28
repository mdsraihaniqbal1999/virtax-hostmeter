//! Bounded, persistent NDJSON spool of unacknowledged samples.
//!
//! Every sample is appended as one JSON line before the sender is notified.
//! Acknowledgement removes the sample and atomically rewrites the spool;
//! dropping old samples due to the age/size bound records a [`DroppedSpan`] in
//! `spool.drops.ndjson` (and in memory) so lost delivery can be reported.

use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use meter_core::Sample;
use serde::{Deserialize, Serialize};

/// A span of samples dropped from the front of the spool because it exceeded
/// the configured age or byte bound.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DroppedSpan {
    pub machine_id: String,
    pub agent_id: String,
    pub epoch: u64,
    pub first_seq: u64,
    pub last_seq: u64,
    pub first_ts_ms: i64,
    pub last_ts_ms: i64,
    pub dropped_samples: u64,
    /// Upper bound on the wall/monotonic usage gap caused by dropping this
    /// span (span width + one sample interval).
    pub max_lost_ms: u64,
}

impl DroppedSpan {
    fn from_sample(sample: &Sample, interval_ms: u64) -> Self {
        Self {
            machine_id: sample.machine_id.as_str().to_owned(),
            agent_id: sample.agent_id.as_str().to_owned(),
            epoch: sample.epoch.get(),
            first_seq: sample.seq.get(),
            last_seq: sample.seq.get(),
            first_ts_ms: sample.ts_ms,
            last_ts_ms: sample.ts_ms,
            dropped_samples: 1,
            max_lost_ms: interval_ms,
        }
    }

    fn merge(&mut self, sample: &Sample, interval_ms: u64) {
        self.last_seq = sample.seq.get();
        self.last_ts_ms = sample.ts_ms;
        self.dropped_samples = self.dropped_samples.saturating_add(1);
        let span = (self.last_ts_ms as i128 - self.first_ts_ms as i128).max(0) as u128;
        let bound = span
            .saturating_add(u128::from(interval_ms))
            .min(u128::from(u64::MAX));
        self.max_lost_ms = u64::try_from(bound).unwrap_or(u64::MAX);
    }

    fn same_span(&self, sample: &Sample) -> bool {
        self.machine_id == sample.machine_id.as_str()
            && self.agent_id == sample.agent_id.as_str()
            && self.epoch == sample.epoch.get()
            && self.last_seq.checked_add(1) == Some(sample.seq.get())
    }
}

#[derive(Debug)]
pub struct Spool {
    path: PathBuf,
    drops_path: PathBuf,
    max_age_ms: u64,
    max_bytes: u64,
    interval_ms: u64,
    entries: VecDeque<Sample>,
    bytes: usize,
    dropped: Vec<DroppedSpan>,
}

impl Spool {
    /// Open (and replay-load) the spool. Missing file means empty. A torn or
    /// malformed line is skipped rather than preventing startup.
    pub fn open(
        path: impl Into<PathBuf>,
        max_age_ms: u64,
        max_bytes: u64,
        interval_ms: u64,
    ) -> Result<Self> {
        let path = path.into();
        let drops_path = path.with_file_name("spool.drops.ndjson");
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("creating spool directory {}", parent.display()))?;
        }
        let mut entries = VecDeque::new();
        let mut bytes = 0usize;
        match fs::read_to_string(&path) {
            Ok(text) => {
                for line in text.lines() {
                    if line.trim().is_empty() {
                        continue;
                    }
                    match serde_json::from_str::<Sample>(line) {
                        Ok(sample) => {
                            bytes = bytes.saturating_add(line.len() + 1);
                            entries.push_back(sample);
                        }
                        Err(error) => {
                            eprintln!(
                                "spool: skipping malformed line in {}: {error}",
                                path.display()
                            );
                        }
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(error).with_context(|| format!("reading {}", path.display()));
            }
        }
        let dropped = load_drops(&drops_path);
        Ok(Self {
            path,
            drops_path,
            max_age_ms,
            max_bytes,
            interval_ms: interval_ms.max(1),
            entries,
            bytes,
            dropped,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn drops_path(&self) -> &Path {
        &self.drops_path
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn dropped_spans(&self) -> &[DroppedSpan] {
        &self.dropped
    }

    pub fn iter(&self) -> impl Iterator<Item = &Sample> {
        self.entries.iter()
    }

    pub fn peek(&self) -> Option<&Sample> {
        self.entries.front()
    }

    /// Append one sample, fsync the line first, then enforce the age/size
    /// bound from the oldest end and persist drops/compaction.
    pub fn append(&mut self, sample: &Sample, now_ms: i64) -> Result<()> {
        let line = serde_json::to_string(sample).context("serializing spooled sample")?;
        let line_len = line.len() + 1;
        {
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)
                .with_context(|| format!("opening {}", self.path.display()))?;
            file.write_all(line.as_bytes())
                .with_context(|| format!("writing {}", self.path.display()))?;
            file.write_all(b"\n")
                .with_context(|| format!("writing {}", self.path.display()))?;
            file.sync_data()
                .with_context(|| format!("syncing {}", self.path.display()))?;
        }
        self.entries.push_back(sample.clone());
        self.bytes = self.bytes.saturating_add(line_len);
        let newly_dropped = self.prune(now_ms)?;
        if !newly_dropped.is_empty() {
            self.record_drops(&newly_dropped)?;
            self.persist_atomic()?;
        }
        Ok(())
    }

    /// Enforce the age bound at startup or after a long pause. Any expired
    /// entries are removed from the front, recorded as dropped spans, and the
    /// compacted spool is persisted before the sender replays it.
    pub fn prune_at(&mut self, now_ms: i64) -> Result<()> {
        let spans = self.prune(now_ms)?;
        if !spans.is_empty() {
            self.record_drops(&spans)?;
            self.persist_atomic()?;
        }
        Ok(())
    }

    /// Remove the acknowledged sample and compact the spool atomically.
    pub fn ack(&mut self, sample: &Sample) -> Result<()> {
        let position = self
            .entries
            .iter()
            .position(|entry| same_key(entry, sample));
        if let Some(index) = position {
            self.entries.remove(index);
            self.recount_bytes();
            self.persist_atomic()?;
        }
        Ok(())
    }

    fn prune(&mut self, now_ms: i64) -> Result<Vec<DroppedSpan>> {
        let mut newly_dropped: Vec<DroppedSpan> = Vec::new();
        loop {
            let over_bytes = self.bytes as u64 > self.max_bytes;
            let over_age = self.entries.front().is_some_and(|sample| {
                let age = now_ms as i128 - sample.ts_ms as i128;
                age > self.max_age_ms as i128
            });
            if !over_bytes && !over_age {
                break;
            }
            let Some(sample) = self.entries.pop_front() else {
                break;
            };
            self.bytes = self.bytes.saturating_sub(spool_line_len(&sample));
            let drop = match newly_dropped.last_mut() {
                Some(span) if span.same_span(&sample) => {
                    span.merge(&sample, self.interval_ms);
                    None
                }
                _ => Some(DroppedSpan::from_sample(&sample, self.interval_ms)),
            };
            if let Some(span) = drop {
                newly_dropped.push(span);
            }
        }
        Ok(newly_dropped)
    }

    fn record_drops(&mut self, spans: &[DroppedSpan]) -> Result<()> {
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.drops_path)
            .with_context(|| format!("opening {}", self.drops_path.display()))?;
        for span in spans {
            let line = serde_json::to_string(span).context("serializing dropped span")?;
            file.write_all(line.as_bytes())?;
            file.write_all(b"\n")?;
        }
        file.sync_data()?;
        self.dropped.extend_from_slice(spans);
        Ok(())
    }

    fn recount_bytes(&mut self) {
        self.bytes = self.entries.iter().map(spool_line_len).sum();
    }

    fn persist_atomic(&mut self) -> Result<()> {
        let parent = self
            .path
            .parent()
            .ok_or_else(|| anyhow::anyhow!("spool path has no parent: {}", self.path.display()))?;
        let tmp = self.path.with_extension("ndjson.tmp");
        {
            let mut file = OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .open(&tmp)
                .with_context(|| format!("opening {}", tmp.display()))?;
            for sample in &self.entries {
                let line = serde_json::to_string(sample).context("serializing spooled sample")?;
                file.write_all(line.as_bytes())?;
                file.write_all(b"\n")?;
            }
            file.sync_all()?;
        }
        fs::rename(&tmp, &self.path)?;
        #[cfg(unix)]
        if let Ok(dir) = std::fs::File::open(parent) {
            let _ = dir.sync_all();
        }
        self.recount_bytes();
        Ok(())
    }
}

fn same_key(a: &Sample, b: &Sample) -> bool {
    a.machine_id == b.machine_id && a.agent_id == b.agent_id && a.epoch == b.epoch && a.seq == b.seq
}

fn spool_line_len(sample: &Sample) -> usize {
    serde_json::to_string(sample)
        .map(|line| line.len() + 1)
        .unwrap_or(0)
}

fn load_drops(path: &Path) -> Vec<DroppedSpan> {
    match fs::read_to_string(path) {
        Ok(text) => text
            .lines()
            .filter(|line| !line.trim().is_empty())
            .filter_map(|line| serde_json::from_str::<DroppedSpan>(line).ok())
            .collect(),
        Err(_) => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use meter_core::{AgentId, Epoch, MachineId, RunState, Seq, SourceReading};

    fn sample(seq: u64, ts_ms: i64) -> Sample {
        Sample {
            machine_id: MachineId::from("m1"),
            agent_id: AgentId::from("worker-0"),
            epoch: Epoch(1),
            seq: Seq(seq),
            ts_ms,
            mono_ns: (ts_ms as u64) * 1_000_000,
            state: RunState::Running,
            state_lost: false,
            readings: vec![SourceReading::cpu("pid=1", "pid=1,start=1", seq * 10)],
        }
    }

    #[test]
    fn append_load_ack_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("spool.ndjson");
        let mut spool = Spool::open(&path, 3_600_000, 1_000_000, 5_000).unwrap();
        spool.append(&sample(0, 1_000), 1_000).unwrap();
        spool.append(&sample(1, 6_000), 6_000).unwrap();
        assert_eq!(spool.len(), 2);

        let mut reopened = Spool::open(&path, 3_600_000, 1_000_000, 5_000).unwrap();
        assert_eq!(reopened.len(), 2);
        assert_eq!(reopened.peek().unwrap().seq, Seq(0));
        reopened.ack(&reopened.peek().unwrap().clone()).unwrap();
        assert_eq!(reopened.len(), 1);

        let after = Spool::open(&path, 3_600_000, 1_000_000, 5_000).unwrap();
        assert_eq!(after.len(), 1);
        assert_eq!(after.peek().unwrap().seq, Seq(1));
    }

    #[test]
    fn byte_bound_drops_oldest_and_records_span() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("spool.ndjson");
        let one_line = serde_json::to_string(&sample(0, 1_000)).unwrap().len() + 1;
        let mut spool = Spool::open(&path, 3_600_000, (one_line * 2) as u64, 5_000).unwrap();
        for i in 0..5 {
            spool
                .append(&sample(i, 1_000 + i as i64 * 5_000), 21_000)
                .unwrap();
        }
        assert!(spool.len() <= 2);
        assert!(!spool.dropped_spans().is_empty());
        let total_dropped: u64 = spool
            .dropped_spans()
            .iter()
            .map(|s| s.dropped_samples)
            .sum();
        assert_eq!(total_dropped as usize + spool.len(), 5);
        assert!(spool.dropped_spans().iter().any(|span| span.first_seq == 0));
        assert!(path.with_file_name("spool.drops.ndjson").exists());
        // Newest entries survive.
        assert_eq!(spool.iter().last().unwrap().seq, Seq(4));
    }

    #[test]
    fn age_bound_drops_oldest() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("spool.ndjson");
        let mut spool = Spool::open(&path, 10_000, 1_000_000, 5_000).unwrap();
        spool.append(&sample(0, 0), 0).unwrap();
        spool.append(&sample(1, 5_000), 5_000).unwrap();
        spool.append(&sample(2, 20_000), 20_000).unwrap();
        // Sample 0 (20s old) and 1 (15s old) exceed 10s max age and merge
        // into one contiguous dropped span.
        assert_eq!(spool.len(), 1);
        assert_eq!(spool.peek().unwrap().seq, Seq(2));
        assert_eq!(spool.dropped_spans().len(), 1);
        assert_eq!(spool.dropped_spans()[0].first_seq, 0);
        assert_eq!(spool.dropped_spans()[0].last_seq, 1);
        assert_eq!(spool.dropped_spans()[0].dropped_samples, 2);
    }

    #[test]
    fn drops_are_grouped_when_contiguous() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("spool.ndjson");
        let mut spool = Spool::open(&path, 10_000, 1_000_000, 5_000).unwrap();
        spool.append(&sample(0, 0), 0).unwrap();
        spool.append(&sample(1, 5_000), 5_000).unwrap();
        spool.append(&sample(2, 10_000), 10_000).unwrap();
        // At t=20s, seq 0 (20s old) and seq 1 (15s old) both exceed the 10s
        // bound in one prune, so they are merged into one dropped span.
        spool.append(&sample(3, 20_000), 20_000).unwrap();
        assert_eq!(spool.len(), 2);
        assert_eq!(spool.dropped_spans().len(), 1);
        assert_eq!(spool.dropped_spans()[0].first_seq, 0);
        assert_eq!(spool.dropped_spans()[0].last_seq, 1);
        assert_eq!(spool.dropped_spans()[0].dropped_samples, 2);
    }

    #[test]
    fn reopen_prunes_entries_that_expired_while_agent_was_down() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("spool.ndjson");
        let mut spool = Spool::open(&path, 10_000, 1_000_000, 5_000).unwrap();
        spool.append(&sample(0, 0), 0).unwrap();
        spool.append(&sample(1, 5_000), 5_000).unwrap();
        drop(spool);

        let mut reopened = Spool::open(&path, 10_000, 1_000_000, 5_000).unwrap();
        assert_eq!(reopened.len(), 2);
        reopened.prune_at(25_000).unwrap();
        assert!(reopened.is_empty());
        assert_eq!(reopened.dropped_spans().len(), 1);
        assert_eq!(reopened.dropped_spans()[0].first_seq, 0);
        assert_eq!(reopened.dropped_spans()[0].last_seq, 1);
        assert_eq!(reopened.dropped_spans()[0].dropped_samples, 2);
        let reloaded = Spool::open(&path, 10_000, 1_000_000, 5_000).unwrap();
        assert!(reloaded.is_empty());
        assert_eq!(reloaded.dropped_spans().len(), 1);
    }
}
