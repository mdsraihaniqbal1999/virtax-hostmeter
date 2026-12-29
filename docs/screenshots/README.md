# Screenshot index

> **All-in-one sequential walkthrough:** [`virtax-meter-screenshots-walkthrough.pdf`](./virtax-meter-screenshots-walkthrough.pdf) embeds all 16 captured screenshots in order (one per page) with gate, explanation, raw log and video-use note. Text version: [`WALKTHROUGH.md`](./WALKTHROUGH.md).

Curated, committed evidence screenshots for **virtax-meter**. Raw text logs live in `docs/day1/`, `docs/day2/` and `docs/results/`; screenshots are the human-readable companion for the README, video, and judges.

## Capture rules

1. Put the command and its decisive output in the same frame.
2. Raw text evidence is saved first (`docs/day1/…`, `docs/results/…`); every terminal screenshot below is **rendered from the recorded command output** in those raw logs (or from a fresh run whose full output is committed) with headless Chrome, so the exact numbers can be checked against the text. The text logs remain the primary evidence.
3. **Redacted before committing:** no API keys, bearer tokens, `.virtax-state` contents, `VIRTAX_API_KEY`, SSH private keys, or unrelated personal data. The terminal renders show only the fields needed to verify each gate.
4. Files are indexed here and linked from README before committing.
5. Repository page screenshot `16-g8-repo-public.png` is a direct headless Chrome capture of the public GitHub page after the C8 push. Submission confirmation `17-g8-submission-confirmation.png` is captured after the real hand-in.

## Required screenshots

Required screenshots captured so far are indexed below; only the hand-in confirmation (`17`) remains pending submission:

| Done | File | Gate | Caption |
|---|---|---|---|
| [x] | [`00-g0-vx-node-list.png`](./00-g0-vx-node-list.png) | G0 | `vx node list` on the single node: `ctl-0`, `ingress-0`, `worker-0` serving/included/alive, same build. Raw: `docs/day1/g0-vx-node-list.txt`. |
| [x] | [`04-c2-day1-probe.png`](./04-c2-day1-probe.png) | G2 | Host-side probe: VMM PIDs and cmdline, tun `fdinfo` → tap name, tap sysfs counters, spares with no tun fd skipped. Raw: `docs/day1/probe.txt`. |
| [x] | [`05-c2-known-bytes.png`](./05-c2-known-bytes.png) | G2 | Known 100,000-byte TCP transfer M1→M2: before/after tap counters and direction proof (`machine_rx = tap.tx`, `machine_tx = tap.rx`). Raw: `docs/day1/measurements.txt`. |
| [x] | [`08-c6-live-usage.png`](./08-c6-live-usage.png) | G6 | Fresh 5 s default live run after 4 s CPU + 8 MiB M1→M2 load: `virtax-meter usage <M1>` shows nonzero CPU, memory, network, running time. Raw: `docs/day2/c8-live-usage.txt`. |
| [x] | [`09-c6-usage-json.png`](./09-c6-usage-json.png) | G6 | `usage --json` and the direct HTTP `/machines/{id}/usage` response match the plain CLI values. Raw: `docs/day2/c8-live-usage.txt`. |
| [x] | [`10-c5-hibernate-wake.png`](./10-c5-hibernate-wake.png) | G5 | 10 live hibernate/wake rounds at default 5 s: `running_ms` flat while hibernated, `hibernated_ms` +10 s/round, CPU/net/memory flat, wake first reading small, state conservation exact. Raw: `docs/day2/c5-live.txt`. |
| [x] | [`11-c7-fork-isolation.png`](./11-c7-fork-isolation.png) | G7 | Two fork observations (capture → point ready → disk copy → create `--point`): children start with running 0 ms / memory 0 B·s and accrue only their own usage while the parent continues. Raw: `docs/results/run-42.md`, `run-42.json`. |
| [x] | [`12-c7-tamper.png`](./12-c7-tamper.png) | G7 | Root inside guest runs `scripts/tamper.sh` (decoy VMM, `/proc/stat` and sysfs writes blocked); host meter vs independent reference: CPU/net diff 0, memory 0.67% ≤ 2%. Raw: `docs/results/tamper-42.log`, `tamper-42.json`. |
| [x] | [`13-c7-torture-pass.png`](./13-c7-torture-pass.png) | G7 | Seed-42 50-cycle torture PASS in 129.4 s, 14/14 checks: meter vs 200 ms reference CPU Δ0.49 s ≤ 4.208 s, RX/TX Δ0, memory 0.52% ≤ 2%, max loss 753 ms, 4 wake races resolved. Raw: `docs/results/run-42.md`, `run-42.json`, `ref-42.json`. |
| [x] | [`14-c7-negctl-fail.png`](./14-c7-negctl-fail.png) | G7 | Dedupe-off negative control visibly **FAILS** by double count: 20 samples replayed 10× = 200 accepted; CPU +247.1 s, RX +373,580 B, TX +50,403,280 B, memory +1,103,782,362 B·s. Raw: `docs/results/negctl-42.md`, `negctl-42.json`. |
| [x] | [`15-g8-clean-replay.png`](./15-g8-clean-replay.png) | G8 | `./scripts/quickstart.sh` from a clean server copy (`~/vm-replay`, no `target/`, `.git`, DB, run dir or `docs/results`): release build, disposable lab, usage before→after load CPU 50 ms→4.11 s, TX 70 B→8.42 MB, running 10.0 s→25.0 s, samples 3→6, `QUICKSTART PASS`, cleanup. Raw: `docs/results/quickstart-clean.log`. |
| [x] | [`16-g8-repo-public.png`](./16-g8-repo-public.png) | G8 | Public GitHub repo page (Public badge, README headline/results, file tree, release with the 2:45 animated video) captured from the live public repo. |
| [ ] | `17-g8-submission-confirmation.png` | G8 | Hand-in confirmation from `https://virtax.dev/hackathon/submit/` showing the entry is in. Personal email redacted/not shown. |

## Optional / recommended screenshots

| Done | File | Gate | Caption |
|---|---|---|---|
| [ ] | `01-g0-install-up.png` | G0 | `Virtax <version> is up!` install output. Not captured; install/host checks are in `docs/day1/g0-host-checks.txt`. |
| [x] | [`02-c0-tests-green.png`](./02-c0-tests-green.png) | C0/C1 | `./scripts/dev-check.sh`: fmt clean, clippy `-D warnings` clean, workspace tests 141 passed / 0 failed. |
| [x] | [`03-c1-core-properties.png`](./03-c1-core-properties.png) | G1 | `cargo test -p meter-core --release --features proptest`: 53 unit + 8 property tests green. |
| [x] | [`06-c3-agent-running.png`](./06-c3-agent-running.png) | G3 | Agent ticks, `state.json` epoch/sequence, spool draining and clean resume after restart. Raw: `docs/day2/c3-live.txt`. |
| [x] | [`07-c4-dedupe-tests.png`](./07-c4-dedupe-tests.png) | G4 | Concurrency and retry-storm tests passing; `--unsafe-disable-dedupe` test-only warning. |
| [ ] | `18-g8-video-thumbnail.png` | G8 | Uploaded video page/thumbnail. Optional; video link is in README and `docs/results/video.md`. |

## Raw text evidence cross-reference

- `docs/day1/g0-vx-node-list.txt` — single-node cluster check.
- `docs/day1/probe.txt`, `docs/day1/measurements.txt` — day-one probe, mapping and known-byte direction evidence.
- `docs/day2/c3-live.txt` — agent ticks, spool and restart replay.
- `docs/day2/c5-live.txt` — 10 hibernate/wake rounds at default 5 s.
- `docs/day2/c8-live-usage.txt` — fresh C6 live usage, JSON and HTTP agreement.
- `docs/results/run-42.json` / `run-42.md` — positive 50-cycle torture run and reference deltas.
- `docs/results/negctl-42.json` / `negctl-42.md` — dedupe-off negative control.
- `docs/results/tamper-42.log` / `tamper-42.json` — root-in-guest tamper test.
- `docs/results/known-load.json` / `known-load.md` — independent CPU/network/memory known-load checks and 10× agent kills.
- `docs/results/quickstart-clean.log` — full clean-checkout quickstart replay output.
- `docs/results/tolerances.md` — pre-declared tolerances fixed before the runs.
