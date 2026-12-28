//! Host-side discovery, sampler, state, spool and sender for virtax-meter.
//!
//! - C2 discovery modules: procfs/sysfs counters, metadata adapters, identity,
//!   and per-machine snapshots with explicit unmapped/spare reporting.
//! - C3 runtime: write-ahead state (`state_store`), bounded NDJSON spool
//!   (`spool`), async sender (`sender`) and the sampling runner (`agent`).

pub mod agent;
pub mod clock;
pub mod config;
pub mod discovery;
pub mod identity;
pub mod metadata;
pub mod net_source;
pub mod proc_source;
pub mod sender;
pub mod spool;
pub mod state_store;
pub mod vx_cli;

pub use agent::{run_agent, run_agent_with, validate_config, AgentRunner, TickOutcome};
pub use clock::{Clock, SystemClock};
pub use config::{parse_duration_ms, AgentConfig};
pub use discovery::{Discovery, DiscoverySnapshot, MachineSnapshot, ResolvedSources};
pub use metadata::{map_phase, FixtureAdapter, MachineInfo, MetadataSource};
pub use net_source::{NetSource, TapCounters};
pub use proc_source::{MemoryFields, ProcSource, StatFields, VmmProcess};
pub use sender::{HttpTransport, SenderHandle, Transport};
pub use spool::{DroppedSpan, Spool};
pub use state_store::{AgentStateFile, LoadStatus, StateStore};
pub use vx_cli::{parse_machine_list, parse_tap_mappings, VxCliAdapter};
