//! State-interval folding: running, hibernated and unobserved time.

use crate::types::{MachineId, RunState};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateEvent {
    pub machine_id: MachineId,
    pub state: RunState,
    pub ts_ms: i64,
}

impl StateEvent {
    pub fn new(machine_id: impl Into<MachineId>, state: RunState, ts_ms: i64) -> Self {
        Self {
            machine_id: machine_id.into(),
            state,
            ts_ms,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StateIntervals {
    pub start_ms: Option<i64>,
    pub end_ms: Option<i64>,
    pub running_ms: u64,
    pub hibernated_ms: u64,
    pub unobserved_ms: u64,
}

impl StateIntervals {
    /// Total covered time. Must equal `end_ms - start_ms` when both exist.
    pub fn covered_ms(&self) -> u64 {
        self.running_ms
            .checked_add(self.hibernated_ms)
            .and_then(|v| v.checked_add(self.unobserved_ms))
            .unwrap_or(u64::MAX)
    }
}

/// Fold state-transition events for one machine into disjoint durations.
///
/// Events are stable-sorted by timestamp. An event describes the state from
/// its timestamp until the next event; the first event opens coverage and the
/// last event closes it. Duplicate events are harmless, and out-of-order
/// events are sorted before folding. If multiple different states share one
/// timestamp, the last one in input order wins (transitions at the same
/// instant have zero duration anyway).
///
/// `RunState::Unknown` contributes to `unobserved_ms`. Time before the first
/// event is outside the covered range, not guessed.
pub fn fold_state(events: &[StateEvent]) -> StateIntervals {
    if events.is_empty() {
        return StateIntervals::default();
    }

    let mut sorted: Vec<&StateEvent> = events.iter().collect();
    // slice::sort_by_key is stable, so input order breaks equal-timestamp ties.
    sorted.sort_by_key(|event| event.ts_ms);

    // Collapse each timestamp group to the last state in input order.
    let mut timeline: Vec<(i64, RunState)> = Vec::new();
    for event in sorted {
        match timeline.last_mut() {
            Some((ts, state)) if *ts == event.ts_ms => *state = event.state,
            _ => timeline.push((event.ts_ms, event.state)),
        }
    }

    let first_ts = timeline[0].0;
    let mut intervals = StateIntervals {
        start_ms: Some(first_ts),
        end_ms: Some(first_ts),
        ..StateIntervals::default()
    };
    let mut prev_ts = first_ts;
    let mut prev_state = timeline[0].1;

    for &(ts, state) in timeline.iter().skip(1) {
        let span = (i128::from(ts) - i128::from(prev_ts)) as u64;
        match prev_state {
            RunState::Running => intervals.running_ms += span,
            RunState::Hibernated => intervals.hibernated_ms += span,
            RunState::Unknown => intervals.unobserved_ms += span,
        }
        prev_ts = ts;
        prev_state = state;
    }

    intervals.end_ms = Some(prev_ts);
    intervals
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(state: RunState, ts_ms: i64) -> StateEvent {
        StateEvent::new("m1", state, ts_ms)
    }

    #[test]
    fn empty_events_have_zero_interval() {
        assert_eq!(fold_state(&[]), StateIntervals::default());
    }

    #[test]
    fn single_event_has_zero_duration() {
        let r = fold_state(&[ev(RunState::Running, 1000)]);
        assert_eq!(r.start_ms, Some(1000));
        assert_eq!(r.end_ms, Some(1000));
        assert_eq!(r.covered_ms(), 0);
    }

    #[test]
    fn run_hibernate_run() {
        let events = [
            ev(RunState::Running, 0),
            ev(RunState::Hibernated, 1000),
            ev(RunState::Running, 4000),
            ev(RunState::Hibernated, 10_000),
        ];
        let r = fold_state(&events);
        assert_eq!(r.running_ms, 1000 + 6000);
        assert_eq!(r.hibernated_ms, 3000);
        assert_eq!(r.unobserved_ms, 0);
        assert_eq!(r.covered_ms(), 10_000);
    }

    #[test]
    fn hibernated_run_hibernated_within_one_second() {
        let events = [
            ev(RunState::Hibernated, 0),
            ev(RunState::Running, 250),
            ev(RunState::Hibernated, 1000),
        ];
        let r = fold_state(&events);
        assert_eq!(r.hibernated_ms, 250);
        assert_eq!(r.running_ms, 750);
        assert_eq!(r.unobserved_ms, 0);
        assert_eq!(r.covered_ms(), 1000);
    }

    #[test]
    fn duplicate_event_is_ignored() {
        let once = [
            ev(RunState::Running, 0),
            ev(RunState::Hibernated, 1000),
            ev(RunState::Running, 3000),
        ];
        let mut twice = once.to_vec();
        twice.push(ev(RunState::Hibernated, 1000));
        twice.push(ev(RunState::Running, 0));
        assert_eq!(fold_state(&once), fold_state(&twice));
    }

    #[test]
    fn out_of_order_events_are_sorted() {
        let ordered = [
            ev(RunState::Running, 0),
            ev(RunState::Hibernated, 1000),
            ev(RunState::Running, 3000),
        ];
        let shuffled = [
            ev(RunState::Running, 3000),
            ev(RunState::Running, 0),
            ev(RunState::Hibernated, 1000),
        ];
        assert_eq!(fold_state(&ordered), fold_state(&shuffled));
    }

    #[test]
    fn unknown_time_is_unobserved_and_conserved() {
        let events = [
            ev(RunState::Running, 0),
            ev(RunState::Unknown, 1000),
            ev(RunState::Hibernated, 1500),
            ev(RunState::Running, 4000),
        ];
        let r = fold_state(&events);
        assert_eq!(r.running_ms, 1000);
        assert_eq!(r.hibernated_ms, 2500);
        assert_eq!(r.unobserved_ms, 500);
        assert_eq!(r.covered_ms(), 4000);
        assert_eq!(r.end_ms.unwrap() - r.start_ms.unwrap(), 4000);
    }

    #[test]
    fn conflicting_states_at_same_instant_take_last_in_input_order() {
        let events = [
            ev(RunState::Running, 0),
            ev(RunState::Running, 1000),
            ev(RunState::Hibernated, 1000),
            ev(RunState::Hibernated, 3000),
        ];
        let r = fold_state(&events);
        assert_eq!(r.running_ms, 1000);
        assert_eq!(r.hibernated_ms, 2000);
        assert_eq!(r.unobserved_ms, 0);
    }
}
