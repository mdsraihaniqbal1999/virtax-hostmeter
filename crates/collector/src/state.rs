//! C5 state-interval tracker.
//!
//! Source of truth: the agent's per-tick `state` field in every accepted
//! sample (phase polling from `vx machine list --json`). Every accepted
//! sample becomes one timestamped observation in `state_events`; the query
//! path folds those observations with `meter_core::fold_state_window`.
//!
//! Design notes:
//! - `event_id` is a stable FNV-1a hash of the observation identity
//!   (`machine, state, ts, agent, epoch, seq`). Replaying the identical
//!   sample (even with dedupe disabled) hits the primary key and changes
//!   nothing.
//! - Conflicting observations for the same machine at the same timestamp are
//!   impossible for one host; the second event is rejected and an anomaly of
//!   kind `state_conflict` is logged for audit.
//! - A state change between two observations gets a bounded
//!   `state_transition_latency` loss row whose bound is the observation gap
//!   clamped to one sample interval (the polling latency).
//! - Long observation gaps are guarded in the fold: only one nominal sample
//!   interval is attributed to the previous state and the remainder becomes
//!   `unobserved_ms` instead of being fabricated as running time.

use anyhow::{Context, Result};
use meter_core::{
    fold_state_window, LossNote, LossReason, RunState, Sample, StateEvent, StateFoldConfig,
    StateIntervals,
};
use rusqlite::{params, Connection, OptionalExtension, Transaction};

fn fnv1a_update(hash: &mut u64, bytes: &[u8]) {
    for byte in bytes {
        *hash ^= u64::from(*byte);
        *hash = hash.wrapping_mul(0x1000_0000_01b3);
    }
}

/// Stable identifier for one state observation. Deterministic across
/// processes and restarts, so an HTTP/spool replay maps to the same row.
pub fn observation_event_id(
    machine_id: &str,
    state: RunState,
    ts_ms: i64,
    agent_id: &str,
    epoch: u64,
    seq: u64,
) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    fnv1a_update(&mut hash, machine_id.as_bytes());
    fnv1a_update(&mut hash, &[0x1f]);
    fnv1a_update(&mut hash, state.as_str().as_bytes());
    fnv1a_update(&mut hash, &[0x1f]);
    fnv1a_update(&mut hash, ts_ms.to_string().as_bytes());
    fnv1a_update(&mut hash, &[0x1f]);
    fnv1a_update(&mut hash, agent_id.as_bytes());
    fnv1a_update(&mut hash, &[0x1f]);
    fnv1a_update(&mut hash, epoch.to_string().as_bytes());
    fnv1a_update(&mut hash, &[0x1f]);
    fnv1a_update(&mut hash, seq.to_string().as_bytes());
    format!("{hash:016x}")
}

fn parse_state(text: &str) -> RunState {
    match text {
        "running" => RunState::Running,
        "hibernated" => RunState::Hibernated,
        _ => RunState::Unknown,
    }
}

/// Record one accepted sample's state observation inside the ingest
/// transaction. Idempotent on `event_id`; conflicting same-timestamp
/// observations are rejected with an anomaly.
pub fn record_sample_state(
    tx: &Transaction<'_>,
    sample: &Sample,
    sample_interval_ms: u64,
) -> Result<()> {
    let machine_id = sample.machine_id.as_str();
    let state = sample.state;
    let ts_ms = sample.ts_ms;
    let event_id = observation_event_id(
        machine_id,
        state,
        ts_ms,
        sample.agent_id.as_str(),
        sample.epoch.get(),
        sample.seq.get(),
    );

    let already_recorded: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM state_events WHERE event_id = ?1)",
            params![event_id],
            |row| row.get::<_, i64>(0),
        )
        .context("checking state event id")?
        != 0;
    if already_recorded {
        return Ok(());
    }

    // Two different states for one machine at the same instant are impossible
    // for a single host clock. Keep the first observation, reject the second,
    // and leave an audit trail.
    let conflicting: Option<String> = tx
        .query_row(
            "SELECT state FROM state_events
             WHERE machine_id = ?1 AND ts_ms = ?2 AND state != ?3
             ORDER BY event_id LIMIT 1",
            params![machine_id, ts_ms, state.as_str()],
            |row| row.get(0),
        )
        .optional()
        .context("checking same-timestamp state conflicts")?;
    if let Some(existing) = conflicting {
        let detail = serde_json::json!({
            "existing_state": existing,
            "incoming_state": state.as_str(),
            "reason": "conflicting state observations at the same timestamp",
        });
        tx.execute(
            "INSERT INTO anomalies (machine_id, ts_ms, kind, detail)
             VALUES (?1, ?2, 'state_conflict', ?3)",
            params![machine_id, ts_ms, detail.to_string()],
        )
        .context("inserting state_conflict anomaly")?;
        return Ok(());
    }

    // The closest earlier observation tells us whether the state changed and
    // bounds how uncertain the transition timestamp is (one poll interval).
    let previous: Option<(i64, String)> = tx
        .query_row(
            "SELECT ts_ms, state FROM state_events
             WHERE machine_id = ?1 AND ts_ms < ?2
             ORDER BY ts_ms DESC, event_id DESC LIMIT 1",
            params![machine_id, ts_ms],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .context("reading previous state observation")?;
    if let Some((previous_ts, previous_state)) = previous {
        if previous_state != state.as_str() {
            let gap_ms = u64::try_from(sample.ts_ms.saturating_sub(previous_ts)).unwrap_or(0);
            let bound_ms = gap_ms.min(sample_interval_ms);
            let note = LossNote::new(
                sample.machine_id.clone(),
                LossReason::StateTransitionLatency,
                ts_ms,
                bound_ms,
                format!(
                    "state {previous_state} -> {} observed after {gap_ms} ms \
                     (transition timing bound <= min(gap, {sample_interval_ms} ms interval))",
                    state.as_str()
                ),
            );
            crate::ingest::insert_loss(tx, &note)?;
        }
    }

    tx.execute(
        "INSERT OR IGNORE INTO state_events (event_id, machine_id, state, ts_ms)
         VALUES (?1, ?2, ?3, ?4)",
        params![event_id, machine_id, state.as_str(), ts_ms],
    )
    .context("inserting state observation")?;
    Ok(())
}

/// Fold stored state observations for one machine over the requested range.
pub fn intervals(
    conn: &Connection,
    machine_id: &str,
    from_ms: Option<i64>,
    to_ms: Option<i64>,
    config: StateFoldConfig,
) -> Result<StateIntervals> {
    let mut stmt = conn
        .prepare(
            "SELECT ts_ms, state FROM state_events
             WHERE machine_id = ?1
             ORDER BY ts_ms ASC, event_id ASC",
        )
        .context("preparing state_events query")?;
    let rows = stmt
        .query_map(params![machine_id], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })
        .context("querying state_events")?;

    let mut events = Vec::new();
    for row in rows {
        let (ts_ms, state_text) = row.context("reading state_events row")?;
        events.push(StateEvent::new(machine_id, parse_state(&state_text), ts_ms));
    }
    Ok(fold_state_window(&events, from_ms, to_ms, config))
}

/// Convert the configured nanosecond memory gap into the millisecond state
/// gap bound (rounded up so the guard is never smaller than requested).
pub fn state_gap_ms_from_ns(max_gap_ns: u64) -> u64 {
    max_gap_ns.div_ceil(1_000_000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_ids_are_stable_and_distinct() {
        let a = observation_event_id("m1", RunState::Running, 1_000, "a1", 1, 0);
        let b = observation_event_id("m1", RunState::Running, 1_000, "a1", 1, 0);
        assert_eq!(a, b);
        assert_eq!(a.len(), 16);
        assert_ne!(
            a,
            observation_event_id("m1", RunState::Hibernated, 1_000, "a1", 1, 0)
        );
        assert_ne!(
            a,
            observation_event_id("m1", RunState::Running, 1_000, "a1", 1, 1)
        );
        assert_ne!(
            a,
            observation_event_id("m2", RunState::Running, 1_000, "a1", 1, 0)
        );
    }

    #[test]
    fn gap_bound_rounds_up() {
        assert_eq!(state_gap_ms_from_ns(15_000_000_000), 15_000);
        assert_eq!(state_gap_ms_from_ns(1), 1);
    }
}
