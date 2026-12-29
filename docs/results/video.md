# Demo video (2:57, ≤ 3 minutes)

- **In-repo video (primary):** [`virtax-meter-demo.mp4`](../video/virtax-meter-demo.mp4) — play at <https://github.com/mdsraihaniqbal1999/virtax-hostmeter/blob/main/docs/video/virtax-meter-demo.mp4> (raw file: <https://raw.githubusercontent.com/mdsraihaniqbal1999/virtax-hostmeter/main/docs/video/virtax-meter-demo.mp4>). See [`docs/video/README.md`](../video/README.md) and [`thumbnail.png`](../video/thumbnail.png) / [`storyboard.png`](../video/storyboard.png).
- **Release asset mirror:** <https://github.com/mdsraihaniqbal1999/virtax-hostmeter/releases/download/demo-v1/virtax-meter-demo.mp4> ([release page](https://github.com/mdsraihaniqbal1999/virtax-hostmeter/releases/tag/demo-v1)).
- **File details:** 1280×720 H.264/AAC, 7,472,064 bytes, duration 00:02:56.59, SHA-256 `550a2cba7af1efe1cd66ec5ae6fee506c2d67c78f86f35d5c33f97e5bdb2c1d5`.
- **Style:** animated narrated walkthrough with a calmer, natural pace. Every scene uses progressive diagrams and step-by-step terminal reveals (36 rendered states across 11 scenes, crossfaded, with a bottom progress bar). The terminal panes show **real recorded output excerpts** from the committed raw logs, annotated where a line is shortened or a summary is shown; nothing is fabricated. It is not a continuous screencast. Raw terminal logs and reports remain the primary evidence and are linked below and in [`docs/screenshots/README.md`](../screenshots/README.md).
- **Narration:** simpler, slower narration delivered with the Microsoft Edge neural voice `en-US-AvaMultilingualNeural` (rate `+5%`, pitch `−2Hz`): 11 scenes, 378 words, 170.45 s of speech, plus a 0.55 s pad per scene → 176.59 s (2:56.59). Loudness is −16.1 LUFS integrated with a −4.3 dBFS peak.
- **On-screen disclosures:** omitted or condensed material is labelled in the video: `COMPILE 2M56S OMITTED · RUNTIME LOG SHOWN` (quickstart), `10 ROUNDS CONDENSED · ROUND 1 + FINAL SHOWN` (hibernate/wake), `129.4 S RUN · KEY OUTPUT SHOWN, NOT SPED UP` (torture), and `RECORDED 60 S RUNS · SUMMARY LINES SHOWN` (known loads).

## Coverage of the 10 required points

| # | Required point | Time in video | What is shown | Raw evidence |
|---:|---|---|---|---|
| 1 | What problem is solved? | 0:00–0:14 | virtax reports what was *given*, not *used*; billing needs CPU time, memory over time, network bytes, and running/hibernated time; host-side meter with no guest agent | README §1 |
| 2 | How does it work under the hood? | 0:14–0:31 | Host `/proc` + tap sysfs + worker journal mapping (`fdinfo` tap → journal → machine ID; host RX = guest TX), numbered agent samples with spool/retry, collector applies each in one SQLite transaction (dedupe key → delta → baseline → state/loss), API/CLI | [`day1/probe.txt`](../day1/probe.txt), [`day1/probe-machines.txt`](../day1/probe-machines.txt), [`day2/c3-live.txt`](../day2/c3-live.txt), [`day2/c4-c6-live.txt`](../day2/c4-c6-live.txt) |
| 3 | Does it run on a real virtax machine? | 0:31–0:49 | Clean-checkout `./scripts/quickstart.sh`; CPU 50 ms → 4.11 s, TX 70 B → 8,422,368 B, running 10,038 ms → 24,976 ms, samples 3 → 6, `QUICKSTART PASS`; CLI/JSON/HTTP agreement from the fresh C6 run | [`quickstart-clean.log`](./quickstart-clean.log), [`day2/c8-live-usage.txt`](../day2/c8-live-usage.txt) |
| 4 | Hibernate, wake and fork? | 0:49–1:17 | 10 live hibernate/wake rounds at the default 5 s tick: while hibernated running/CPU/network/memory stay flat and hibernated time rises; wake gets a new PID/tap generation with zeroed counters, no fake jump, running 115,122 + hibernated 150,128 + unobserved 0 ms. Fork: `capture → point ready → disk copy → create --point` path; both children start at running 0 ms / memory 0 B·s, then accrue independently while the parent continues | [`day2/c5-live.txt`](../day2/c5-live.txt), [`run-42.md`](./run-42.md) |
| 5 | What happens on failures? | 1:17–1:34 | Seed-42 50-cycle torture in 129.4 s: 4 agent kills, 9 collector restarts, 4 hibernate/wake, 2 forks, 8 replay batches / 80 duplicate deliveries; restarted agent replays its spool, duplicate keys are rejected, each sample commits once; 14/14 checks pass, max loss row 753 ms (under 1 s), SQLite integrity ok, meter vs 200 ms reference CPU Δ0.49 s, RX/TX Δ0, memory 0.52% | [`run-42.md`](./run-42.md), [`run-42.json`](./run-42.json), [`ref-42.json`](./ref-42.json) |
| 6 | Can the machine being billed cheat? | 1:34–1:49 | Guest root creates decoy `/tmp/virtax-vmm`; `/proc/stat` and sysfs writes are blocked; host totals still match reference: CPU 22.33 s diff 0, RX 31,576 B diff 0, TX 4,033,820 B diff 0, memory diff 0.67% ≤ 2%; `TAMPER TEST: PASS` | [`tamper-42.log`](./tamper-42.log), [`tamper-42.json`](./tamper-42.json) |
| 7 | How do you know the numbers are correct? | 1:49–2:10 | Independent known loads: 60 s CPU loop delivers 53.31 s guest `/proc/stat` busy time vs 53.68 s meter/reference (0.694%, reported as 0.69% in narration; VMM overhead + vCPU steal); 64 MiB payload = 67,108,864 B → tap TX 67,205,100 B (+96,236 B framing, 0.143%); 256 MiB memory × 60 s error 0.103% ≤ 2%; 10× agent kill/restart max loss 541 ms, 0 duplicate keys; tolerances fixed before runs | [`known-load.log`](./known-load.log), [`known-load.md`](./known-load.md), [`tolerances.md`](./tolerances.md) |
| 8 | How do you know the tests catch a bug? | 2:10–2:23 | Dedupe-off negative control (`--unsafe-disable-dedupe`): 20 samples × 10 replays = 200 accepted; CPU +247.1 s, TX +50,403,280 B, memory +1,103,782,362 B·s; verdict **FAIL** / `double_count_detected_as_designed`; dedupe-on result cited separately from run-42 (80 duplicate deliveries, zero effect) | [`negctl-42.md`](./negctl-42.md), [`negctl-42.json`](./negctl-42.json), [`run-42.md`](./run-42.md) |
| 9 | What doesn't it do? | 2:23–2:44 | No disk I/O, no live move, single-worker only; if the agent is down, CPU/network for the unobserved gap are marked lost, not invented; memory stops at the largest gap; every loss row has an upper bound (`hibernate_gap`, `lost_agent_state`, `state_transition_latency`); proof scope 250 ms torture tick and 64 MiB network test (not 1 GiB) | README §8, [`run-42.md`](./run-42.md), [`tolerances.md`](./tolerances.md) |
| 10 | How can someone try it? | 2:44–2:57 | Public repo clone URL, environment setup, `./scripts/quickstart.sh`, `./scripts/quickstart.sh --torture`, and links to README, docs index, results and screenshots | <https://github.com/mdsraihaniqbal1999/virtax-hostmeter> |

Points 3–8 take about 113 seconds (~64% of the 2:57 runtime). The problem intro ends at 0:14, under 20 s.

## Chapters (actual timings)

| Time | Chapter | Evidence shown |
|---|---|---|
| 0:00–0:14 | 1 · The problem: given vs used; host-side, no guest agent | README §1; headline metrics |
| 0:14–0:31 | 2 · Under the hood: host sources → agent → one SQLite transaction → API/CLI | [`day1/probe.txt`](../day1/probe.txt), [`day1/probe-machines.txt`](../day1/probe-machines.txt), [`day2/c3-live.txt`](../day2/c3-live.txt), [`day2/c4-c6-live.txt`](../day2/c4-c6-live.txt) |
| 0:31–0:49 | 3 · Real virtax load: clean-checkout quickstart, totals climbing | [`quickstart-clean.log`](./quickstart-clean.log), [`day2/c8-live-usage.txt`](../day2/c8-live-usage.txt) |
| 0:49–1:06 | 4 · Hibernate/wake: 10 live rounds, counters flat, totals continue | [`day2/c5-live.txt`](../day2/c5-live.txt) |
| 1:06–1:17 | 4 · Fork: children start at zero, parent keeps totals | [`run-42.md`](./run-42.md) |
| 1:17–1:34 | 5 · Failures: seed-42 50-cycle torture PASS (14/14) | [`run-42.md`](./run-42.md), [`run-42.json`](./run-42.json), [`ref-42.json`](./ref-42.json) |
| 1:34–1:49 | 6 · Tamper: guest root blocked; host totals match reference | [`tamper-42.log`](./tamper-42.log), [`tamper-42.json`](./tamper-42.json) |
| 1:49–2:10 | 7 · Known loads: CPU, 64 MiB payload, memory, 10× agent kills | [`known-load.log`](./known-load.log), [`known-load.md`](./known-load.md) |
| 2:10–2:23 | 8 · Negative control: dedupe off FAILS by double count as designed | [`negctl-42.md`](./negctl-42.md), [`negctl-42.json`](./negctl-42.json) |
| 2:23–2:44 | 9 · Limits: missing, lost or estimated, with loss bounds and proof scope | README §8, [`run-42.md`](./run-42.md), [`tolerances.md`](./tolerances.md) |
| 2:44–2:57 | 10 · Try it: public repo + one-command quickstart + `--torture` | <https://github.com/mdsraihaniqbal1999/virtax-hostmeter> |

## Commands shown

```bash
sudo bash scripts/probe.sh
cargo run -p meter-agent --example probe_machine
virtax-meter agent --interval 5s
./scripts/quickstart.sh
./scripts/quickstart.sh --torture
git clone https://github.com/mdsraihaniqbal1999/virtax-hostmeter
```

## Key narration figures (all traceable to raw reports)

- **Quickstart:** CPU 50 ms → 4.11 s; TX 70 B → 8,422,368 B; RX 0 → 16,030 B; running 10,038 ms → 24,976 ms; samples 3 → 6; `QUICKSTART PASS`; CLI, JSON and HTTP agree.
- **Hibernate/wake (C5, default 5 s):** 10 rounds; each hibernated period adds ~10 s and 0 to running/CPU/network/memory; final running 115,122 ms, hibernated 150,128 ms, unobserved 0 ms; 54 samples; SQLite ok.
- **Fork:** children `mch_da9887c74dae380f2c31` and `mch_27bba86667ff8b933635` start at running 0 ms / memory 0 B·s and then accrue 761 ms / 7,433,012 B·s and 998 ms / 10,269,509 B·s; parent totals continue.
- **Torture seed 42:** PASS 14/14 in 129.4 s; 4 agent kills, 9 collector restarts, 4 hibernate/wake, 2 forks, 8 replay batches / 80 duplicate deliveries, 499 samples; CPU Δ0.49 s (allowed 4.208 s), RX/TX Δ0, memory 0.52% (allowed 2%), max loss row 753 ms.
- **Tamper:** guest-root attempts blocked; CPU 22,330,000,000 ns diff 0, RX 31,576 B diff 0, TX 4,033,820 B diff 0, memory 614,718,314 vs 618,872,811 B·s = 0.67% (allowed 2%).
- **Known loads:** guest `/proc/stat` 53.31 s vs meter/reference 53.68 s (0.694% vs guest, 0.000% vs reference; narration rounds to 0.69%); 64 MiB payload tap TX = payload + 96,236 B framing (0.143%; narration rounds to 0.14%); memory 0.103% vs reference (narration rounds to 0.10%); 10× agent kills, 44 lost-state rows, max loss 541 ms, 0 duplicate keys.
- **Negative control:** FAIL as designed; 20 samples × 10 replays = 200 accepted; CPU +247,100,000,000 ns, RX +373,580 B, TX +50,403,280 B, memory +1,103,782,362 B·s.

## Production notes

- **Narration:** Microsoft Edge neural TTS (`edge-tts`, voice `en-US-AvaMultilingualNeural`, rate `+5%`, pitch `−2Hz`), one clip per scene, gentle high-pass/compression and loudness normalisation to −16 LUFS; 11 scenes, 378 words, 170.45 s of speech, 0.55 s pad per scene.
- **Script:** simplified to short sentences and plain wording; numbers are rounded only in speech (for example 0.694% → 0.69%), while the on-screen terminal lines keep the exact recorded values. No claims were added or removed from the proof.
- **Visuals:** 36 HTML states (11 scenes) rendered at 1280×720 with headless Chrome, dark high-contrast layout, code chips and monospace metrics. Each scene crossfades between progressive diagram/terminal states (`xfade`, 0.24 s) with a bottom progress bar and per-scene step counter.
- **Encoding:** ffmpeg (`libx264`, CRF 20, yuv420p, 30 fps; AAC 160k, 48 kHz stereo, `+faststart`) → 1280×720 H.264/AAC, 00:02:56.59, 7,472,064 bytes. Audio is delayed 250 ms per scene; scene fade in/out 0.18 s.
- **Upload verification:** the video is committed at `docs/video/virtax-meter-demo.mp4` and also uploaded to release `demo-v1`; both copies match SHA-256 `550a2cba7af1efe1cd66ec5ae6fee506c2d67c78f86f35d5c33f97e5bdb2c1d5`. The release download was verified HTTP 200 / content-length 7,472,064.
- **Redaction:** no API keys, tokens, host names, private IPs or personal data appear in the video. The quickstart peer IP is shown as `<peer>`; logs are excerpted only as needed and annotated.
