# Screenshot index and capture checklist

Curated, committed evidence screenshots for **virtax-meter**. Raw text logs live in `docs/day1/` and `docs/results/`; screenshots are the human-readable companion for the README, video, and judges.

## Capture rules

1. Put the command and its decisive output in the same frame. Use a large readable terminal font and crop unrelated windows.
2. Capture on the laptop with:
   ```bash
   screencapture -i docs/screenshots/<name>.png
   ```
   (or `Cmd+Shift+4` and move the file into `docs/screenshots/`).
3. Save raw text evidence first (`docs/day1/…`, `docs/results/…`); the screenshot mirrors it.
4. **Redact before committing:** no API keys, bearer tokens, `.virtax-state` contents, `VIRTAX_API_KEY`, SSH private keys, or unrelated personal data. Retake or blur in Preview if any appear.
5. Add the final file, gate, command shown, and caption to the table below before committing.
6. Link README images with relative paths, e.g. `![Live usage](docs/screenshots/08-c6-live-usage.png)`.

## Planned screenshots

Status: `[ ]` = not captured yet. Mark `[x]` only after the file exists, is redacted, and is indexed below.

| Done | File | Gate | What the screenshot must show |
|---|---|---|---|
| [ ] | `00-g0-vx-node-list.png` | G0 | `vx node list`: `ctl-0`; `worker-0` serving/included/alive; `ingress-0` alive; same build |
| [ ] | `01-g0-install-up.png` | G0 | `Virtax <version> is up!` and worker/DKMS success (redact secrets) — optional |
| [ ] | `02-c0-tests-green.png` | C0/C1 | `./scripts/dev-check.sh` passing (fmt, clippy, tests) — recommended |
| [ ] | `03-c1-core-properties.png` | G1 | `cargo test -p meter-core --release` unit + property tests green — recommended |
| [ ] | `04-c2-day1-probe.png` | G2 | `probe.sh` / process + tap mapping output: PIDs, cmdline, tap names, ifindex, rx/tx counters |
| [ ] | `05-c2-known-bytes.png` | G2 | Before/after tap counters for 32 MiB M1→M2 transfer, showing delta and rx/tx direction |
| [ ] | `06-c3-agent-running.png` | G3 | Agent log ticks + `state.json` (`epoch`, `seq`) and spool draining — recommended |
| [ ] | `07-c4-dedupe-tests.png` | G4 | Retry-storm/concurrency tests passing; optional `--unsafe-disable-dedupe` warning — recommended |
| [ ] | `08-c6-live-usage.png` | G6 | `virtax-meter usage "$M1"` with nonzero CPU/memory/net/running values |
| [ ] | `09-c6-usage-json.png` | G6 | `usage --json` or `curl .../usage \| jq` matching the plain output |
| [ ] | `10-c5-hibernate-wake.png` | G5 | Usage before/during/after hibernate: `hibernated_ms` rises, `running_ms` flat, CPU/net flat, no bogus wake delta |
| [ ] | `11-c7-fork-isolation.png` | G7 | Parent vs child usage: child starts at zero and accrues own totals; parent keeps its totals; PSS split if measured |
| [ ] | `12-c7-tamper.png` | G7 | Guest-root `tamper.sh` output + host `usage`/refmeter matching before/after |
| [ ] | `13-c7-torture-pass.png` | G7 | 50-cycle torture summary: seed, cycles, PASS, max errors; reference agreement |
| [ ] | `14-c7-negctl-fail.png` | G7 | Dedupe-off negative control visibly fails by double count with nonzero difference |
| [ ] | `15-g8-clean-replay.png` | G8 | `./scripts/quickstart.sh` from clean server copy with two `usage` reads and rising totals |
| [ ] | `16-g8-repo-public.png` | G8 | Public GitHub repo page with README rendered and results/screenshot links visible |
| [ ] | `17-g8-submission-confirmation.png` | G8 | Submission confirmation with project/URL (redact personal data if needed) |
| [ ] | `18-g8-video-thumbnail.png` | G8 | Uploaded ≤3 min video page/title — optional |

## Captured screenshots (fill as you go)

| File | Gate | Command shown | Caption |
|---|---|---|---|
| _pending_ | | | |

## Raw text evidence cross-reference

- `docs/day1/probe.txt`, `docs/day1/counters.txt`, `docs/day1/sdk-events.log` — day-one probe evidence.
- `docs/results/hibernate-wake.log` — hibernate/wake rounds.
- `docs/results/tamper-<seed>.log` — guest-root tamper test.
- `docs/results/run-<seed>.json` / `run-<seed>.md` — positive torture run.
- `docs/results/negctl-<seed>.json` — dedupe-off negative control.
- `docs/results/ref-<seed>.json` — independent 200 ms reference meter.
