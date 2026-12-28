//! Memory-over-time integration with the trapezoid rule and gap clamping.

use crate::types::ByteNs;

/// Result of integrating one consecutive accepted pair of memory samples.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MemoryIntegration {
    /// Trapezoid area in byte-nanoseconds.
    pub byte_ns: ByteNs,
    /// Portion of the gap beyond `max_gap` that was deliberately not
    /// integrated. Never extrapolated across a blind spot.
    pub unobserved_ns: u64,
}

/// Integrate a gauge between two accepted samples using exact integer math.
///
/// Both points are `(mono_ns, bytes)`. The area is
/// `((prev_bytes + cur_bytes) * integrated_ns) / 2`, rounded down to a whole
/// byte-nanosecond. When the gap is longer than `max_gap_ns`, only the first
/// `max_gap_ns` is integrated (still using the two endpoints) and the rest is
/// returned as `unobserved_ns`. A zero-length or backwards interval produces
/// zero and never panics.
pub fn integrate_memory(prev: (u64, u64), cur: (u64, u64), max_gap_ns: u64) -> MemoryIntegration {
    let (prev_ns, prev_bytes) = prev;
    let (cur_ns, cur_bytes) = cur;

    let Some(dt_ns) = cur_ns.checked_sub(prev_ns) else {
        // Monotonic clock went backwards or the sample is out of order:
        // there is no attributable interval.
        return MemoryIntegration::default();
    };
    if dt_ns == 0 {
        return MemoryIntegration::default();
    }

    let integrated_ns = dt_ns.min(max_gap_ns);
    let unobserved_ns = dt_ns - integrated_ns;

    let sum_bytes = u128::from(prev_bytes) + u128::from(cur_bytes);
    let area = sum_bytes
        .checked_mul(u128::from(integrated_ns))
        .map(|product| product / 2)
        .unwrap_or(u128::MAX);

    MemoryIntegration {
        byte_ns: ByteNs(area),
        unobserved_ns,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GAP: u64 = 15_000_000_000;

    #[test]
    fn flat_memory() {
        let r = integrate_memory((0, 100), (1_000_000_000, 100), GAP);
        assert_eq!(r.byte_ns, ByteNs(100_000_000_000));
        assert_eq!(r.unobserved_ns, 0);
    }

    #[test]
    fn rising_memory() {
        // (100 + 200) / 2 * 1s = 150 byte-seconds = 150e9 byte-ns
        let r = integrate_memory((0, 100), (1_000_000_000, 200), GAP);
        assert_eq!(r.byte_ns, ByteNs(150_000_000_000));
        assert_eq!(r.unobserved_ns, 0);
    }

    #[test]
    fn falling_memory() {
        let r = integrate_memory((0, 200), (1_000_000_000, 100), GAP);
        assert_eq!(r.byte_ns, ByteNs(150_000_000_000));
        assert_eq!(r.unobserved_ns, 0);
    }

    #[test]
    fn gap_equal_to_max_is_fully_integrated() {
        let r = integrate_memory((0, 10), (GAP, 10), GAP);
        assert_eq!(r.byte_ns, ByteNs(10 * u128::from(GAP)));
        assert_eq!(r.unobserved_ns, 0);
    }

    #[test]
    fn gap_over_max_clamps_and_reports_unobserved() {
        let r = integrate_memory((0, 10), (20_000_000_000, 10), GAP);
        assert_eq!(r.byte_ns, ByteNs(10 * u128::from(GAP)));
        assert_eq!(r.unobserved_ns, 5_000_000_000);
    }

    #[test]
    fn zero_length_interval_is_zero() {
        let r = integrate_memory((500, 10), (500, 999), GAP);
        assert_eq!(r, MemoryIntegration::default());
    }

    #[test]
    fn backwards_interval_is_zero() {
        let r = integrate_memory((500, 10), (499, 999), GAP);
        assert_eq!(r, MemoryIntegration::default());
    }

    #[test]
    fn zero_max_gap_marks_everything_unobserved() {
        let r = integrate_memory((0, 100), (1_000_000_000, 100), 0);
        assert_eq!(r.byte_ns, ByteNs(0));
        assert_eq!(r.unobserved_ns, 1_000_000_000);
    }

    #[test]
    fn odd_sum_rounds_down_floor() {
        // (1 + 2) * 1 ns / 2 = 1 byte-ns (floor of 1.5)
        let r = integrate_memory((0, 1), (1, 2), GAP);
        assert_eq!(r.byte_ns, ByteNs(1));
    }

    #[test]
    fn u64_max_bytes_and_gap_do_not_overflow() {
        let r = integrate_memory((0, u64::MAX), (GAP, u64::MAX), GAP);
        let expected = u128::from(u64::MAX) * u128::from(GAP);
        assert_eq!(r.byte_ns, ByteNs(expected));
        assert_eq!(r.unobserved_ns, 0);
    }

    #[test]
    fn conversion_helpers() {
        assert_eq!(ByteNs(1_500_000).to_byte_ms(), crate::types::ByteMs(1));
        assert_eq!(crate::types::ByteMs(2_500).to_byte_seconds(), 2);
    }
}
