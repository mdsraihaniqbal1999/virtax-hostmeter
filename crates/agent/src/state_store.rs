//! Atomic write-ahead agent state (`state.json`).
//!
//! The state file records:
//! - `epoch`: bumped on every agent start;
//! - `seqs`: next per-machine sequence number;
//! - `last_readings`: the raw source readings last saved for each machine;
//! - `clean_shutdown`: false while running, true only after a graceful stop;
//! - pending lost-state markers so a crash before the first post-restart
//!   sample still makes that first sample rebaseline with a loss note.
//!
//! The file is written to a temporary file in the same directory, fsynced,
//! renamed over the target, and the directory is fsynced. That ordering lets
//! the runner persist state **before** enqueueing/sending a sample.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use meter_core::{Sample, SourceReading};
use serde::{Deserialize, Serialize};

pub const STATE_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentStateFile {
    pub version: u32,
    pub epoch: u64,
    /// Next per-machine sequence number (per `(agent, machine, epoch)`).
    pub seqs: BTreeMap<String, u64>,
    /// Last saved raw readings per machine, used to know known machines and
    /// to make restart/loss behaviour explicit in the state file.
    pub last_readings: BTreeMap<String, Vec<SourceReading>>,
    /// False while the agent is running; true only after graceful shutdown.
    pub clean_shutdown: bool,
    /// Machines whose next sample must carry `state_lost=true`.
    #[serde(default)]
    pub pending_lost: BTreeSet<String>,
    /// If true, every machine present in the first post-recovery tick must be
    /// marked `state_lost=true` (state file was missing or corrupt).
    #[serde(default)]
    pub pending_lost_all: bool,
}

impl AgentStateFile {
    fn fresh(epoch: u64) -> Self {
        Self {
            version: STATE_VERSION,
            epoch,
            seqs: BTreeMap::new(),
            last_readings: BTreeMap::new(),
            clean_shutdown: false,
            pending_lost: BTreeSet::new(),
            pending_lost_all: true,
        }
    }

    fn known_machines(&self) -> BTreeSet<String> {
        self.seqs
            .keys()
            .chain(self.last_readings.keys())
            .cloned()
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadStatus {
    /// No previous state file existed.
    Fresh,
    /// The previous state file could not be read/parsed/validated.
    RecoveredCorrupt,
    /// Valid state from a graceful shutdown.
    ResumedClean,
    /// Valid state from an unclean stop; known machines are marked lost.
    ResumedAfterCrash,
}

impl LoadStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fresh => "fresh",
            Self::RecoveredCorrupt => "recovered_corrupt",
            Self::ResumedClean => "resumed_clean",
            Self::ResumedAfterCrash => "resumed_after_crash",
        }
    }
}

#[derive(Debug)]
pub struct StateStore {
    path: PathBuf,
    state: AgentStateFile,
    status: LoadStatus,
}

impl StateStore {
    /// Open or recover the state file and begin a new epoch.
    ///
    /// This writes the new epoch with `clean_shutdown=false` immediately so a
    /// crash before the first sample is still detected on the next start.
    pub fn open(path: impl Into<PathBuf>, now_ms: i64) -> Result<Self> {
        let path = path.into();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("creating state directory {}", parent.display()))?;
        }

        let (mut state, status) = match fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<AgentStateFile>(&text) {
                Ok(previous) if previous.version == STATE_VERSION => {
                    let clean = previous.clean_shutdown;
                    let known = previous.known_machines();
                    let previous_epoch = previous.epoch;
                    let next_epoch = previous_epoch
                        .checked_add(1)
                        .filter(|next| *next != previous_epoch)
                        .unwrap_or_else(|| fresh_epoch(now_ms));
                    let mut next = previous;
                    next.epoch = next_epoch;
                    next.clean_shutdown = false;
                    if !clean {
                        next.pending_lost.extend(known);
                    }
                    let status = if clean {
                        LoadStatus::ResumedClean
                    } else {
                        LoadStatus::ResumedAfterCrash
                    };
                    (next, status)
                }
                Ok(_) | Err(_) => {
                    // Preserve a copy for diagnosis, outside the live path.
                    let backup = path.with_extension(format!("json.corrupt-{now_ms}"));
                    let _ = fs::copy(&path, &backup);
                    (
                        AgentStateFile::fresh(fresh_epoch(now_ms)),
                        LoadStatus::RecoveredCorrupt,
                    )
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (
                AgentStateFile::fresh(fresh_epoch(now_ms)),
                LoadStatus::Fresh,
            ),
            Err(error) => {
                return Err(error).with_context(|| format!("reading {}", path.display()));
            }
        };
        state.version = STATE_VERSION;
        save_atomic(&path, &state)?;
        Ok(Self {
            path,
            state,
            status,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn status(&self) -> LoadStatus {
        self.status
    }

    pub fn epoch(&self) -> u64 {
        self.state.epoch
    }

    pub fn next_seq_for(&self, machine_id: &str) -> u64 {
        self.state.seqs.get(machine_id).copied().unwrap_or(0)
    }

    /// Whether the next sample for this machine must set `state_lost=true`.
    pub fn should_mark_lost(&self, machine_id: &str) -> bool {
        self.state.pending_lost_all || self.state.pending_lost.contains(machine_id)
    }

    pub fn last_readings(&self, machine_id: &str) -> Option<&[SourceReading]> {
        self.state.last_readings.get(machine_id).map(Vec::as_slice)
    }

    pub fn clean_shutdown(&self) -> bool {
        self.state.clean_shutdown
    }

    pub fn snapshot(&self) -> &AgentStateFile {
        &self.state
    }

    /// Persist the next sequence, last readings and clear any pending lost
    /// markers consumed by this batch. Must be called before the samples are
    /// appended to the spool or sent.
    pub fn record_samples(&mut self, samples: &[Sample]) -> Result<()> {
        if samples.is_empty() {
            return Ok(());
        }
        let mut next = self.state.clone();
        next.clean_shutdown = false;
        if next.pending_lost_all {
            next.pending_lost_all = false;
        }
        for sample in samples {
            if sample.epoch.get() != next.epoch {
                bail!(
                    "sample epoch {} does not match state epoch {}",
                    sample.epoch.get(),
                    next.epoch
                );
            }
            next.seqs.insert(
                sample.machine_id.as_str().to_owned(),
                sample.seq.get().saturating_add(1),
            );
            next.last_readings.insert(
                sample.machine_id.as_str().to_owned(),
                sample.readings.clone(),
            );
            next.pending_lost.remove(sample.machine_id.as_str());
        }
        save_atomic(&self.path, &next)?;
        self.state = next;
        Ok(())
    }

    /// Mark a graceful shutdown and persist it. Next start resumes without a
    /// lost-state marker while still bumping the epoch.
    pub fn mark_clean_shutdown(&mut self) -> Result<()> {
        let mut next = self.state.clone();
        next.clean_shutdown = true;
        save_atomic(&self.path, &next)?;
        self.state = next;
        Ok(())
    }
}

fn fresh_epoch(now_ms: i64) -> u64 {
    u64::try_from(now_ms).unwrap_or(0).max(1)
}

/// Atomic write: temp file in same directory -> write -> fsync -> rename ->
/// fsync directory.
pub fn save_atomic(path: &Path, state: &AgentStateFile) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("state path has no parent: {}", path.display()))?;
    fs::create_dir_all(parent)
        .with_context(|| format!("creating state directory {}", parent.display()))?;
    let tmp = path.with_extension("json.tmp");
    let json = serde_json::to_vec_pretty(state).context("serializing agent state")?;
    {
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(&tmp)
            .with_context(|| format!("opening {}", tmp.display()))?;
        file.write_all(&json)
            .with_context(|| format!("writing {}", tmp.display()))?;
        file.write_all(b"\n")
            .with_context(|| format!("writing {}", tmp.display()))?;
        file.sync_all()
            .with_context(|| format!("fsyncing {}", tmp.display()))?;
    }
    fs::rename(&tmp, path)
        .with_context(|| format!("renaming {} -> {}", tmp.display(), path.display()))?;
    #[cfg(unix)]
    {
        if let Ok(dir) = File::open(parent) {
            let _ = dir.sync_all();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_state_marks_all_lost_and_bumps_epoch_on_restart() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("state.json");
        let mut store = StateStore::open(&path, 10_000).unwrap();
        assert_eq!(store.status(), LoadStatus::Fresh);
        assert_eq!(store.epoch(), 10_000);
        assert!(store.should_mark_lost("m1"));
        let sample = Sample {
            machine_id: meter_core::MachineId::from("m1"),
            agent_id: meter_core::AgentId::from("worker-0"),
            epoch: meter_core::Epoch(store.epoch()),
            seq: meter_core::Seq(0),
            ts_ms: 10_000,
            mono_ns: 10_000_000_000,
            state: meter_core::RunState::Running,
            state_lost: true,
            readings: Vec::new(),
        };
        store.record_samples(&[sample]).unwrap();
        assert!(!store.should_mark_lost("m1"));
        store.mark_clean_shutdown().unwrap();

        let store2 = StateStore::open(&path, 20_000).unwrap();
        assert_eq!(store2.status(), LoadStatus::ResumedClean);
        assert_eq!(store2.epoch(), 10_001);
        assert!(!store2.should_mark_lost("m1"));
    }

    #[test]
    fn corrupt_state_is_backed_up_and_recovers() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("state.json");
        fs::write(&path, "{not json").unwrap();
        let store = StateStore::open(&path, 99_000).unwrap();
        assert_eq!(store.status(), LoadStatus::RecoveredCorrupt);
        assert_eq!(store.epoch(), 99_000);
        assert!(store.should_mark_lost("m1"));
        let backups: Vec<_> = fs::read_dir(tmp.path())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains("corrupt"))
            .collect();
        assert_eq!(backups.len(), 1);
    }

    #[test]
    fn atomic_save_leaves_no_temp_file() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("state.json");
        let store = StateStore::open(&path, 1).unwrap();
        assert!(path.exists());
        assert!(!tmp.path().join("state.json.tmp").exists());
        let parsed: AgentStateFile =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(parsed, *store.snapshot());
    }
}
