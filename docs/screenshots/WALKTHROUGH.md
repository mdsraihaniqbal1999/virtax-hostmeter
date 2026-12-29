# Screenshot walkthrough — what each image is, in order
This file walks through the committed evidence screenshots in numeric/sequential order. Each screenshot is rendered from the real recorded command output in the raw log named underneath it (raw text logs remain the primary evidence). The same content is available as a single PDF with all images embedded: [`virtax-meter-screenshots-walkthrough.pdf`](./virtax-meter-screenshots-walkthrough.pdf).
**Coverage:** 16 captured images below. Optional `01-g0-install-up.png` and `18-g8-video-thumbnail.png` were not captured; `17-g8-submission-confirmation.png` is added after the hackathon hand-in is confirmed.
| Step | File | Gate | What it shows |
|---:|---|---|---|
| 1 | `00-g0-vx-node-list.png` | G0 | Single-node virtax cluster is up |
| 2 | `02-c0-tests-green.png` | C0/C1 | Workspace checks green: fmt, clippy, tests |
| 3 | `03-c1-core-properties.png` | C1 | Counting core: unit + property tests in release |
| 4 | `04-c2-day1-probe.png` | G2 | Day-one host probe: map VMM processes and taps to machines |
| 5 | `05-c2-known-bytes.png` | G2 | Known 100,000-byte transfer proves network direction |
| 6 | `06-c3-agent-running.png` | C3 | Agent ticks, spool, crash replay and clean resume |
| 7 | `07-c4-dedupe-tests.png` | C4 | Retry storm, concurrent senders and duplicate protection |
| 8 | `08-c6-live-usage.png` | G6 | Live usage: CPU, memory, network and running time after load |
| 9 | `09-c6-usage-json.png` | G6 | `usage --json` and the HTTP API return identical numbers |
| 10 | `10-c5-hibernate-wake.png` | G5 | Hibernate / wake: 10 live rounds at the default 5 s tick |
| 11 | `11-c7-fork-isolation.png` | G7 | Fork isolation: child starts at zero, parent keeps its totals |
| 12 | `12-c7-tamper.png` | G7 | Root inside the guest cannot corrupt host-side totals |
| 13 | `13-c7-torture-pass.png` | G7 | 50-cycle seed-42 torture PASS vs independent 200 ms reference |
| 14 | `14-c7-negctl-fail.png` | G7 | Dedupe-off negative control FAILS by double count (as designed) |
| 15 | `15-g8-clean-replay.png` | G8 | Clean-checkout replay: one-command quickstart works from scratch |
| 16 | `16-g8-repo-public.png` | G8 | Public GitHub repository with README and releases live |

---

## 1. `00-g0-vx-node-list.png` — Single-node virtax cluster is up (G0)

![00-g0-vx-node-list.png](./00-g0-vx-node-list.png)

**What it is / proves:** `vx node list` shows ctl-0, ingress-0 and worker-0, with worker-0 serving / included / alive on the same build (vx 0.1.25, kernel 7.0.0-1022-gcp). This is the lab prerequisite: one x86-64 Linux server with KVM and a healthy virtax worker.

**Raw evidence:** `docs/day1/g0-vx-node-list.txt`

**How to use it in the video:** Use as the opening proof that the test server is a real virtax cluster, before showing the meter.

## 2. `02-c0-tests-green.png` — Workspace checks green: fmt, clippy, tests (C0/C1)

![02-c0-tests-green.png](./02-c0-tests-green.png)

**What it is / proves:** `./scripts/dev-check.sh` runs `cargo fmt --check`, `cargo clippy --all-targets -D warnings`, and `cargo test --workspace`. All 18 test groups pass: 141 passed, 0 failed, with clippy and fmt clean.

**Raw evidence:** `docs/results/dev-check.log`

**How to use it in the video:** One line while introducing the Rust workspace: formatting, lint and 141 tests are green.

## 3. `03-c1-core-properties.png` — Counting core: unit + property tests in release (C1)

![03-c1-core-properties.png](./03-c1-core-properties.png)

**What it is / proves:** `cargo test -p meter-core --release --features proptest` runs 53 unit tests plus 8 property tests. Properties cover idempotence (applying a sample twice equals once), monotonic totals, non-negative deltas, ledger additivity, state-time conservation, reset safety and fork independence.

**Raw evidence:** `docs/results/test-details.log`

**How to use it in the video:** Explain that the money logic is a pure Rust core with property tests, so double counting and negative deltas are tested as invariants.

## 4. `04-c2-day1-probe.png` — Day-one host probe: map VMM processes and taps to machines (G2)

![04-c2-day1-probe.png](./04-c2-day1-probe.png)

**What it is / proves:** `scripts/probe.sh` reads host `/proc` and `/sys`: each `virtax-vmm` PID, its cmdline and CPU ticks, its `/proc/<pid>/fdinfo` tun fd naming `virtax-x…`, and each tap's sysfs rx/tx counters. Spare VMMs with no tun fd are identified and skipped.

**Raw evidence:** `docs/day1/probe.txt`

**How to use it in the video:** This is how the host-only meter finds the right sources without a guest agent.

## 5. `05-c2-known-bytes.png` — Known 100,000-byte transfer proves network direction (G2)

![05-c2-known-bytes.png](./05-c2-known-bytes.png)

**What it is / proves:** A 100,000-byte TCP transfer from M1 to M2 moves host tap counters: M1 host rx rises by 101,040 B (guest send = machine TX, including L2/TCP/IP framing) and host tx by 1,040 B (ACKs = machine RX). Conclusion: `machine_rx = host_tap.tx_bytes`, `machine_tx = host_tap.rx_bytes`.

**Raw evidence:** `docs/day1/measurements.txt`

**How to use it in the video:** Use to show the counter source and that receive/transmit are deliberately reversed from the host tap point of view.

## 6. `06-c3-agent-running.png` — Agent ticks, spool, crash replay and clean resume (C3)

![06-c3-agent-running.png](./06-c3-agent-running.png)

**What it is / proves:** The agent log shows startup state, per-tick machine mapping, and a spool when the collector is unreachable. After restart on the same state directory it resumes its epoch, replays the three spooled old-epoch lines with `state_lost=true`, drains the spool to zero and continues the sequence without double counting.

**Raw evidence:** `docs/day2/c3-live.txt`

**How to use it in the video:** Use to explain at-least-once delivery, disk spooling and why restarts do not lose or duplicate samples.

## 7. `07-c4-dedupe-tests.png` — Retry storm, concurrent senders and duplicate protection (C4)

![07-c4-dedupe-tests.png](./07-c4-dedupe-tests.png)

**What it is / proves:** Eight parallel senders apply each sample once; a 100-sample stream delivered once vs five times (500 deliveries, 400 duplicates) produces identical usage. The screenshot also shows the explicit test-only `--unsafe-disable-dedupe` warning used for the negative control.

**Raw evidence:** `docs/results/dev-check.log`, `docs/results/retry-storm` test output

**How to use it in the video:** Pair with the torture replay numbers: retries and duplicates are rejected by the dedupe key `(machine_id, agent_id, epoch, seq)`.

## 8. `08-c6-live-usage.png` — Live usage: CPU, memory, network and running time after load (G6)

![08-c6-live-usage.png](./08-c6-live-usage.png)

**What it is / proves:** After a fresh default-5s collector/agent run and a 4 s CPU busy loop plus 8 MiB M1→M2 transfer, `virtax-meter usage <M1>` prints nonzero CPU 3.74 s, memory 1.65 GB·s, RX 17,812 B, TX 8,419,258 B, running 24.9 s and 6 accepted samples. The same machine before load was CPU 10 ms, TX 0 B, running 9.9 s.

**Raw evidence:** `docs/day2/c8-live-usage.txt`

**How to use it in the video:** Main live demo segment: show the before and after `usage` output with totals rising after the known load.

## 9. `09-c6-usage-json.png` — `usage --json` and the HTTP API return identical numbers (G6)

![09-c6-usage-json.png](./09-c6-usage-json.png)

**What it is / proves:** `virtax-meter usage <M1> --json` and `curl /machines/<M1>/usage` show the same fields and values as the plain CLI output: CPU 3,740,000,000 ns, memory 1,645,195,293 B·s, RX 17,812 B, TX 8,419,258 B, running 24,905 ms, 6 samples.

**Raw evidence:** `docs/day2/c8-live-usage.txt`

**How to use it in the video:** Show that the CLI is just a view over the same collector HTTP API a real integration would call.

## 10. `10-c5-hibernate-wake.png` — Hibernate / wake: 10 live rounds at the default 5 s tick (G5)

![10-c5-hibernate-wake.png](./10-c5-hibernate-wake.png)

**What it is / proves:** Across 10 hibernate/wake rounds: while hibernated `running_ms` is flat, `hibernated_ms` rises by 10,001–10,005 ms per round, and CPU/network/memory deltas are zero. On wake the new process/tap generation starts from a fresh baseline with no bogus delta. Final M1 state time: 115,122 running + 150,128 hibernated + 0 unobserved ms; all 20 transition gaps and 20 generation changes are bounded and checked.

**Raw evidence:** `docs/day2/c5-live.txt`

**How to use it in the video:** Key correctness segment: hibernate is not billed as running, wake does not inject a fake burst, and time is conserved exactly.

## 11. `11-c7-fork-isolation.png` — Fork isolation: child starts at zero, parent keeps its totals (G7)

![11-c7-fork-isolation.png](./11-c7-fork-isolation.png)

**What it is / proves:** In the seed-42 torture run two forks were exercised through the available virtax 0.1.25 path (capture → point ready → disk copy → create `--point`). Each child's first sample has running 0 ms and memory 0 B·s, then accrues only its own usage (e.g. 761 ms / 7.43 MB·s and 998 ms / 10.27 MB·s) while the parent's totals continue independently.

**Raw evidence:** `docs/results/run-42.md`, `docs/results/run-42.json`

**How to use it in the video:** Show that cloning a machine does not copy the parent's ledger or baseline; PSS splits shared pages fairly.

## 12. `12-c7-tamper.png` — Root inside the guest cannot corrupt host-side totals (G7)

![12-c7-tamper.png](./12-c7-tamper.png)

**What it is / proves:** As root inside M1, `scripts/tamper.sh` runs a decoy process named `/tmp/virtax-vmm`, tries `/proc/stat` and sysfs edits (blocked) and loads the machine. The host meter still matches the independent reference: CPU diff 0 ns, RX diff 0 B, TX diff 0 B, memory diff 4,154,497 B·s = 0.67% (allowed 2%).

**Raw evidence:** `docs/results/tamper-42.log`, `docs/results/tamper-42.json`

**How to use it in the video:** Strongest security point: even guest root cannot fake or hide usage because all counters are read on the host.

## 13. `13-c7-torture-pass.png` — 50-cycle seed-42 torture PASS vs independent 200 ms reference (G7)

![13-c7-torture-pass.png](./13-c7-torture-pass.png)

**What it is / proves:** 129.4 s, 50 cycles, 14/14 checks pass. Injected: 4 agent SIGKILL+restarts, 9 collector SIGKILL+restarts, 4 hibernate/wake pairs, 2 forks, 8 load actions, 8 replay batches / 80 duplicate deliveries, 499 samples. Meter vs reference: CPU 5.590 s vs 5.100 s (diff 0.490 s ≤ allowed 4.208 s), RX 3,094 = 3,094 B, TX 403,556 = 403,556 B, memory 1,340,442,886 vs 1,333,469,189 B·s (0.52% ≤ 2%). Max loss row 753 ms; max state poll 432 ms; 4 wake races resolved, 0 unexplained.

**Raw evidence:** `docs/results/run-42.md`, `docs/results/run-42.json`, `docs/results/ref-42.json`

**How to use it in the video:** Central proof slide: show the table and list what was broken on purpose while totals stayed within pre-declared bounds.

## 14. `14-c7-negctl-fail.png` — Dedupe-off negative control FAILS by double count (as designed) (G7)

![14-c7-negctl-fail.png](./14-c7-negctl-fail.png)

**What it is / proves:** With the test-only `--unsafe-disable-dedupe` flag, 20 stored samples replayed 10× are all accepted (200 accepted vs 20). Totals inflate: CPU +247,100,000,000 ns, RX +373,580 B, TX +50,403,280 B, memory +1,103,782,362 B·s. The driver reports FAIL, proving the positive-pass test can actually detect double counting.

**Raw evidence:** `docs/results/negctl-42.md`, `docs/results/negctl-42.json`

**How to use it in the video:** Critical honesty/quality point: the test is not vacuous — when dedupe is disabled, it fails visibly with huge overcounts.

## 15. `15-g8-clean-replay.png` — Clean-checkout replay: one-command quickstart works from scratch (G8)

![15-g8-clean-replay.png](./15-g8-clean-replay.png)

**What it is / proves:** On the worker, `~/vm-replay` contains only the repo (no target/, .git, DB, run dir or docs/results). It compiles the release binary from scratch, creates a disposable net + two Alpine machines, starts a fresh collector/agent at the default 5 s tick, runs a 4 s CPU + 8 MiB load, prints usage before→after: CPU 50 ms→4.11 s, TX 70 B→8,422,368 B, running 10,038→24,976 ms, samples 3→6, then `QUICKSTART PASS` and cleans up.

**Raw evidence:** `docs/results/quickstart-clean.log`

**How to use it in the video:** Show reproducibility: a judge can clone the public repo and run `./scripts/quickstart.sh` with no hidden steps; `--torture` runs the full proof.

## 16. `16-g8-repo-public.png` — Public GitHub repository with README and releases live (G8)

![16-g8-repo-public.png](./16-g8-repo-public.png)

**What it is / proves:** The public GitHub page shows the repo is Public, the README headline/status and measured results, the current file tree (`crates/`, `docs/`, `scripts/`), and the release containing the 2:57 animated demo video. This confirms the submission code and video links open without authentication.

**Raw evidence:** https://github.com/mdsraihaniqbal1999/virtax-hostmeter

**How to use it in the video:** Closing slide: show the public repo and point viewers to README, docs/results and docs/screenshots.
