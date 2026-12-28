//! Shared, unit-safe data types for the pure counting core.

use std::fmt;

use serde::{Deserialize, Serialize};

macro_rules! string_id {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub String);

        impl $name {
            pub fn new(value: impl Into<String>) -> Self {
                Self(value.into())
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl From<&str> for $name {
            fn from(value: &str) -> Self {
                Self(value.to_owned())
            }
        }

        impl From<String> for $name {
            fn from(value: String) -> Self {
                Self(value)
            }
        }
    };
}

macro_rules! counter_u64 {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(
            Debug,
            Clone,
            Copy,
            Default,
            PartialEq,
            Eq,
            PartialOrd,
            Ord,
            Hash,
            Serialize,
            Deserialize,
        )]
        #[serde(transparent)]
        pub struct $name(pub u64);

        impl $name {
            pub const ZERO: Self = Self(0);
            pub const MAX: Self = Self(u64::MAX);

            pub const fn get(self) -> u64 {
                self.0
            }
        }

        impl From<u64> for $name {
            fn from(value: u64) -> Self {
                Self(value)
            }
        }
    };
}

string_id!(MachineId, "A virtax machine ID (for example `mch_...`).");
string_id!(AgentId, "Stable identity of one meter agent process/host.");

counter_u64!(Seq, "Per-(agent, machine, epoch) sample sequence number.");
counter_u64!(Epoch, "Agent epoch; increments on every agent start.");
counter_u64!(
    CpuNs,
    "Cumulative CPU time in nanoseconds (procfs ticks converted with CLK_TCK)."
);
counter_u64!(Bytes, "A byte count (memory gauge, rx or tx counter).");

/// Memory-over-time integral in byte-nanoseconds. Kept at nanosecond
/// resolution in the pure core; persistence may convert to byte-milliseconds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ByteNs(pub u128);

impl ByteNs {
    pub const ZERO: Self = Self(0);

    /// Lossy floor conversion to byte-milliseconds, for storage/reporting.
    pub const fn to_byte_ms(self) -> ByteMs {
        ByteMs(self.0 / 1_000_000)
    }
}

/// Memory-over-time integral in byte-milliseconds (the SQLite ledger unit).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ByteMs(pub u128);

impl ByteMs {
    pub const ZERO: Self = Self(0);

    /// Convert byte-milliseconds to integer byte-seconds (floor), the public
    /// API's `memory_byte_seconds` unit.
    pub const fn to_byte_seconds(self) -> u128 {
        self.0 / 1_000
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    Cpu,
    Mem,
    Net,
}

impl SourceKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Mem => "mem",
            Self::Net => "net",
        }
    }
}

impl fmt::Display for SourceKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    Running,
    Hibernated,
    Unknown,
}

impl RunState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Hibernated => "hibernated",
            Self::Unknown => "unknown",
        }
    }
}

impl fmt::Display for RunState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The net keys use a direction prefix so one tap can feed independent rx and
/// tx counter streams while keeping [`SourceKind::Net`] as the source family.
pub const NET_RX_PREFIX: &str = "rx:";
pub const NET_TX_PREFIX: &str = "tx:";

/// One raw reading of one source in one sample.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceReading {
    pub kind: SourceKind,
    /// Stable baseline identity within the machine. Net readings are
    /// `rx:<tap-key>` or `tx:<tap-key>`; CPU/memory use the process key.
    pub key: String,
    /// Generation: process `pid,starttime` or tap `ifindex,name`.
    pub gen: String,
    /// cpu_ns, memory bytes (PSS preferred), or rx/tx bytes.
    pub value: u64,
}

impl SourceReading {
    pub fn cpu(key: impl Into<String>, gen: impl Into<String>, cpu_ns: u64) -> Self {
        Self {
            kind: SourceKind::Cpu,
            key: key.into(),
            gen: gen.into(),
            value: cpu_ns,
        }
    }

    pub fn memory(key: impl Into<String>, gen: impl Into<String>, bytes: u64) -> Self {
        Self {
            kind: SourceKind::Mem,
            key: key.into(),
            gen: gen.into(),
            value: bytes,
        }
    }

    pub fn net_rx(tap_key: impl AsRef<str>, gen: impl Into<String>, bytes: u64) -> Self {
        Self {
            kind: SourceKind::Net,
            key: format!("{NET_RX_PREFIX}{}", tap_key.as_ref()),
            gen: gen.into(),
            value: bytes,
        }
    }

    pub fn net_tx(tap_key: impl AsRef<str>, gen: impl Into<String>, bytes: u64) -> Self {
        Self {
            kind: SourceKind::Net,
            key: format!("{NET_TX_PREFIX}{}", tap_key.as_ref()),
            gen: gen.into(),
            value: bytes,
        }
    }

    /// Which cumulative ledger bucket this reading feeds.
    pub fn bucket(&self) -> DeltaBucket {
        match self.kind {
            SourceKind::Cpu => DeltaBucket::Cpu,
            SourceKind::Mem => DeltaBucket::Memory,
            SourceKind::Net => {
                if self.key.starts_with(NET_TX_PREFIX) {
                    DeltaBucket::NetTx
                } else {
                    DeltaBucket::NetRx
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeltaBucket {
    Cpu,
    Memory,
    NetRx,
    NetTx,
}

/// One accepted sample's counters, as reported by the agent. `state_lost`
/// tells the collector that the agent lost its own baseline state; existing
/// sources then rebaseline to the current value instead of counting the
/// unobserved interval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sample {
    pub machine_id: MachineId,
    pub agent_id: AgentId,
    pub epoch: Epoch,
    pub seq: Seq,
    pub ts_ms: i64,
    pub mono_ns: u64,
    pub state: RunState,
    #[serde(default)]
    pub state_lost: bool,
    #[serde(default)]
    pub readings: Vec<SourceReading>,
}

/// Per-source accepted delta, in raw counter units.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delta {
    pub kind: SourceKind,
    pub key: String,
    pub gen: String,
    pub value: u64,
}

/// Counter increments produced by one accepted sample (or accumulated totals).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Deltas {
    pub cpu_ns: u128,
    pub net_rx_bytes: u128,
    pub net_tx_bytes: u128,
    pub memory_byte_ns: u128,
    pub unobserved_ns: u128,
}

impl Deltas {
    /// Add one reading's counter delta to its bucket. Memory readings are
    /// gauges and are integrated separately, so they contribute no counter
    /// delta here.
    pub fn add_counter_reading(&mut self, reading: &SourceReading, delta: u64) {
        let delta = u128::from(delta);
        match reading.bucket() {
            DeltaBucket::Cpu => self.cpu_ns += delta,
            DeltaBucket::Memory => {}
            DeltaBucket::NetRx => self.net_rx_bytes += delta,
            DeltaBucket::NetTx => self.net_tx_bytes += delta,
        }
    }

    pub fn checked_add(self, other: Self) -> Option<Self> {
        Some(Self {
            cpu_ns: self.cpu_ns.checked_add(other.cpu_ns)?,
            net_rx_bytes: self.net_rx_bytes.checked_add(other.net_rx_bytes)?,
            net_tx_bytes: self.net_tx_bytes.checked_add(other.net_tx_bytes)?,
            memory_byte_ns: self.memory_byte_ns.checked_add(other.memory_byte_ns)?,
            unobserved_ns: self.unobserved_ns.checked_add(other.unobserved_ns)?,
        })
    }

    /// Saturating addition; used for cumulative totals so they can never wrap.
    pub fn saturating_add(self, other: Self) -> Self {
        Self {
            cpu_ns: self.cpu_ns.saturating_add(other.cpu_ns),
            net_rx_bytes: self.net_rx_bytes.saturating_add(other.net_rx_bytes),
            net_tx_bytes: self.net_tx_bytes.saturating_add(other.net_tx_bytes),
            memory_byte_ns: self.memory_byte_ns.saturating_add(other.memory_byte_ns),
            unobserved_ns: self.unobserved_ns.saturating_add(other.unobserved_ns),
        }
    }

    pub fn is_zero_counters(&self) -> bool {
        self.cpu_ns == 0
            && self.net_rx_bytes == 0
            && self.net_tx_bytes == 0
            && self.memory_byte_ns == 0
            && self.unobserved_ns == 0
    }
}

/// Why a loss entry exists; serialized to the SQLite `losses.reason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LossReason {
    LostAgentState,
    MemoryGap,
    AgentCrashBeforeSave,
    HibernateGap,
    SpoolOverflow,
    StateTransitionLatency,
}

impl LossReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LostAgentState => "lost_agent_state",
            Self::MemoryGap => "memory_gap",
            Self::AgentCrashBeforeSave => "agent_crash_before_save",
            Self::HibernateGap => "hibernate_gap",
            Self::SpoolOverflow => "spool_overflow",
            Self::StateTransitionLatency => "state_transition_latency",
        }
    }
}

/// An explicit, bounded record of usage that could not be attributed safely.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LossNote {
    pub machine_id: MachineId,
    pub reason: LossReason,
    pub at_ms: i64,
    pub max_lost_ms: u64,
    pub detail: String,
}

/// A counter anomaly that must be logged but does not stop the hard count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Anomaly {
    CounterWentBackwards {
        key: String,
        gen: String,
        previous: u64,
        incoming: u64,
    },
    GenerationChanged {
        key: String,
        old_gen: String,
        new_gen: String,
    },
    CounterRoseWhileHibernated {
        key: String,
        delta: u64,
    },
}

impl Anomaly {
    pub fn kind_str(&self) -> &'static str {
        match self {
            Self::CounterWentBackwards { .. } => "counter_went_backwards",
            Self::GenerationChanged { .. } => "generation_changed",
            Self::CounterRoseWhileHibernated { .. } => "counter_rose_while_hibernated",
        }
    }
}
