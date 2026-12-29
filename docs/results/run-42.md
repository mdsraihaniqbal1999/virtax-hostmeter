# Torture run — seed 42

- **Verdict:** **PASS**
- Machine: `mch_9eb5857f020203808e05`
- Cycles: 50
- Duration: 129.4 s (2026-12-29T05:50:59Z → 2026-12-29T05:53:08Z)
- Collector: `http://127.0.0.1:19093`
- Reference: independent 200 ms meter, no core/agent code, no dedupe/spool

## Actions executed

| Action | Count |
|---|---:|
| fork | 2 |
| hibernate | 4 |
| kill_agent | 4 |
| load | 8 |
| replay | 8 |
| restart_collector | 9 |
| wait | 15 |

Injected events: 4 agent SIGKILL+restarts, 9 collector SIGKILL+restarts, 8 state transitions, 8 replay batches (80 duplicate deliveries).

## Reference vs meter (baseline → final)

| Metric | Meter delta | Reference delta | Abs diff | Allowed | Pass |
|---|---:|---:|---:|---:|---|
| cpu | 5590000000 | 5100000000 | "490000000" | "4208124558" | ✅ |
| net_rx | 3094 | 3094 | "0" | "2551" | ✅ |
| net_tx | 403556 | 403556 | "0" | "332982" | ✅ |
| memory_byte_seconds | 1340442886 | 1333469189 | "6973697" | "26669383" | ✅ |

## Checks

| Check | Pass | Detail |
|---|---|---|
| I1 totals monotonic non-decreasing | ✅ | all checkpoint snapshots monotonic |
| I3 API totals equal delta ledger | ✅ | every checkpoint matched SQLite SUM(deltas) |
| I4 state time conservation exact | ✅ | running+hib+unobserved == covered wall time at every checkpoint |
| state transitions match timeline within poll bound | ✅ | state changes=8 max observed poll=432 ms bound=5000 ms |
| every loss row bounded <= 5 s | ✅ | all losses.max_lost_ms <= 5000 |
| loss ownership / expected loss kinds present | ✅ | agent_kills=4 state_changes=8 losses=3 losses_owned=true hibernate_gap_present=true |
| no unexplained anomalies (wake-race rises must resolve to running within poll bound) | ✅ | anomalies=[Object {"count": Number(4), "kind": String("counter_rose_while_hibernated")}, Object {"count": Number(8), "kind": String("generation_changed")}] unexplained_hibernated_rises=0 |
| I5 fork child starts empty and accrues independently | ✅ | 2 fork observations passed |
| replay/dedupe zero effect on accepted usage | ✅ | 8 batches / 80 duplicate deliveries, all duplicate |
| reference CPU within 1% + 5s tail per event | ✅ | meter=5590000000 ref=5100000000 diff=490000000 allowed=4208124558 (events=21, elapsed_ms=128815) |
| reference net RX within 1% + 5s tail per event | ✅ | meter=3094 ref=3094 diff=0 allowed=2551 |
| reference net TX within 1% + 5s tail per event | ✅ | meter=403556 ref=403556 diff=0 allowed=332982 |
| reference memory integral within 2% | ✅ | meter=1340442886 B*s ref=1333469189 B*s diff=6973697 allowed=26669383 |
| SQLite integrity_check ok | ✅ | ok |

## Loss ledger excerpt

| Reason | Count | Max bound ms | Sum bound ms |
|---|---:|---:|---:|
| hibernate_gap | 8 | 250 | 1931 |
| lost_agent_state | 16 | 753 | 9344 |
| state_transition_latency | 8 | 250 | 1931 |

## Anomalies

`counter_rose_while_hibernated=4, generation_changed=8`

## Fork isolation evidence

- child `mch_da9887c74dae380f2c31`: first cpu=140000000 ns, running=0 ms, mem=0 B*s, samples=1; after running=761 ms, mem=7433012 B*s
- child `mch_27bba86667ff8b933635`: first cpu=180000000 ns, running=0 ms, mem=0 B*s, samples=1; after running=998 ms, mem=10269509 B*s

## Transition latency

- Max observed poll latency: **432 ms** (bound 5000 ms)
- Recorded transitions: `[["hibernate",397],["wake",418],["hibernate",274],["wake",346],["hibernate",432],["wake",401],["hibernate",370],["wake",374]]`

## Raw paths

- Collector DB: `/home/ubuntu/vm-run/live-c7/meter.db`
- Reference output: `/home/ubuntu/vm-run/live-c7/refmeter.json`
- JSON report: `/home/ubuntu/virtax-meter/docs/results/run-42.json`

