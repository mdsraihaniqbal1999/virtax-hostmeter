# Hackathon hand-in

## Entry links

- **Form:** <https://virtax.dev/hackathon/submit/> (note the trailing slash)
- **Code (public repo):** <https://github.com/mdsraihaniqbal1999/virtax-hostmeter>
- **Video (2:45, ≤ 3 min, in repo):** <https://github.com/mdsraihaniqbal1999/virtax-hostmeter/blob/main/docs/video/virtax-meter-demo.mp4>
- **Video direct file:** <https://raw.githubusercontent.com/mdsraihaniqbal1999/virtax-hostmeter/main/docs/video/virtax-meter-demo.mp4>
- **Video release mirror / page:** <https://github.com/mdsraihaniqbal1999/virtax-hostmeter/releases/download/demo-v1/virtax-meter-demo.mp4> · <https://github.com/mdsraihaniqbal1999/virtax-hostmeter/releases/tag/demo-v1>
- **Demo:** optional — not submitted; screenshots walkthrough PDF is in the repo:
  <https://github.com/mdsraihaniqbal1999/virtax-hostmeter/blob/main/docs/screenshots/virtax-meter-screenshots-walkthrough.pdf>

## Form fields (prepared)

- **Team name:** `virtax-meter` intended, but the GitHub user `mdsraihaniqbal1999` is already on a registered team (the registration endpoint returned HTTP 409: "One of these GitHub users is already on a team"). The exact registered team name is needed to submit; the contact email is entered on the form and intentionally not committed to this public repo.
- **Code:** repo URL above.
- **Video:** video URL above.
- **Demo:** leave empty.
- **What you built (summary):** Host-side, per-machine usage metering for virtax: one agent per worker reads VMM CPU/PSS from `/proc`, host tap rx/tx from sysfs, tap→machine mappings from the worker journal and phases from `vx machine list`, then ships numbered samples to a collector that applies each sample at most once in one SQLite transaction (idempotent dedupe, delta ledger, memory trapezoid, state intervals, bounded loss rows). It survives agent/collector restarts, hibernate/wake, forks and duplicate replays; measured against an independent 200 ms reference, with a 50-cycle torture test, a dedupe-off negative control that must fail by double counting, and a root-in-guest tamper test.

## Status

- [x] Public repository, README, results, screenshots, architecture diagram and 2:45 animated video ready; video and preview images committed in [`docs/video/`](./video/README.md) and mirrored on release `demo-v1`.
- [ ] Hand-in submitted and confirmation recorded.

**Last checked:** 29 Dec 2026 UTC — submission POST with team name `virtax-meter` returned HTTP 404: `"No team is registered under this name. Use the name you registered with."` Earlier registration returned HTTP 409 (`GitHub user already on a team`), so an existing registered team name exists but has not yet been supplied. No successful hand-in yet.

After the form succeeds, save the confirmation (redacted) as
`screenshots/17-g8-submission-confirmation.png` and record
the confirmation text/date here.
