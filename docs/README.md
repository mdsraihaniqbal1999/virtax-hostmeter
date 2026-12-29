# virtax-meter documentation index

Start here for the project overview, then follow the links for proof, evidence and build details.

## Start here

| Document | What it is |
|---|---|
| [`README.md`](../README.md) | What virtax-meter does, how to run it, measured results table, known limits, submission links |
| [`architecture_diagram.md`](./architecture_diagram.md) | Mermaid system architecture + one-sample path + correctness/trust boundaries |
| [`results.md`](./results.md) | Measured error table and proof summary with links to raw reports |

## Discovery and evidence

| Path | What it contains |
|---|---|
| [`day1/`](./day1/) | Day-one discovery: [`README.md`](./day1/README.md) findings (VMM/tap → machine mapping, network direction, CPU/PSS sources, hibernate/wake/fork/pause) + raw probe captures (`probe.txt`, `measurements.txt`, `reverify-hibernate.txt`, node list, host checks) |
| [`day2/`](./day2/) | Day-two live runs: [`README.md`](./day2/README.md) index + raw logs (`c3-live.txt`, `c4-c6-live.txt`, `c5-live.txt`, `c8-live-usage.txt`) for agent spool/resume, dedupe/auth/live usage, 10 hibernate/wake rounds and fresh usage (human/JSON/HTTP) |
| [`results/`](./results/) | Pre-declared `tolerances.md`; seed-42 torture reports; dedupe-off negative control; tamper log/JSON; known-load reports; clean quickstart replay log; test logs; `video.md` |
| [`video/`](./video/) | 2:57 demo video committed in-repo (`virtax-meter-demo.mp4`), `thumbnail.png`, `storyboard.png` and [`video/README.md`](./video/README.md) |
| [`screenshots/`](./screenshots/) | Curated evidence PNGs + index ([`screenshots/README.md`](./screenshots/README.md)) + sequential [`WALKTHROUGH.md`](./screenshots/WALKTHROUGH.md) + one-file [`walkthrough PDF`](./screenshots/virtax-meter-screenshots-walkthrough.pdf) |

## Build, process and hand-in

| Document | What it is |
|---|---|
| [`plan.md`](./plan.md) | Component-by-component build plan and cross-testing matrix (internal planning record) |
| [`runbook.md`](./runbook.md) | Ordered commands, file paths and verification gates used to execute the plan |
| [`boxd-cheatsheet.md`](./boxd-cheatsheet.md) | boxd CLI reference (note: boxd is not a valid virtax worker host) |
| [`submission.md`](./submission.md) | Hackathon hand-in details, links and confirmation status |
| [`../scripts/README.md`](../scripts/README.md) | Script-by-script guide (quickstart, probe, torture, known-load, tamper, dev-check) |

## Repository layout (top level)

```text
virtax-meter/
├── README.md           # main entry point
├── Cargo.toml / Cargo.lock
├── crates/             # core, agent, collector, cli (Rust workspace)
├── scripts/            # executable tools (see scripts/README.md)
└── docs/               # everything in this index
```

Raw logs in `docs/day1/`, `docs/day2/` and `docs/results/` are the primary evidence; screenshots and the walkthrough PDF are readable renderings of those same outputs.
