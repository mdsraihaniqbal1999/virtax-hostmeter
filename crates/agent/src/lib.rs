//! Host-side discovery and sampler for virtax-meter.
//!
//! C2 provides:
//! - procfs parsing for VMM CPU, PSS/RSS and tap ownership (`proc_source`);
//! - host tap counters and direction conversion (`net_source`);
//! - metadata from `vx machine list --json` and the worker journal
//!   (`metadata`, `vx_cli`);
//! - source identity construction (`identity`);
//! - joined per-machine snapshots with explicit unmapped/spare reporting
//!   (`discovery`).

pub mod config;
pub mod discovery;
pub mod identity;
pub mod metadata;
pub mod net_source;
pub mod proc_source;
pub mod vx_cli;

pub use config::AgentConfig;
pub use discovery::{Discovery, DiscoverySnapshot, MachineSnapshot, ResolvedSources};
pub use metadata::{map_phase, FixtureAdapter, MachineInfo, MetadataSource};
pub use net_source::{NetSource, TapCounters};
pub use proc_source::{MemoryFields, ProcSource, StatFields, VmmProcess};
pub use vx_cli::{parse_machine_list, parse_tap_mappings, VxCliAdapter};
