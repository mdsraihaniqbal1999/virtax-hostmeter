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

/// Configuration for gap-aware state folding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StateFoldConfig {
    /// Nominal observation cadence (the agent sample interval).
    pub sample_interval_ms: u64,
    /// Largest observation gap that is still treated as continuous coverage.
    pub max_gap_ms: u64,
}

impl Default for StateFoldConfig {
    fn default() -> Self {
        Self {
            sample_interval_ms: 5_000,
            max_gap_ms: 15_000,
        }
    }
}

fn add_clipped(
    intervals: &mut StateIntervals,
    seg_start: i64,
    seg_end: i64,
    state: RunState,
    window_start: i64,
    window_end: i64,
) {
    let start = seg_start.max(window_start);
    let end = seg_end.min(window_end);
    if end <= start {
        return;
    }
    let span = u64::try_from(i128::from(end) - i128::from(start)).unwrap_or(u64::MAX);
    match state {
        RunState::Running => intervals.running_ms = intervals.running_ms.saturating_add(span),
        RunState::Hibernated => {
            intervals.hibernated_ms = intervals.hibernated_ms.saturating_add(span)
        }
        RunState::Unknown => intervals.unobserved_ms = intervals.unobserved_ms.saturating_add(span),
    }
}

/// Fold state observations over a requested window, refusing to extrapolate
/// through long observation gaps.
///
/// Consecutive observations at `a` and `b` normally attribute `[a, b)` to the
/// state observed at `a` (the step-function convention of polling). If
/// `b - a` exceeds `config.max_gap_ms`, only the first `config.sample_interval_ms`
/// is attributed to that state and the remaining gap is `unobserved_ms`.
/// That keeps a blind spot (agent crash, collector outage) from being
/// fabricated as running time.
///
/// Coverage is clipped to `[from_ms, to_ms]` intersected with the observed
/// span `[first_event.ts, last_event.ts]`. Time after the last observation is
/// never extrapolated. The returned `start_ms`/`end_ms` are the clipped
/// coverage bounds, and `running_ms + hibernated_ms + unobserved_ms` equals
/// `end_ms - start_ms` exactly whenever the window intersects coverage.
pub fn fold_state_window(
    events: &[StateEvent],
    from_ms: Option<i64>,
    to_ms: Option<i64>,
    config: StateFoldConfig,
) -> StateIntervals {
    if events.is_empty() {
        return StateIntervals::default();
    }

    let mut sorted: Vec<&StateEvent> = events.iter().collect();
    sorted.sort_by_key(|event| event.ts_ms);
    let mut timeline: Vec<(i64, RunState)> = Vec::new();
    for event in sorted {
        match timeline.last_mut() {
            Some((ts, state)) if *ts == event.ts_ms => *state = event.state,
            _ => timeline.push((event.ts_ms, event.state)),
        }
    }

    let coverage_start = timeline[0].0;
    let coverage_end = timeline[timeline.len() - 1].0;
    let window_start = from_ms.map_or(coverage_start, |from| from.max(coverage_start));
    let window_end = to_ms.map_or(coverage_end, |to| to.min(coverage_end));
    if window_end < window_start {
        return StateIntervals::default();
    }

    let mut intervals = StateIntervals {
        start_ms: Some(window_start),
        end_ms: Some(window_end),
        ..StateIntervals::default()
    };

    for pair in timeline.windows(2) {
        let (start_ts, prev_state) = pair[0];
        let (end_ts, _next_state) = pair[1];
        let gap = u64::try_from(i128::from(end_ts) - i128::from(start_ts)).unwrap_or(u64::MAX);
        if gap <= config.max_gap_ms {
            add_clipped(
                &mut intervals,
                start_ts,
                end_ts,
                prev_state,
                window_start,
                window_end,
            );
        } else {
            let attributed = gap.min(config.sample_interval_ms).min(config.max_gap_ms);
            let split =
                i64::try_from(i128::from(start_ts) + i128::from(attributed)).unwrap_or(end_ts);
            add_clipped(
                &mut intervals,
                start_ts,
                split,
                prev_state,
                window_start,
                window_end,
            );
            add_clipped(
                &mut intervals,
                split,
                end_ts,
                RunState::Unknown,
                window_start,
                window_end,
            );
        }
    }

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

    fn window_ev(events: &[(i64, RunState)], from: Option<i64>, to: Option<i64>) -> StateIntervals {
        let events: Vec<StateEvent> = events.iter().map(|(ts, state)| ev(*state, *ts)).collect();
        fold_state_window(
            &events,
            from,
            to,
            StateFoldConfig {
                sample_interval_ms: 5_000,
                max_gap_ms: 15_000,
            },
        )
    }

    #[test]
    fn window_clips_to_range_and_boundary_state() {
        let events = [
            (0, RunState::Running),
            (10_000, RunState::Hibernated),
            (20_000, RunState::Running),
        ];
        let r = window_ev(&events, Some(5_000), Some(15_000));
        assert_eq!(r.start_ms, Some(5_000));
        assert_eq!(r.end_ms, Some(15_000));
        assert_eq!(r.running_ms, 5_000);
        assert_eq!(r.hibernated_ms, 5_000);
        assert_eq!(r.unobserved_ms, 0);
        assert_eq!(r.covered_ms(), 10_000);

        let full = window_ev(&events, None, None);
        assert_eq!(full.running_ms, 10_000);
        assert_eq!(full.hibernated_ms, 10_000);
        assert_eq!(full.covered_ms(), 20_000);

        let zero = window_ev(&events, Some(10_000), Some(10_000));
        assert_eq!(zero.start_ms, Some(10_000));
        assert_eq!(zero.end_ms, Some(10_000));
        assert_eq!(zero.covered_ms(), 0);

        let empty = window_ev(&events, Some(30_000), Some(40_000));
        assert_eq!(empty, StateIntervals::default());
    }

    #[test]
    fn long_gap_becomes_unobserved_after_one_interval() {
        let events = [(0, RunState::Running), (20_000, RunState::Running)];
        let r = window_ev(&events, None, None);
        assert_eq!(r.running_ms, 5_000);
        assert_eq!(r.unobserved_ms, 15_000);
        assert_eq!(r.hibernated_ms, 0);
        assert_eq!(r.covered_ms(), 20_000);
        assert_eq!(r.end_ms.unwrap() - r.start_ms.unwrap(), 20_000);
    }

    #[test]
    fn gap_equal_to_max_is_fully_integrated() {
        let events = [(0, RunState::Running), (15_000, RunState::Hibernated)];
        let r = window_ev(&events, None, None);
        assert_eq!(r.running_ms, 15_000);
        assert_eq!(r.unobserved_ms, 0);
        assert_eq!(r.covered_ms(), 15_000);
    }

    #[test]
    fn rapid_toggle_is_represented_without_overlap() {
        let events = [
            (0, RunState::Running),
            (250, RunState::Hibernated),
            (1_000, RunState::Running),
        ];
        let r = window_ev(&events, None, None);
        assert_eq!(r.running_ms, 250);
        assert_eq!(r.hibernated_ms, 750);
        assert_eq!(r.unobserved_ms, 0);
        assert_eq!(r.covered_ms(), 1_000);
    }

    #[test]
    fn gap_window_clipping_conserves_time() {
        let events = [
            (0, RunState::Running),
            (20_000, RunState::Hibernated),
            (30_000, RunState::Running),
        ];
        let r = window_ev(&events, Some(3_000), Some(25_000));
        assert_eq!(r.start_ms, Some(3_000));
        assert_eq!(r.end_ms, Some(25_000));
        assert_eq!(r.running_ms, 2_000);
        assert_eq!(r.unobserved_ms, 15_000);
        assert_eq!(r.hibernated_ms, 5_000);
        assert_eq!(r.covered_ms(), 22_000);
    }
}
