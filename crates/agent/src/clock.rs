//! Clock abstraction for the sampler.
//!
//! `mono_ns` must stay monotonic across agent restarts within one boot. The
//! production clock reads Linux `CLOCK_MONOTONIC`; tests inject a deterministic
//! fake clock.

use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub trait Clock: Send + Sync {
    /// Wall-clock milliseconds since the Unix epoch (used for display and
    /// collector range queries only).
    fn wall_ms(&self) -> i64;
    /// Monotonic nanoseconds (used for memory integration durations).
    fn mono_ns(&self) -> u64;
}

/// Real system clock: wall time from `SystemTime`, monotonic time from
/// `CLOCK_MONOTONIC` so a restarted agent keeps increasing timestamps.
#[derive(Debug, Clone)]
pub struct SystemClock {
    fallback_origin: Arc<Instant>,
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemClock {
    pub fn new() -> Self {
        Self {
            fallback_origin: Arc::new(Instant::now()),
        }
    }
}

impl Clock for SystemClock {
    fn wall_ms(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
            .unwrap_or(0)
    }

    fn mono_ns(&self) -> u64 {
        monotonic_ns().unwrap_or_else(|| {
            u64::try_from(self.fallback_origin.elapsed().as_nanos()).unwrap_or(u64::MAX)
        })
    }
}

#[cfg(unix)]
fn monotonic_ns() -> Option<u64> {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `clock_gettime` writes one `timespec` to a valid local pointer;
    // no ownership or aliasing concerns.
    let rc = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    if rc != 0 || ts.tv_sec < 0 || !(0..1_000_000_000).contains(&ts.tv_nsec) {
        return None;
    }
    let secs = u64::try_from(ts.tv_sec).ok()?;
    let nanos = u64::try_from(ts.tv_nsec).ok()?;
    secs.checked_mul(1_000_000_000)?.checked_add(nanos)
}

#[cfg(not(unix))]
fn monotonic_ns() -> Option<u64> {
    None
}

/// Convenience helper for tests and delayed operations.
pub fn sleep_ms(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}
