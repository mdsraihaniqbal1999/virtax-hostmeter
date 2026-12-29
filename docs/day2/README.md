# Day 2 — implementation and live-run logs

Raw output captured from live runs on `virtax-worker` after the Day 1 probes settled the
design. The derived proof numbers are summarised in [`../results.md`](../results.md) and the
C7 reports under [`../results/`](../results/).

| Log | Gate / milestone | What it records |
|---|---|---|
| [`c3-live.txt`](./c3-live.txt) | C3 / G3 | Agent ticks, atomic `state.json` (epoch/seq), unreachable-collector spooling, restart resume, replay of old-epoch spooled lines (`state_lost=true`), spool drain and clean shutdown. |
| [`c4-c6-live.txt`](./c4-c6-live.txt) | C4 / C6 | Collector with bearer-token auth (`healthz` 200, no-token 401, unknown machine 404), 31 agent samples across 3 machines, HTTP replay of 5 stored samples ×5 rejected as duplicates with unchanged usage, SQLite ledger integrity, and the live dedupe-off negative control doubling totals. |
| [`c5-live.txt`](./c5-live.txt) | C5 / G5 | 10 live hibernate/wake rounds at the default 5 s tick: `running_ms` flat while hibernated, `hibernated_ms` +~10 s/round, zero CPU/net/memory delta while hibernated, bounded wake/poll latencies, exact time conservation. |
| [`c8-live-usage.txt`](./c8-live-usage.txt) | C6 / G6 / C8 | Fresh default-5 s run: usage before and after a 4 s CPU + 8 MiB M1→M2 load, showing identical values from human CLI, `--json` and the HTTP usage API. |

These logs are the raw primary evidence used for the rendered screenshots
[`06-c3-agent-running.png`](../screenshots/06-c3-agent-running.png),
[`08-c6-live-usage.png`](../screenshots/08-c6-live-usage.png),
[`09-c6-usage-json.png`](../screenshots/09-c6-usage-json.png) and
[`10-c5-hibernate-wake.png`](../screenshots/10-c5-hibernate-wake.png).
