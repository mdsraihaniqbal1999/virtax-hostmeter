//! Bounded loss notes (README §4, "Loss ledger").

use crate::types::{LossNote, LossReason, MachineId};

/// Events whose missing usage has a known upper bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LossEvent {
    /// Crash before the agent persisted the sample: up to one sample interval.
    AgentCrashBeforeSave,
    /// Hibernate/crash between samples: up to one sample interval.
    HibernateGap,
    /// Agent state file lost: one interval plus the recorded unobserved window.
    AgentStateLost,
    /// Collector down while the spool retains samples: nothing is lost.
    CollectorDownWithSpool,
    /// State transition timing: up to one poll/sample interval (the state
    /// observation cadence).
    StateTransitionLatency,
}

/// Upper bound in milliseconds for a loss event, given the sample interval.
///
/// For [`LossEvent::AgentStateLost`] the caller may use
/// [`agent_state_lost_max_ms`] to include the recorded unobserved window.
/// Spool overflow has no fixed bound: record the dropped span itself.
pub const fn max_lost_ms(event: LossEvent, interval_ms: u64) -> u64 {
    match event {
        LossEvent::AgentCrashBeforeSave | LossEvent::HibernateGap | LossEvent::AgentStateLost => {
            interval_ms
        }
        LossEvent::CollectorDownWithSpool => 0,
        LossEvent::StateTransitionLatency => interval_ms,
    }
}

/// State-file loss bound: at most one sample interval plus the already
/// measured unobserved window. Saturates instead of wrapping.
pub const fn agent_state_lost_max_ms(interval_ms: u64, unobserved_ms: u64) -> u64 {
    interval_ms.saturating_add(unobserved_ms)
}

impl LossNote {
    pub fn new(
        machine_id: impl Into<MachineId>,
        reason: LossReason,
        at_ms: i64,
        max_lost_ms: u64,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            machine_id: machine_id.into(),
            reason,
            at_ms,
            max_lost_ms,
            detail: detail.into(),
        }
    }

    pub fn lost_agent_state(
        machine_id: impl Into<MachineId>,
        at_ms: i64,
        sample_interval_ms: u64,
        unobserved_window_ms: u64,
        detail: impl Into<String>,
    ) -> Self {
        Self::new(
            machine_id,
            LossReason::LostAgentState,
            at_ms,
            agent_state_lost_max_ms(sample_interval_ms, unobserved_window_ms),
            detail,
        )
    }

    pub fn memory_gap(
        machine_id: impl Into<MachineId>,
        at_ms: i64,
        unobserved_ns: u64,
        detail: impl Into<String>,
    ) -> Self {
        Self::new(
            machine_id,
            LossReason::MemoryGap,
            at_ms,
            ceil_div_ms(unobserved_ns),
            detail,
        )
    }
}

/// Convert nanoseconds to milliseconds, rounding up so a loss bound is never
/// understated.
pub const fn ceil_div_ms(ns: u64) -> u64 {
    let whole = ns / 1_000_000;
    if ns % 1_000_000 == 0 {
        whole
    } else {
        whole + 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_match_the_loss_table() {
        assert_eq!(max_lost_ms(LossEvent::AgentCrashBeforeSave, 5_000), 5_000);
        assert_eq!(max_lost_ms(LossEvent::HibernateGap, 5_000), 5_000);
        assert_eq!(max_lost_ms(LossEvent::AgentStateLost, 5_000), 5_000);
        assert_eq!(max_lost_ms(LossEvent::CollectorDownWithSpool, 5_000), 0);
        assert_eq!(max_lost_ms(LossEvent::StateTransitionLatency, 5_000), 5_000);
    }

    #[test]
    fn state_loss_adds_unobserved_window() {
        assert_eq!(agent_state_lost_max_ms(5_000, 7_000), 12_000);
        assert_eq!(agent_state_lost_max_ms(5_000, 0), 5_000);
        assert_eq!(agent_state_lost_max_ms(u64::MAX, 1), u64::MAX);
    }

    #[test]
    fn lost_state_note_carries_the_bound() {
        let note = LossNote::lost_agent_state("m1", 100, 5_000, 7_000, "state file missing");
        assert_eq!(note.machine_id.as_str(), "m1");
        assert_eq!(note.reason, LossReason::LostAgentState);
        assert_eq!(note.max_lost_ms, 12_000);
        assert_eq!(note.at_ms, 100);
        assert_eq!(note.detail, "state file missing");
    }

    #[test]
    fn memory_gap_rounds_up_to_whole_milliseconds() {
        assert_eq!(ceil_div_ms(0), 0);
        assert_eq!(ceil_div_ms(1), 1);
        assert_eq!(ceil_div_ms(1_000_000), 1);
        assert_eq!(ceil_div_ms(1_000_001), 2);
        let note = LossNote::memory_gap("m1", 100, 5_000_000_000, "gap");
        assert_eq!(note.reason, LossReason::MemoryGap);
        assert_eq!(note.max_lost_ms, 5_000);
    }
}
