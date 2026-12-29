//! Read-only usage aggregation for the API.
//!
//! Totals are always sums of the append-only `deltas` ledger so they can never
//! decrease and can be recomputed from stored samples. State interval fields
//! come from the C5 state tracker folding `state_events` over the same range;
//! `running_ms + hibernated_ms + unobserved_ms` equals the observed wall time
//! clipped to that range.

use anyhow::{Context, Result};
use meter_core::StateFoldConfig;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Default)]
pub struct RangeQuery {
    pub from: Option<i64>,
    pub to: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageResponse {
    pub machine_id: String,
    pub cpu_ns: u64,
    pub memory_byte_seconds: u64,
    pub net_rx_bytes: u64,
    pub net_tx_bytes: u64,
    pub running_ms: u64,
    pub hibernated_ms: u64,
    pub unobserved_ms: u64,
    pub max_lost_ms: u64,
    pub samples_accepted: u64,
    pub updated_at_ms: i64,
}

fn non_negative(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

/// Return `None` when the machine has never had an accepted sample (API 404).
pub fn usage(
    conn: &Connection,
    machine_id: &str,
    from_ms: Option<i64>,
    to_ms: Option<i64>,
    state_fold: StateFoldConfig,
) -> Result<Option<UsageResponse>> {
    let exists: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM samples WHERE machine_id = ?1)",
            params![machine_id],
            |row| row.get::<_, i64>(0),
        )
        .context("checking machine existence")?
        != 0;
    if !exists {
        return Ok(None);
    }

    let range = params![machine_id, from_ms, to_ms];
    // Sum the millisecond-resolution memory ledger: one byte-ns delta is
    // already ~1e18 for a 200 MB VMM at a 5 s interval, so summing byte-ns in
    // SQLite's signed 64-bit SUM overflows after a few samples. Byte-ms totals
    // stay inside i64 for thousands of years at realistic memory sizes.
    let (cpu_ns, net_rx_bytes, net_tx_bytes, mem_byte_ms): (i64, i64, i64, i64) = conn
        .query_row(
            "SELECT COALESCE(SUM(cpu_ns), 0),
                    COALESCE(SUM(net_rx_bytes), 0),
                    COALESCE(SUM(net_tx_bytes), 0),
                    COALESCE(SUM(mem_byte_ms), 0)
             FROM deltas
             WHERE machine_id = ?1
               AND (?2 IS NULL OR ts_ms >= ?2)
               AND (?3 IS NULL OR ts_ms <= ?3)",
            range,
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .context("aggregating deltas")?;

    let samples_accepted: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM samples
             WHERE machine_id = ?1
               AND (?2 IS NULL OR ts_ms >= ?2)
               AND (?3 IS NULL OR ts_ms <= ?3)",
            range,
            |row| row.get(0),
        )
        .context("counting accepted samples")?;

    let updated_at_ms: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(ts_ms), 0) FROM samples
             WHERE machine_id = ?1
               AND (?2 IS NULL OR ts_ms >= ?2)
               AND (?3 IS NULL OR ts_ms <= ?3)",
            range,
            |row| row.get(0),
        )
        .context("reading updated_at_ms")?;

    let max_lost_ms: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(max_lost_ms), 0) FROM losses
             WHERE machine_id = ?1
               AND (?2 IS NULL OR at_ms IS NULL OR at_ms >= ?2)
               AND (?3 IS NULL OR at_ms IS NULL OR at_ms <= ?3)",
            range,
            |row| row.get(0),
        )
        .context("reading max_lost_ms")?;

    // C5: fold state observations clipped to the same [from, to] window.
    // Coverage starts at the first observation and ends at the last one; no
    // state time is invented before/after observations or across long gaps.
    let state_intervals = crate::state::intervals(conn, machine_id, from_ms, to_ms, state_fold)?;
    let running_ms = state_intervals.running_ms;
    let hibernated_ms = state_intervals.hibernated_ms;
    let unobserved_ms = state_intervals.unobserved_ms;

    let memory_byte_seconds = non_negative(mem_byte_ms) / 1_000;

    Ok(Some(UsageResponse {
        machine_id: machine_id.to_owned(),
        cpu_ns: non_negative(cpu_ns),
        memory_byte_seconds,
        net_rx_bytes: non_negative(net_rx_bytes),
        net_tx_bytes: non_negative(net_tx_bytes),
        running_ms,
        hibernated_ms,
        unobserved_ms,
        max_lost_ms: non_negative(max_lost_ms),
        samples_accepted: non_negative(samples_accepted),
        updated_at_ms,
    }))
}
