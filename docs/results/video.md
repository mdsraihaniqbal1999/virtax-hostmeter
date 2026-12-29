# Demo video (2:54, ≤ 3 minutes)

- **Direct file link (GitHub release asset):** <https://github.com/mdsraihaniqbal1999/virtax-hostmeter/releases/download/demo-v1/virtax-meter-demo.mp4>
- **Release page:** <https://github.com/mdsraihaniqbal1999/virtax-hostmeter/releases/tag/demo-v1>
- **Local copy used to upload:** `virtax-meter-demo.mp4` (1280×720 H.264 + AAC, 6.45 MB, duration 00:02:54.62; not committed to git to keep the repository small).
- **Style:** narrated slide/terminal walkthrough built from the actual recorded command outputs and reports committed in `docs/day1/` and `docs/results/`. It is not a continuous screencast; raw terminal outputs, reports and rendered evidence screenshots are linked below and in [`docs/screenshots/README.md`](../screenshots/README.md).

## Chapters (actual timings)

| Time | Chapter | Evidence shown |
|---|---|---|
| 0:00–0:12 | Title: host-side metering, no guest agent | CPU, memory over time (PSS), network bytes, running/hibernated time |
| 0:12–0:26 | The gap: what virtax reports is given, not used | README §1 cross-check of capacity commands, usage reports and OpenTelemetry |
| 0:26–0:42 | Architecture: host agent → SQLite collector → API/CLI | README §3, §4, §5 |
| 0:42–1:02 | Day-one findings that shaped the meter | [`day1-findings.md`](../day1-findings.md), [`day1/probe.txt`](../day1/probe.txt), [`day1/measurements.txt`](../day1/measurements.txt) |
| 1:02–1:22 | Live run: clean quickstart, before/after load | [`quickstart-clean.log`](./quickstart-clean.log), [`day2/c8-live-usage.txt`](../day2/c8-live-usage.txt) |
| 1:22–1:36 | Hibernate / wake, 10 live rounds at default 5 s | [`day2/c5-live.txt`](../day2/c5-live.txt) |
| 1:36–1:50 | Fork isolation, root-in-guest tamper, duplicates | [`run-42.md`](./run-42.md), [`tamper-42.log`](./tamper-42.log), [`negctl-42.md`](./negctl-42.md) |
| 1:50–2:13 | 50-cycle seed-42 torture PASS + dedupe-off negative control | [`run-42.md`](./run-42.md), [`negctl-42.md`](./negctl-42.md) |
| 2:13–2:39 | Independent CPU/payload/memory checks and honest limits | [`known-load.md`](./known-load.md), [`results.md`](../results.md), README §8 |
| 2:39–2:55 | Limits, quickstart command, public repo | <https://github.com/mdsraihaniqbal1999/virtax-hostmeter> |

## Commands/outputs shown

```bash
source ~/virtax-one/env.sh
cargo build --release
./scripts/quickstart.sh              # disposable net + 2 machines, usage before/after load
./scripts/quickstart.sh --torture    # + 50-cycle torture, negctl, tamper
./scripts/known_load.sh              # independent CPU / 64 MiB / memory / 10x agent kill
./scripts/torture.sh --cycles 50 --seed 42
```

Key narration figures, all traceable to raw reports:

- quickstart: CPU 50 ms → 4.11 s, TX 70 B → 8,422,368 B, running 10,038 ms → 24,976 ms, samples 3 → 6.
- torture seed 42: PASS 14/14, 129.4 s, 4 agent kills, 9 collector restarts, 4 hibernate/wake pairs, 2 forks, 8 replay batches / 80 duplicates, 499 samples; CPU Δ0.49 s (allowed 4.208 s), RX/TX Δ0, memory 0.52% (allowed 2%), max loss row 753 ms.
- negative control: FAIL as designed — 20 samples replayed 10× = 200 accepted; CPU +247.1 s, TX +50,403,280 B, memory +1,103,782,362 B·s.
- independent checks: guest `/proc/stat` 53.31 s vs meter/reference 53.68 s (0.694%); 64 MiB payload tap TX = payload + 0.143% framing; memory 0.103% vs reference.
- limits stated aloud: no disk I/O, no live move, no multi-worker testing; long agent outage during CPU/network is recorded as lost, not recovered; 50-cycle torture ran at 250 ms tick and no 1 GiB network test was run.

## Production notes

- Narration: macOS `say` voice Samantha (`-r 190`), one audio clip per scene; 0.4 s pad per scene.
- Slides: headless Chrome 1280×720, dark high-contrast layout, code chips and monospace metrics; encoded with ffmpeg (`libx264`, CRF 20, AAC 160k) to `virtax-meter-demo.mp4`.
- No API keys, tokens, host names, private IPs or personal data appear in the video or its slides.
