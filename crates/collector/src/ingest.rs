//! Transactional sample ingest.
//!
//! One HTTP delivery becomes one SQLite `IMMEDIATE` transaction:
//! dedupe exact key -> stale-seq check -> source deltas via `meter-core` rules
//! -> baseline updates -> memory trapezoid -> loss/anomaly rows -> sample row.
//! Any error or crash before `COMMIT` rolls the whole sample back.

use anyhow::{Context, Result};
use meter_core::{
    classify, decide, integrate_memory, Anomaly, ByteNs, DedupeDecision, Deltas, LossNote,
    LossReason, RunState, Sample, Seq, SourceKind, StoredBaseline,
};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};

use crate::db::{counter_to_i64, u64_to_i64};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IngestStatus {
    Accepted,
    Duplicate,
    StaleSeq,
}

impl IngestStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Duplicate => "duplicate",
            Self::StaleSeq => "stale_seq",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IngestOutcome {
    pub status: IngestStatus,
    /// Deltas actually applied; zero for duplicate/stale deliveries.
    pub deltas: Deltas,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IngestOptions {
    /// Nominal sampling interval, used to bound lost-state/gap loss notes.
    pub sample_interval_ms: u64,
    /// Trapezoid clamp (default 15 s = 3 intervals).
    pub max_gap_ns: u64,
    /// Test-only negative control: bypass dedupe/stale checks so replays
    /// double-count. Never enable on a live collector.
    pub unsafe_disable_dedupe: bool,
}

impl Default for IngestOptions {
    fn default() -> Self {
        Self {
            sample_interval_ms: 5_000,
            max_gap_ns: 15_000_000_000,
            unsafe_disable_dedupe: false,
        }
    }
}

pub fn ingest_sample(
    conn: &mut Connection,
    sample: &Sample,
    opts: &IngestOptions,
) -> Result<IngestOutcome> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .context("starting ingest transaction")?;

    let machine_id = sample.machine_id.as_str();
    let agent_id = sample.agent_id.as_str();
    let epoch = u64_to_i64(sample.epoch.get(), "epoch")?;
    let seq = u64_to_i64(sample.seq.get(), "seq")?;

    let key_exists: bool = tx
        .query_row(
            "SELECT EXISTS(
               SELECT 1 FROM samples
               WHERE machine_id = ?1 AND agent_id = ?2 AND epoch = ?3 AND seq = ?4
             )",
            params![machine_id, agent_id, epoch, seq],
            |row| row.get::<_, i64>(0),
        )
        .context("checking dedupe key")?
        != 0;

    let watermark: Option<i64> = tx
        .query_row(
            "SELECT MAX(seq) FROM samples
             WHERE machine_id = ?1 AND agent_id = ?2 AND epoch = ?3",
            params![machine_id, agent_id, epoch],
            |row| row.get::<_, Option<i64>>(0),
        )
        .context("reading seq watermark")?;
    let watermark_seq = match watermark {
        Some(value) => Some(Seq(u64::try_from(value).context("negative seq watermark")?)),
        None => None,
    };

    let decision = if opts.unsafe_disable_dedupe {
        DedupeDecision::Accept
    } else {
        decide(key_exists, watermark_seq, sample.seq)
    };
    match decision {
        DedupeDecision::Duplicate => {
            return Ok(IngestOutcome {
                status: IngestStatus::Duplicate,
                deltas: Deltas::default(),
            });
        }
        DedupeDecision::StaleSeq => {
            eprintln!(
                "collector: rejected stale sample machine={} agent={} epoch={} seq={} (watermark={:?})",
                machine_id,
                agent_id,
                sample.epoch.get(),
                sample.seq.get(),
                watermark_seq.map(|s| s.get())
            );
            return Ok(IngestOutcome {
                status: IngestStatus::StaleSeq,
                deltas: Deltas::default(),
            });
        }
        DedupeDecision::Accept => {}
    }

    // A gap inside one (machine, agent, epoch) sequence means the agent spool
    // dropped samples (for example spool overflow). Record the bounded loss
    // span; exact per-span details stay in the agent's spool.drops.ndjson.
    if !opts.unsafe_disable_dedupe {
        if let Some(previous) = watermark_seq {
            if sample.seq.get() > previous.get().saturating_add(1) {
                let missing = sample.seq.get() - previous.get() - 1;
                let max_lost_ms = missing.saturating_mul(opts.sample_interval_ms);
                let note = LossNote::new(
                    sample.machine_id.clone(),
                    LossReason::SpoolOverflow,
                    sample.ts_ms,
                    max_lost_ms,
                    format!(
                        "missing sample seq {}..{} in epoch {} (bounded by {} x {} ms interval)",
                        previous.get() + 1,
                        sample.seq.get() - 1,
                        sample.epoch.get(),
                        missing,
                        opts.sample_interval_ms
                    ),
                );
                insert_loss(&tx, &note)?;
            }
        }
    }

    let raw_json = serde_json::to_string(sample).context("serializing raw sample")?;
    tx.execute(
        "INSERT OR IGNORE INTO samples
           (machine_id, agent_id, epoch, seq, ts_ms, mono_ns, state, state_lost, raw_json)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            machine_id,
            agent_id,
            epoch,
            seq,
            sample.ts_ms,
            u64_to_i64(sample.mono_ns, "mono_ns")?,
            sample.state.as_str(),
            i64::from(sample.state_lost),
            raw_json,
        ],
    )
    .context("inserting sample row")?;

    // C5: every accepted sample is one state observation. This is inside the
    // same transaction, so a failed sample rolls back its state event (and
    // vice versa).
    crate::state::record_sample_state(&tx, sample, opts.sample_interval_ms)?;

    type MachineStateRow = (Option<i64>, Option<String>, Option<i64>, Option<i64>, i64);
    let state_row: Option<MachineStateRow> = tx
        .query_row(
            "SELECT last_ts_ms, last_state, prev_mem_mono_ns, prev_mem_bytes, accepted_samples
             FROM machine_state WHERE machine_id = ?1",
            params![machine_id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .optional()
        .context("loading machine state")?;
    let (last_ts_ms, last_state, prev_mem_mono, prev_mem_bytes, accepted_before) =
        state_row.unwrap_or((None, None, None, None, 0));

    let unobserved_window_ms = match last_ts_ms {
        Some(previous) if sample.ts_ms > previous => {
            u64::try_from(sample.ts_ms - previous).unwrap_or(u64::MAX)
        }
        _ => 0,
    };
    let new_last_ts_ms = if last_ts_ms.is_none_or(|previous| sample.ts_ms > previous) {
        Some(sample.ts_ms)
    } else {
        last_ts_ms
    };

    let mut deltas = Deltas::default();

    for reading in &sample.readings {
        let stored: Option<(String, i64)> = tx
            .query_row(
                "SELECT gen, value FROM baselines
                 WHERE machine_id = ?1 AND source = ?2 AND source_key = ?3",
                params![machine_id, reading.kind.as_str(), reading.key],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .with_context(|| format!("loading baseline for {} {}", reading.kind, reading.key))?;
        let stored_baseline = match &stored {
            Some((gen, value)) => Some((
                gen.as_str(),
                u64::try_from(*value).context("negative baseline value")?,
            )),
            None => None,
        };
        let stored_ref = stored_baseline.map(|(gen, value)| StoredBaseline { gen, value });
        let rule = classify(stored_ref, &reading.gen, reading.value, sample.state_lost);
        let delta = rule.delta();

        match &rule {
            meter_core::DeltaRule::Normal { .. } | meter_core::DeltaRule::FirstSource { .. } => {}
            // Memory is a gauge, not a counter: falling PSS and a new VMM
            // process are normal gauge transitions, not counter anomalies.
            meter_core::DeltaRule::RestartedFromZero {
                previous, incoming, ..
            } if reading.kind != SourceKind::Mem => {
                let anomaly = Anomaly::CounterWentBackwards {
                    key: reading.key.clone(),
                    gen: reading.gen.clone(),
                    previous: *previous,
                    incoming: *incoming,
                };
                insert_anomaly(&tx, machine_id, sample.ts_ms, &anomaly)?;
            }
            meter_core::DeltaRule::NewGeneration {
                old_gen, new_gen, ..
            } if reading.kind != SourceKind::Mem => {
                let anomaly = Anomaly::GenerationChanged {
                    key: reading.key.clone(),
                    old_gen: old_gen.clone(),
                    new_gen: new_gen.clone(),
                };
                insert_anomaly(&tx, machine_id, sample.ts_ms, &anomaly)?;
            }
            meter_core::DeltaRule::RestartedFromZero { .. }
            | meter_core::DeltaRule::NewGeneration { .. } => {}
            meter_core::DeltaRule::FirstSourceExisting { .. } => {
                let note = LossNote::lost_agent_state(
                    sample.machine_id.clone(),
                    sample.ts_ms,
                    opts.sample_interval_ms,
                    unobserved_window_ms,
                    format!(
                        "agent state lost; rebaselined {} source '{}'",
                        reading.kind, reading.key
                    ),
                );
                insert_loss(&tx, &note)?;
            }
        }

        if reading.kind != SourceKind::Mem {
            deltas.add_counter_reading(reading, delta);
            if sample.state == RunState::Hibernated && delta > 0 {
                let anomaly = Anomaly::CounterRoseWhileHibernated {
                    key: reading.key.clone(),
                    delta,
                };
                insert_anomaly(&tx, machine_id, sample.ts_ms, &anomaly)?;
            }
        }

        tx.execute(
            "INSERT INTO baselines (machine_id, source, source_key, gen, value, ts_ms, mono_ns)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(machine_id, source, source_key) DO UPDATE SET
               gen = excluded.gen,
               value = excluded.value,
               ts_ms = excluded.ts_ms,
               mono_ns = excluded.mono_ns",
            params![
                machine_id,
                reading.kind.as_str(),
                reading.key,
                reading.gen,
                u64_to_i64(reading.value, "baseline value")?,
                sample.ts_ms,
                u64_to_i64(sample.mono_ns, "mono_ns")?,
            ],
        )
        .with_context(|| format!("updating baseline for {} {}", reading.kind, reading.key))?;
    }

    // Memory is a gauge: integrate against the previous accepted sample using
    // the exact same pure trapezoid function as `meter-core::Ledger`.
    let mem_total = sample
        .readings
        .iter()
        .filter(|reading| reading.kind == SourceKind::Mem)
        .fold(0u64, |acc, reading| acc.saturating_add(reading.value));
    let previous_state = last_state.as_deref().map(|text| match text {
        "running" => RunState::Running,
        "hibernated" => RunState::Hibernated,
        _ => RunState::Unknown,
    });
    if !sample.state_lost {
        if let (Some(prev_mono), Some(prev_bytes)) = (prev_mem_mono, prev_mem_bytes) {
            let prev_mono = u64::try_from(prev_mono).unwrap_or(0);
            let prev_bytes = u64::try_from(prev_bytes).unwrap_or(0);
            if previous_state == Some(RunState::Running) && sample.state == RunState::Running {
                let integrated = integrate_memory(
                    (prev_mono, prev_bytes),
                    (sample.mono_ns, mem_total),
                    opts.max_gap_ns,
                );
                deltas.memory_byte_ns = integrated.byte_ns.0;
                deltas.unobserved_ns = u128::from(integrated.unobserved_ns);
                if integrated.unobserved_ns > 0 {
                    let note = LossNote::memory_gap(
                        sample.machine_id.clone(),
                        sample.ts_ms,
                        integrated.unobserved_ns,
                        "memory gap exceeded max_gap; remainder left unobserved",
                    );
                    insert_loss(&tx, &note)?;
                }
            } else if previous_state != Some(sample.state)
                && (previous_state == Some(RunState::Running) || sample.state == RunState::Running)
            {
                // Hibernated machines have no resident VMM memory, and an
                // unknown state is not a running VMM. Never let the trapezoid
                // invent memory across a state transition; record the bounded
                // transition gap instead.
                let bound_ms = unobserved_window_ms.min(opts.sample_interval_ms);
                let reason = if previous_state == Some(RunState::Hibernated)
                    || sample.state == RunState::Hibernated
                {
                    LossReason::HibernateGap
                } else {
                    LossReason::MemoryGap
                };
                let from = previous_state.map_or("none", RunState::as_str);
                let note = LossNote::new(
                    sample.machine_id.clone(),
                    reason,
                    sample.ts_ms,
                    bound_ms,
                    format!(
                        "memory not integrated across {} -> {} state transition; \
                         up to {bound_ms} ms of memory integral left unobserved",
                        from,
                        sample.state.as_str()
                    ),
                );
                insert_loss(&tx, &note)?;
            }
        }
    }
    let prev_mem_mono_new = u64_to_i64(sample.mono_ns, "mono_ns")?;
    let prev_mem_bytes_new = u64_to_i64(mem_total, "memory total")?;

    let mem_byte_ms = ByteNs(deltas.memory_byte_ns).to_byte_ms().0;
    tx.execute(
        "INSERT INTO deltas
           (machine_id, ts_ms, cpu_ns, net_rx_bytes, net_tx_bytes, mem_byte_ns, mem_byte_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            machine_id,
            sample.ts_ms,
            counter_to_i64(deltas.cpu_ns, "cpu_ns")?,
            counter_to_i64(deltas.net_rx_bytes, "net_rx_bytes")?,
            counter_to_i64(deltas.net_tx_bytes, "net_tx_bytes")?,
            counter_to_i64(deltas.memory_byte_ns, "memory_byte_ns")?,
            counter_to_i64(mem_byte_ms, "memory_byte_ms")?,
        ],
    )
    .context("inserting delta row")?;

    tx.execute(
        "INSERT INTO machine_state
           (machine_id, last_ts_ms, last_state, prev_mem_mono_ns, prev_mem_bytes, accepted_samples)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(machine_id) DO UPDATE SET
           last_ts_ms = excluded.last_ts_ms,
           last_state = excluded.last_state,
           prev_mem_mono_ns = excluded.prev_mem_mono_ns,
           prev_mem_bytes = excluded.prev_mem_bytes,
           accepted_samples = excluded.accepted_samples",
        params![
            machine_id,
            new_last_ts_ms,
            sample.state.as_str(),
            prev_mem_mono_new,
            prev_mem_bytes_new,
            accepted_before.saturating_add(1),
        ],
    )
    .context("updating machine state")?;

    tx.commit().context("committing ingest transaction")?;
    Ok(IngestOutcome {
        status: IngestStatus::Accepted,
        deltas,
    })
}

pub(crate) fn insert_loss(tx: &Transaction<'_>, note: &LossNote) -> Result<()> {
    tx.execute(
        "INSERT INTO losses (machine_id, reason, at_ms, max_lost_ms, detail)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            note.machine_id.as_str(),
            note.reason.as_str(),
            note.at_ms,
            u64_to_i64(note.max_lost_ms, "max_lost_ms")?,
            note.detail,
        ],
    )
    .context("inserting loss note")?;
    Ok(())
}

fn insert_anomaly(
    tx: &Transaction<'_>,
    machine_id: &str,
    ts_ms: i64,
    anomaly: &Anomaly,
) -> Result<()> {
    let detail = match anomaly {
        Anomaly::CounterWentBackwards {
            key,
            gen,
            previous,
            incoming,
        } => serde_json::json!({
            "key": key,
            "gen": gen,
            "previous": previous,
            "incoming": incoming,
        }),
        Anomaly::GenerationChanged {
            key,
            old_gen,
            new_gen,
        } => serde_json::json!({
            "key": key,
            "old_gen": old_gen,
            "new_gen": new_gen,
        }),
        Anomaly::CounterRoseWhileHibernated { key, delta } => serde_json::json!({
            "key": key,
            "delta": delta,
        }),
    };
    tx.execute(
        "INSERT INTO anomalies (machine_id, ts_ms, kind, detail) VALUES (?1, ?2, ?3, ?4)",
        params![machine_id, ts_ms, anomaly.kind_str(), detail.to_string()],
    )
    .context("inserting anomaly")?;
    Ok(())
}
