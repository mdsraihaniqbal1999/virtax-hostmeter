//! Machine metadata and the tap-to-machine mapping.
//!
//! Day-one probe findings (see `docs/day1-findings.md`):
//! - `virtax.machine.id=<id>` and `tap=<tap>` appear together on the worker's
//!   "the tap carries its net ..." journal line. The "the tap is gone" line
//!   retires it. This is the deterministic tap -> machine relation.
//! - A VMM process is tied to its tap(s) through `/proc/<pid>/fdinfo/*`'s
//!   `iff:` field, and to its machine through that tap. VMMs without a tun fd
//!   are pre-started spares (not running machines).
//! - `vx machine list --json` supplies the machine phases.

use std::collections::BTreeMap;

use anyhow::Result;
use meter_core::RunState;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachineInfo {
    pub id: String,
    pub name: Option<String>,
    /// Raw phase string reported by virtax (for example `running`).
    pub phase: String,
    pub state: RunState,
    pub worker: Option<String>,
}

impl MachineInfo {
    pub fn from_phase(
        id: impl Into<String>,
        name: Option<String>,
        worker: Option<String>,
        phase: impl Into<String>,
    ) -> Self {
        let id = id.into();
        let phase = phase.into();
        let state = map_phase(&phase);
        Self {
            id,
            name,
            phase,
            state,
            worker,
        }
    }
}

/// Map virtax machine phases onto the meter's three states.
///
/// Observed live phases: `running`, `paused`, `hibernated`, `stopped`.
/// A paused machine keeps its VMM, tap and resident memory on the worker (only
/// guest execution is frozen), so it is grouped with running host usage.
/// Hibernation puts memory away and removes VMM/tap, so it is the separate
/// hibernated state. Transitional/stopped/unknown phases are not guessed:
/// they map to `Unknown` and become unobserved state intervals.
pub fn map_phase(phase: &str) -> RunState {
    match phase.trim().to_ascii_lowercase().as_str() {
        "running" | "paused" | "moving" => RunState::Running,
        "hibernated" => RunState::Hibernated,
        _ => RunState::Unknown,
    }
}

pub trait MetadataSource {
    fn machines(&self) -> Result<Vec<MachineInfo>>;

    fn machine_state(&self, machine_id: &str) -> Result<Option<RunState>> {
        Ok(self
            .machines()?
            .into_iter()
            .find(|machine| machine.id == machine_id)
            .map(|machine| machine.state))
    }

    /// Active host tap device name (e.g. `virtax-xb7fbf67`) -> machine ID.
    fn tap_mappings(&self) -> Result<BTreeMap<String, String>>;
}

/// In-memory metadata source for fixture tests.
#[derive(Debug, Clone, Default)]
pub struct FixtureAdapter {
    pub machines: Vec<MachineInfo>,
    pub tap_mappings: BTreeMap<String, String>,
}

impl FixtureAdapter {
    pub fn new(machines: Vec<MachineInfo>, tap_mappings: BTreeMap<String, String>) -> Self {
        Self {
            machines,
            tap_mappings,
        }
    }
}

impl MetadataSource for FixtureAdapter {
    fn machines(&self) -> Result<Vec<MachineInfo>> {
        Ok(self.machines.clone())
    }

    fn tap_mappings(&self) -> Result<BTreeMap<String, String>> {
        Ok(self.tap_mappings.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase_mapping_is_conservative() {
        assert_eq!(map_phase("running"), RunState::Running);
        assert_eq!(map_phase("paused"), RunState::Running);
        assert_eq!(map_phase("hibernated"), RunState::Hibernated);
        assert_eq!(map_phase("stopped"), RunState::Unknown);
        assert_eq!(map_phase("waking"), RunState::Unknown);
        assert_eq!(map_phase(""), RunState::Unknown);
    }

    #[test]
    fn fixture_machine_state_lookup() {
        let fixture = FixtureAdapter::new(
            vec![
                MachineInfo::from_phase(
                    "m1",
                    Some("one".into()),
                    Some("worker-0".into()),
                    "running",
                ),
                MachineInfo::from_phase("m2", None, None, "hibernated"),
            ],
            BTreeMap::new(),
        );
        assert_eq!(
            fixture.machine_state("m1").unwrap(),
            Some(RunState::Running)
        );
        assert_eq!(
            fixture.machine_state("m2").unwrap(),
            Some(RunState::Hibernated)
        );
        assert_eq!(fixture.machine_state("missing").unwrap(), None);
    }
}
