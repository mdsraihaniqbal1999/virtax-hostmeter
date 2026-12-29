//! `meter-core` — pure counting rules for virtax-meter.
//!
//! This crate is synchronous, performs no I/O, reads no clock and uses no
//! floating point. The agent, collector and torture harness call these rules
//! instead of doing counter arithmetic themselves.

#![forbid(unsafe_code)]

pub mod dedupe;
pub mod delta;
pub mod ledger;
pub mod loss;
pub mod memory;
pub mod state;
pub mod types;

pub use dedupe::{decide, DedupeDecision, DedupeKey};
pub use delta::{classify, DeltaRule, StoredBaseline};
pub use ledger::{
    ApplyOutcome, Ledger, LedgerConfig, SourceBaseline, DEFAULT_MAX_GAP_NS,
    DEFAULT_SAMPLE_INTERVAL_MS,
};
pub use loss::{agent_state_lost_max_ms, ceil_div_ms, max_lost_ms, LossEvent};
pub use memory::{integrate_memory, MemoryIntegration};
pub use state::{fold_state, fold_state_window, StateEvent, StateFoldConfig, StateIntervals};
pub use types::{
    AgentId, Anomaly, ByteMs, ByteNs, Bytes, CpuNs, Delta, Deltas, Epoch, LossNote, LossReason,
    MachineId, RunState, Sample, Seq, SourceKind, SourceReading, NET_RX_PREFIX, NET_TX_PREFIX,
};
