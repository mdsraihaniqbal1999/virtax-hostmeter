//! Idempotent-ingest decision (README §4, "Dedupe / exactly-once").

use serde::{Deserialize, Serialize};

use crate::types::{AgentId, Epoch, MachineId, Seq};

/// The full delivery identity. A key must be applied at most once.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct DedupeKey {
    pub machine_id: MachineId,
    pub agent_id: AgentId,
    pub epoch: Epoch,
    pub seq: Seq,
}

impl DedupeKey {
    pub fn new(machine_id: MachineId, agent_id: AgentId, epoch: Epoch, seq: Seq) -> Self {
        Self {
            machine_id,
            agent_id,
            epoch,
            seq,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DedupeDecision {
    /// New key, newer than every applied seq in this sequence domain.
    Accept,
    /// Exact delivery key already applied: acknowledge, change nothing.
    Duplicate,
    /// New key, but not newer than the newest applied seq for this
    /// `(machine_id, agent_id, epoch)` sequence: reject and log.
    StaleSeq,
}

/// Decide what to do with an incoming delivery.
///
/// * `key_exists` — exact `(machine_id, agent_id, epoch, seq)` already applied.
/// * `newest_applied_seq` — highest applied seq in the same
///   `(machine_id, agent_id, epoch)` domain, or `None` if this is the first.
/// * `incoming_seq` — sequence number of the delivery being considered.
///
/// Exact duplicates take precedence: a retry is acknowledged even though its
/// seq is not newer. `epoch` scopes the sequence domain so a fresh epoch after
/// lost state can start its seq again without being rejected as stale.
pub fn decide(
    key_exists: bool,
    newest_applied_seq: Option<Seq>,
    incoming_seq: Seq,
) -> DedupeDecision {
    if key_exists {
        return DedupeDecision::Duplicate;
    }
    match newest_applied_seq {
        Some(newest) if incoming_seq <= newest => DedupeDecision::StaleSeq,
        _ => DedupeDecision::Accept,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_key_is_duplicate_even_if_seq_is_newer_than_watermark() {
        assert_eq!(
            decide(true, Some(Seq(10)), Seq(11)),
            DedupeDecision::Duplicate
        );
        assert_eq!(decide(true, None, Seq(0)), DedupeDecision::Duplicate);
    }

    #[test]
    fn older_seq_is_stale() {
        assert_eq!(
            decide(false, Some(Seq(10)), Seq(9)),
            DedupeDecision::StaleSeq
        );
    }

    #[test]
    fn equal_seq_without_exact_key_is_stale() {
        assert_eq!(
            decide(false, Some(Seq(10)), Seq(10)),
            DedupeDecision::StaleSeq
        );
    }

    #[test]
    fn newer_seq_is_accepted() {
        assert_eq!(
            decide(false, Some(Seq(10)), Seq(11)),
            DedupeDecision::Accept
        );
        assert_eq!(
            decide(false, Some(Seq(u64::MAX - 1)), Seq(u64::MAX)),
            DedupeDecision::Accept
        );
    }

    #[test]
    fn first_sample_is_accepted() {
        assert_eq!(decide(false, None, Seq(0)), DedupeDecision::Accept);
        assert_eq!(decide(false, None, Seq(7)), DedupeDecision::Accept);
    }
}
