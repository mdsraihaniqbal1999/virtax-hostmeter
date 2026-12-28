//! Counter-delta rules (README §4, "Counter deltas").
//!
//! These functions are pure: no clock, no I/O, no floating point.

/// Baseline previously stored by the collector for one source, if any.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoredBaseline<'a> {
    pub gen: &'a str,
    pub value: u64,
}

/// The decision for one source reading. The caller always stores the incoming
/// value as the new baseline after applying the rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeltaRule {
    /// Same generation, value did not go backwards.
    Normal { delta: u64 },
    /// Same generation, value went backwards; count from the new zero.
    RestartedFromZero {
        delta: u64,
        previous: u64,
        incoming: u64,
    },
    /// A new process/tap generation replaced the stored one; the first
    /// reading is usage since the new source was created.
    NewGeneration {
        delta: u64,
        old_gen: String,
        new_gen: String,
    },
    /// First time the collector sees this source and the agent has not lost
    /// state: baseline starts at zero, so the full current value is usage.
    FirstSource { delta: u64 },
    /// Existing-source rule for lost agent state: rebaseline to the incoming
    /// value, count zero now and record a loss note.
    FirstSourceExisting { delta: u64, baseline: u64 },
}

impl DeltaRule {
    pub const fn delta(&self) -> u64 {
        match self {
            Self::Normal { delta }
            | Self::RestartedFromZero { delta, .. }
            | Self::NewGeneration { delta, .. }
            | Self::FirstSource { delta }
            | Self::FirstSourceExisting { delta, .. } => *delta,
        }
    }

    pub const fn is_lost_existing(&self) -> bool {
        matches!(self, Self::FirstSourceExisting { .. })
    }
}

/// Apply the README §4 source rule.
///
/// * `stored == Some(...)`: the collector already has a baseline for this
///   `(machine, kind, key)` source.
/// * `lost_agent_state`: the agent told us its own baseline state was lost.
///   When set, every reading is rebaselined with zero delta (the caller emits
///   a bounded loss note), because usage during the blind window cannot be
///   attributed safely.
pub fn classify(
    stored: Option<StoredBaseline<'_>>,
    incoming_gen: &str,
    incoming_val: u64,
    lost_agent_state: bool,
) -> DeltaRule {
    if lost_agent_state {
        return DeltaRule::FirstSourceExisting {
            delta: 0,
            baseline: incoming_val,
        };
    }

    match stored {
        None => DeltaRule::FirstSource {
            delta: incoming_val,
        },
        Some(base) if base.gen != incoming_gen => DeltaRule::NewGeneration {
            delta: incoming_val,
            old_gen: base.gen.to_owned(),
            new_gen: incoming_gen.to_owned(),
        },
        Some(base) if incoming_val < base.value => DeltaRule::RestartedFromZero {
            delta: incoming_val,
            previous: base.value,
            incoming: incoming_val,
        },
        Some(base) => DeltaRule::Normal {
            // Guarded by the branch above, so saturation can never trigger.
            delta: incoming_val.saturating_sub(base.value),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stored<'a>(gen: &'a str, value: u64) -> Option<StoredBaseline<'a>> {
        Some(StoredBaseline { gen, value })
    }

    #[test]
    fn normal_delta() {
        assert_eq!(
            classify(stored("pid=1,start=2", 100), "pid=1,start=2", 175, false),
            DeltaRule::Normal { delta: 75 }
        );
    }

    #[test]
    fn equal_value_is_zero_delta() {
        assert_eq!(
            classify(stored("g", 7), "g", 7, false),
            DeltaRule::Normal { delta: 0 }
        );
    }

    #[test]
    fn zero_to_zero_is_zero_delta() {
        assert_eq!(
            classify(stored("g", 0), "g", 0, false),
            DeltaRule::Normal { delta: 0 }
        );
    }

    #[test]
    fn lower_value_same_gen_restarts_from_zero() {
        assert_eq!(
            classify(stored("g", 100), "g", 30, false),
            DeltaRule::RestartedFromZero {
                delta: 30,
                previous: 100,
                incoming: 30
            }
        );
    }

    #[test]
    fn new_generation_starts_from_full_value() {
        assert_eq!(
            classify(stored("pid=1,start=2", 100), "pid=3,start=4", 30, false),
            DeltaRule::NewGeneration {
                delta: 30,
                old_gen: "pid=1,start=2".to_owned(),
                new_gen: "pid=3,start=4".to_owned(),
            }
        );
    }

    #[test]
    fn first_source_is_baseline_zero() {
        assert_eq!(
            classify(None, "g", 42, false),
            DeltaRule::FirstSource { delta: 42 }
        );
    }

    #[test]
    fn lost_state_rebaselines_to_incoming_and_counts_zero() {
        assert_eq!(
            classify(stored("g", 100), "g", 120, true),
            DeltaRule::FirstSourceExisting {
                delta: 0,
                baseline: 120
            }
        );
        assert_eq!(
            classify(None, "g", 120, true),
            DeltaRule::FirstSourceExisting {
                delta: 0,
                baseline: 120
            }
        );
    }

    #[test]
    fn u64_max_values_do_not_overflow() {
        assert_eq!(
            classify(stored("g", 0), "g", u64::MAX, false),
            DeltaRule::Normal { delta: u64::MAX }
        );
        assert_eq!(
            classify(stored("g", u64::MAX), "g", u64::MAX, false),
            DeltaRule::Normal { delta: 0 }
        );
        assert_eq!(
            classify(stored("g", u64::MAX), "g", u64::MAX - 1, false),
            DeltaRule::RestartedFromZero {
                delta: u64::MAX - 1,
                previous: u64::MAX,
                incoming: u64::MAX - 1
            }
        );
        assert_eq!(
            classify(None, "g", u64::MAX, false),
            DeltaRule::FirstSource { delta: u64::MAX }
        );
    }

    #[test]
    fn reset_safety_after_max_value() {
        let rule = classify(stored("g", u64::MAX), "g", 1, false);
        assert_eq!(rule.delta(), 1);
        assert!(rule.delta() <= 1);
    }
}
