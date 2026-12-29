# Measured results

Recorded from live runs on the virtax worker (x86-64 GCP VM, kernel `7.0.0-1022-gcp`, virtax `0.1.25`) on **29 Dec 2026 UTC**. Tolerances were fixed and committed **before** the runs in [`docs/results/tolerances.md`](./results/tolerances.md) (`8c890fc`) and were not changed afterwards. Every number below is copied from the recorded reports in [`docs/results/`](./results/); raw JSON and logs are committed alongside this page.

## Stack under test

- **C7 torture / known-load:** agent `--interval 250ms`; collector `--sample-interval-ms 250 --max-gap-ms 750`; independent reference meter `virtax-meter-ref` sampling every 200 ms as host root (own `/proc` and `/sys` parsers, no `meter-core`/agent counting code, no dedupe/spool, atomic JSON output).
- **C5 hibernate/wake:** default 5 s agent/sample interval, collector dedupe on.
- **Machine under test:** M1 `mch_9eb5857f020203808e05` (`meter-m1`, `10.64.0.2`, 1 vCPU / 1 GiB). Network peer: M2 `mch_699f7dc83a80252c3bf8` (`meter-m2`, `10.64.0.3`).
- **Comparison method:** each observer’s cumulative totals are differenced against its own baseline taken when its stream started (meter and reference baseline timestamps differ slightly). Allowed tail bounds are per injected crash/hibernate event as pre-declared.

## Summary

| Test | Expected / reference | Measured meter | Error | Result | Evidence |
|---|---|---|---|---|---|
| CPU burn, 60 s wall loop | Guest `/proc/stat` busy 53,310,000,000 ns (88.85% of 60 s wall due to vCPU steal); reference 53,680,000,000 ns | 53,680,000,000 ns | **0.000%** vs reference; 0.694% vs guest busy time (nominal 60 s wall differs 10.533% because the host only gave the guest 53.31 s CPU) | ✅ ≤1% ref | [`known-load.md`](./results/known-load.md), [`known-load.json`](./results/known-load.json) |
| Network payload, 64 MiB M1→M2 | Payload 67,108,864 B; reference TX 67,205,100 B (payload + 96,236 B framing, +0.143%) | 67,205,100 B TX | **0.000%** vs reference; includes payload + 0.143% framing | ✅ ≤1% ref | [`known-load.md`](./results/known-load.md) |
| Memory integral, 256 MiB tmpfs held 60 s | Reference 19,511,404,642 B·s | 19,491,375,790 B·s | **0.103%** of reference (diff 20,028,852 B·s; allowed 2% = 390,228,092) | ✅ ≤2% ref | [`known-load.md`](./results/known-load.md) |
| Hibernate + wake ×10 (C5 live) | Counters flat while hibernated, state times correct, transitions within poll latency | 10/10 rounds: while hibernated running +0 ms, CPU/net/memory +0; `hibernated_ms` +10,001–10,005 ms/round; wake first reading CPU 110–190 ms, net 0 B; final M1 running 115,122 ms, hibernated 150,128 ms, unobserved 0 ms at every snapshot | Poll latency: hibernate 1,672–4,043 ms, wake 4,736–4,783 ms; 20 `state_transition_latency` + 20 `hibernate_gap` rows all ≤5 s | ✅ | [`docs/day2/c5-live.txt`](./day2/c5-live.txt) |
| Fork isolation (seed-42 run) | Child starts at zero; parent keeps its totals; child accrues only its own | 2/2 fork observations: each child’s first sample had `running_ms=0`, `memory_byte_seconds=0`; children then accrued independently (average PSS ≈9.77 MB and 10.29 MB) while parent totals continued | No parent totals copied; parent unaffected | ✅ | [`run-42.md`](./results/run-42.md), [`run-42.json`](./results/run-42.json) |
| Agent SIGKILL + restart ×10 | No double count; every loss row ≤5 s | 10 kills/restarts; restart 526–533 ms; 44 `lost_agent_state` rows (11 lost-state ticks × 4 readings, including the fresh start) max bound 541 ms; duplicate keys 0; SQLite `integrity_check` ok; cumulative totals monotonic | 0 duplicate keys; max loss 541 ms ≤5 s | ✅ | [`known-load.md`](./results/known-load.md), [`run-42.md`](./results/run-42.md) |
| Retry storm / duplicate samples | 1× vs 5× delivery gives identical totals | Test stream of 100 samples delivered 1× vs 5× (500 deliveries, 400 duplicates): all 400 replays `duplicate`, every usage field identical. C7 run: 8 replay batches / 80 duplicate deliveries all `duplicate`, usage unchanged | Zero double count | ✅ | [`crates/collector/tests/retry_storm.rs`](../crates/collector/tests/retry_storm.rs), [`run-42.md`](./results/run-42.md) |
| Dedupe off (negative control) | **Must FAIL** by double count | Verdict **FAIL** as designed: 20 stored samples replayed 10× = 200/200 accepted; CPU +247,100,000,000 ns, net RX +373,580 B, net TX +50,403,280 B, memory +1,103,782,362 B·s | Protection proven real: dedupe-off totals strictly exceed deduped totals | ✅ negative control | [`negctl-42.md`](./results/negctl-42.md), [`negctl-42.json`](./results/negctl-42.json) |
| Root-in-guest tamper | Host meter totals still match reference while guest root tampers | Same window: CPU 22,330,000,000 ns both (diff 0); net RX 31,576 B both; net TX 4,033,820 B both; memory 614,718,314 vs 618,872,811 B·s (diff 4,154,497 B·s) | CPU/net **0** diff; memory **0.67%** (allowed 12,377,456 B·s) | ✅ | [`tamper-42.log`](./results/tamper-42.log), [`tamper-42.json`](./results/tamper-42.json) |
| Random torture, 50 cycles, seed 42 | Pass within pre-declared reference + loss bounds | **PASS** in 129.4 s: 4 agent kills, 9 collector restarts, 4 hibernate + 4 wake, 2 forks, 8 load actions, 8 replay batches (80 duplicates); all 14 checks pass; reference deltas: CPU 5.590 s vs 5.100 s (diff 0.490 s ≤ allowed 4.208 s), net RX 3,094 vs 3,094 (diff 0), net TX 403,556 vs 403,556 (diff 0), memory 1,340,442,886 vs 1,333,469,189 B·s (diff 0.52% ≤ 2%) | Max state poll 432 ms ≤5 s; max loss 753 ms ≤5 s; 4 wake-race rises resolved to Running, 0 unexplained; SQLite ok | ✅ | [`run-42.md`](./results/run-42.md), [`run-42.json`](./results/run-42.json), [`ref-42.json`](./results/ref-42.json) |

## C7 known-load detail

Run: `2026-12-29 05:59:29 UTC → 06:01:46 UTC`, verdict **PASS** (`docs/results/known-load.{json,md,log}`).

| Test | Expected | Reference | Meter | Error |
|---|---:|---:|---:|---:|
| CPU 60 s wall busy loop | 60,000,000,000 ns wall; guest `/proc/stat` busy 53,310,000,000 ns | 53,680,000,000 ns | 53,680,000,000 ns | 0.000% vs ref; 0.694% vs guest busy; 10.533% vs nominal wall (vCPU steal) |
| Network 64 MiB M1→M2 | 67,108,864 B payload | 67,205,100 B TX (67,205,100 − payload = 96,236 B framing, +0.143%) | 67,205,100 B TX; RX ACK 31,952 B (both) | 0.000% vs ref TX |
| Memory 256 MiB tmpfs held 60 s | 60 s hold after allocation, then release | 19,511,404,642 B·s | 19,491,375,790 B·s | 0.103% (allowed 390,228,092 B·s) |
| Agent kill/restart ×10 | 10 crashes, no double count, losses ≤5 s | — | restart 526–533 ms; max loss 541 ms; duplicate keys 0; monotonic; SQLite ok | 44 row-level `lost_agent_state` notes (11 lost samples × 4 readings) |

The CPU result is reported two ways on purpose: the host was under GCP vCPU steal, so a 60 s **wall** busy loop delivered only 53.31 s of guest CPU according to the guest’s own `/proc/stat`. Meter and independent reference agreed exactly on the 53.68 s of host VMM CPU time (including normal VMM overhead) and agreed with guest busy time within 0.694%. Thresholds are fixed in `docs/results/tolerances.md`; nothing was relaxed after observing the steal.

## C7 torture detail (seed 42, 50 cycles)

Run: `2026-12-29 05:50:59Z → 05:53:08Z`, duration `129,354 ms`, verdict **PASS** (`docs/results/run-42.{json,md}`; independent reference final snapshot `docs/results/ref-42.json`, 618 ticks at 200 ms).

- **Actions:** fork 2, hibernate 4, kill_agent 4, load 8, replay 8, restart_collector 9, wait 15.
- **Injected events:** 4 agent SIGKILL+restarts, 9 collector SIGKILL+restarts, 8 state transitions, 8 replay batches (80 duplicate deliveries), 499 accepted samples.
- **Pre-declared tolerance checks:**

| Metric | Meter delta | Reference delta | Abs diff | Allowed | Pass |
|---|---:|---:|---:|---:|---|
| CPU | 5,590,000,000 ns | 5,100,000,000 ns | 490,000,000 ns | 4,208,124,558 ns (1% ref + 5 s tail × 21 events) | ✅ |
| Net RX | 3,094 B | 3,094 B | 0 B | 2,551 B | ✅ |
| Net TX | 403,556 B | 403,556 B | 0 B | 332,982 B | ✅ |
| Memory integral | 1,340,442,886 B·s | 1,333,469,189 B·s | 6,973,697 B·s (0.52%) | 26,669,383 B·s (2%) | ✅ |

- **Other checks (all pass):** I1 totals monotonic; I3 API totals equal SQLite `SUM(deltas)` at every checkpoint; I4 state-time conservation exact; 8 state transitions matched timeline with max observed poll **432 ms** ≤ 5,000 ms; all loss rows ≤5 s; expected loss kinds present and owned; I5 fork children started empty and accrued only their own usage (2/2); replay/dedupe had zero effect; SQLite `integrity_check` ok.
- **Loss ledger:** `hibernate_gap` ×8 max 250 ms (sum 1,931 ms), `lost_agent_state` ×16 max 753 ms (sum 9,344 ms), `state_transition_latency` ×8 max 250 ms (sum 1,931 ms). Maximum row **753 ms**, well under 5,000 ms.
- **Anomalies:** 4 × `counter_rose_while_hibernated` (wake race: new VMM PID/tap visible before `vx machine list` reported running) all followed by a `running` state event within the poll bound; 8 × `generation_changed`; **0** unexplained rises.
- **Fork isolation:** child `mch_da9887c74dae380f2c31` first sample CPU 140 ms, running 0 ms, memory 0 B·s; later 5 samples, running 761 ms, memory 7,433,012 B·s. Child `mch_27bba86667ff8b933635` first sample CPU 180 ms, running 0 ms, memory 0 B·s; later 5 samples, running 998 ms, memory 10,269,509 B·s. Parent totals kept growing independently in both observations.

## Negative control (dedupe disabled)

Run seed 42 against a fresh collector with `--unsafe-disable-dedupe` (`docs/results/negctl-42.{json,md}`):

| Field | Before | After | Difference |
|---|---:|---:|---:|
| `cpu_ns` | 2,010,000,000 | 249,110,000,000 | **+247,100,000,000** |
| `net_rx_bytes` | 5,782 | 379,362 | **+373,580** |
| `net_tx_bytes` | 1,006,508 | 51,409,788 | **+50,403,280** |
| `memory_byte_seconds` | 120,834,601 | 1,224,616,963 | **+1,103,782,362** |

20 stored raw samples were replayed across 10 cycles (200 deliveries); all 200 were `accepted`. Verdict is **FAIL / `double_count_detected_as_designed`**, which is the required negative-control outcome. With dedupe on, the same kind of replay produced zero usage change (see retry-storm and torture checks).

## Root-in-guest tamper

Run while a 25 s CPU burn plus 20 × 200 KB paced network payloads were active (`docs/results/tamper-42.{log,json}`). As guest root (`uid=0`), `scripts/tamper.sh` spawned a decoy `/tmp/virtax-vmm`, attempted to overwrite `/proc/stat` and the guest NIC sysfs counter (both blocked), wrote fake counter files, and removed guest temp/log files. Host totals kept matching the independent reference over the load window:

| Metric | Meter delta | Reference delta | Abs diff | Allowed | Pass |
|---|---:|---:|---:|---:|---|
| CPU | 22,330,000,000 ns | 22,330,000,000 ns | 0 | 223,300,000 | ✅ |
| Net RX | 31,576 B | 31,576 B | 0 | 315 | ✅ |
| Net TX | 4,033,820 B | 4,033,820 B | 0 | 40,338 | ✅ |
| Memory integral | 614,718,314 B·s | 618,872,811 B·s | 4,154,497 B·s (0.67%) | 12,377,456 | ✅ |

## Notes on semantics observed during the runs

- **Memory across an agent crash:** a `state_lost` sample still has valid memory-gauge endpoints. When both the previous and current observed states are `Running`, the clamped trapezoid is integrated across this short crash gap while CPU/net counters rebaseline with zero delta. Hibernate/unknown transitions remain unintegrated and emit bounded `hibernate_gap`/`memory_gap` rows. This keeps the memory integral within tolerance without ever extrapolating past `max_gap`.
- **Wake race:** during wake, a new VMM PID/tap can be visible briefly before `vx machine list` reports `running`. The ledger counts the real counter rise and records `counter_rose_while_hibernated`; the torture check accepts it only when a `running` state event follows within the poll bound, and still fails on unexplained rises.
- **Loss bounds depend on the configured interval:** the collector’s `--sample-interval-ms` and `--max-gap-ms` are passed by `scripts/torture.sh` to match the C7 250 ms agent tick (250 ms / 750 ms). With default 5 s settings, loss bounds are correspondingly up to 5 s.

## Known proof scope and limits

- **The measured C7 proof ran at a 250 ms agent tick / 750 ms `max_gap` (collector), against a 200 ms reference meter.** The default 5 s tick was validated separately by the 10-round C5 hibernate/wake run (`docs/day2/c5-live.txt`) and the C8 clean-replay smoke load, but the 50-cycle seed-42 torture was not repeated at 5 s, and no independent 1 GiB network transfer was run (the known payload test used 64 MiB).
- **Long agent outages are recorded as lost, not recovered.** The C7 torture and known-load injected sub-second agent crashes (max loss row 541 ms known-load / 753 ms torture). After an unclean agent stop the collector rebaselines existing CPU/network counters to zero delta and records the full unobserved window in a `lost_agent_state` loss row (bound = interval + unobserved window); memory uses the `state_lost` trapezoid only for `Running → Running` gaps clamped at `max_gap`, and everything past `max_gap` is unobserved. A multi-minute outage was not part of the measured proof; the expected behavior is documented loss, not silent extrapolation.
- **Memory across short `state_lost` gaps is an estimate.** The `Running → Running` gap integration was added after the first C7 implementation missed the pre-declared 2% memory tolerance; the change was disclosed before the final seed-42 run, and the result (0.52% error) is reported against the unchanged pre-declared threshold (`tolerances.md`).
- **0.000% vs the reference is a consistency check, not independent truth for CPU/network.** Meter and reference both parse the same host `/proc/<pid>/stat` and tap sysfs counters, so their 0.000% difference proves the aggregation/dedupe pipeline is faithful; the independent guest `/proc/stat` CPU check (0.694%) and known 64 MiB payload (0.143% framing overhead) are the ground-truth cross-checks.

## Reproduce

```bash
# On the worker host after source ~/virtax-one/env.sh
./scripts/known_load.sh
./scripts/torture.sh --cycles 50 --seed 42
```

`scripts/torture.sh` cleans stale run directories, starts a fresh collector + agent + root reference meter, runs the positive torture driver, the dedupe-off negative control, and the root-in-guest tamper test, and writes the reports into `docs/results/`.
