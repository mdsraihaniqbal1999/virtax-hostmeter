# Pre-declared tolerances (committed 29 Dec 2026, before C7 runs)

These thresholds are fixed before the C7 torture and known-load measurements.
They are not adjusted after seeing results; any miss is reported as a failure.

- CPU: within 1% of reference + ≤ 5 s tail per crash/hibernate event.
- Network: within 1% of reference + ≤ 5 s of reference-rate bytes per event.
- Memory integral: within 2% of reference byte-seconds; gaps clamped, never extrapolated.
- State: transitions within measured event/poll latency (target ≤ 5 s; record actual).
- Loss accounting: every gap/crash event has a losses row with max_lost_ms ≤ 5 s per event (or recorded unobserved window).
- Negative control: with dedupe disabled + ≥1 replay, totals must strictly exceed deduped totals (test must FAIL).
