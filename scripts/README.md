# Scripts

Run scripts from the repository root on the Linux virtax worker (unless noted). Load virtax
credentials and build tools first:

```bash
source ~/.cargo/env
source ~/virtax-one/env.sh
```

| Script | Purpose | Notes |
|---|---|---|
| [`dev-check.sh`](./dev-check.sh) | `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` | CI-style local gate. Raw output: `docs/results/dev-check.log`. |
| [`quickstart.sh`](./quickstart.sh) | One-command clean replay: builds release, creates a disposable network + two Alpine machines, starts fresh collector/agent, runs 4 s CPU + 8 MiB load, prints usage before/after, cleans up | Judge entry point. `--torture` also runs the C7 positive torture, dedupe-off negative control and tamper test. Needs `sudo` for the host agent. Raw replay: `docs/results/quickstart-clean.log`. |
| [`probe.sh`](./probe.sh) | Read-only host probe: VMM processes, cmdline, `/proc` counters, tap sysfs counters, mapping evidence | Day-one discovery tool; safe to run repeatedly. |
| [`torture.sh`](./torture.sh) | C7 orchestrator: 50-cycle seeded torture against the independent 200 ms reference, dedupe-off negative control, root-in-guest tamper | Example: `./scripts/torture.sh --cycles 50 --seed 42`. Writes reports to `docs/results/` by default. |
| [`known_load.sh`](./known_load.sh) / [`known_load.py`](./known_load.py) | Independent known-load checks: 60 s guest CPU, 64 MiB M1→M2 payload, 256 MiB tmpfs held 60 s, 10× agent SIGKILL/restart | Writes `docs/results/known-load.{json,md,log}`; exits nonzero if tolerances are missed. |
| [`tamper.sh`](./tamper.sh) / [`tamper_check.py`](./tamper_check.py) | Guest-root tamper attempt (decoy VMM, blocked `/proc`/sysfs writes, load) and host meter vs reference comparison | Driven by `torture.sh`; `tamper.sh` runs inside the guest. |
| [`gcp-firewall-setup.sh`](./gcp-firewall-setup.sh) | Operations helper to restrict the GCP firewall for the worker to the current public IP | `--check` previews, `--apply` applies. Not part of the meter runtime. |

All proof thresholds live in [`docs/results/tolerances.md`](../docs/results/tolerances.md) and were
fixed before the C7 runs.
