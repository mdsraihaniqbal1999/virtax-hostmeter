# virtax-meter — execution runbook (27 Dec → 31 Dec 2026)

Companion to [`README.md`](./README.md) and [`plan.md`](./plan.md). This is the **ordered list of commands, files and gates** to execute from today to submission.

**Rule:** do not cross a **GATE** until its checkbox passes. If a gate fails, stop, record what failed in `docs/day1-findings.md` or `docs/results.md`, and apply that phase's fallback/cut line. No silent workarounds.

## Legend

- **`[laptop]`** — run on macOS in `/Users/raihaniqbal/virtax-hostmeter` (or `~/virtax-one` where stated).
- **`[server]`** — run on the Linux worker over SSH (`ssh virtax-worker`).
- **`[vx]`** — run on the laptop after `source ~/virtax-one/env.sh`.
- **`[guest]`** — run inside a virtax machine via `vx machine exec <machine> -- ...`.
- **`$M1`**, **`$M2`**, **`$M3`** — lab machine IDs; **`$NET`** — lab network ID; **`$CARD_IP`** — server IP on its Ethernet card; **`$NIC`** — that card's name (`enp1s0`, `eth0`, …).

## Working copies and where things live

| Where | Path | Purpose |
|---|---|---|
| Laptop | `/Users/raihaniqbal/virtax-hostmeter` | git repo, source of truth; edit here |
| Laptop | `~/virtax-one/` | installer, `cluster.toml`, `.virtax-state/` (secrets — **never in git**), `env.sh`, `lab/` IDs |
| Server | `~/virtax-meter/` | rsynced copy built and run on Linux |
| Server | `~/vm-run/` | runtime data: SQLite DB, agent state/spool, logs, PIDs, probe baselines |
| Server | `/etc/virtax/` | created by `virtax-install` — do not edit by hand |

Runtime files created while testing (all outside git):

```text
~/vm-run/
├── meter.db, meter.db-wal, meter.db-shm     # main collector DB
├── neg.db, neg.db-wal, neg.db-shm           # negative-control DB (dedupe off)
├── collector.log / collector.pid
├── agent.log / agent.pid
├── agent/
│   ├── state.json                           # atomic state: epoch, seq, baselines
│   └── spool.ndjson                         # bounded unsent-sample spool
├── refmeter.json                            # 200 ms reference meter totals
├── probe.txt                                # captured day-one probe output
├── links.before / links.after               # ip -o link snapshots
└── vmm.before / vmm.after                   # pgrep snapshots
```

Final repo tree (files you will create — check them off as they appear):

```text
virtax-hostmeter/
├── Cargo.toml                               # workspace (members: core, agent, collector, cli)
├── Cargo.lock
├── .gitignore
├── README.md
├── RUNBOOK.md                               # this file
├── plan.md
├── scripts/
│   ├── dev-check.sh                         # fmt + clippy + test
│   ├── probe.sh                             # raw day-one host probe (run as root on server)
│   ├── quickstart.sh                        # clean demo: cluster -> live meter -> usage
│   ├── torture.sh                           # runs torture + negative control + tamper
│   └── tamper.sh                            # runs inside guest as root
├── crates/
│   ├── core/                                # pure counting logic, no I/O
│   │   ├── Cargo.toml
│   │   ├── src/{lib,types,delta,dedupe,memory,state,loss}.rs
│   │   └── tests/properties.rs
│   ├── agent/
│   │   ├── Cargo.toml
│   │   ├── src/{lib,config,metadata,proc_source,net_source,identity,sampler,state_store,spool,sender}.rs
│   │   ├── examples/{probe_machine,event_probe}.rs
│   │   └── tests/
│   │       ├── agent_flow.rs
│   │       └── fixtures/{proc/…, sys/class/net/…, vx/…}
│   ├── collector/
│   │   ├── Cargo.toml
│   │   ├── src/{lib,db,schema.sql,ingest,query,state,api}.rs
│   │   └── tests/{ingest_model,retry_storm,concurrency}.rs
│   └── cli/
│       ├── Cargo.toml
│       ├── src/main.rs                      # clap: agent | collector | usage | torture
│       ├── src/torture.rs
│       ├── src/bin/refmeter.rs              # independent 200 ms reference meter
│       └── tests/cli.rs
└── docs/
    ├── day1-findings.md                     # answered mapping/memory/state questions
    ├── day1/{probe.txt,sdk-events.log,…}    # raw captured text evidence
    ├── screenshots/
    │   ├── README.md                        # index: caption, gate, command shown
    │   └── NN-<gate>-<subject>.png          # curated screenshots (see plan below)
    ├── results.md                           # measured error table
    ├── submission.md                        # submission confirmation / links
    └── results/
        ├── tolerances.md                    # thresholds committed BEFORE runs
        ├── run-<seed>.json / run-<seed>.md
        ├── negctl-<seed>.json               # dedupe-off must fail
        ├── ref-<seed>.json
        └── tamper-<seed>.log
```

## Evidence and screenshot capture plan

**Text logs are the primary evidence; screenshots are human-readable proof for the README, video, and judges.** For every experiment, save the raw output to `docs/day1/` or `docs/results/` first, then take a clean screenshot that shows the command and the decisive lines. Never rely on a screenshot alone for a number.

### Where screenshots go

- **Committed repo folder:** `docs/screenshots/` — curated images only.
- **Naming:** `NN-<gate>-<subject>.png` (zero-padded, e.g. `09-c7-torture-pass.png`).
- **Index:** update `docs/screenshots/README.md` with the file, gate, command shown, and one-line caption before committing. Link README images with relative paths, e.g. `![Live usage](docs/screenshots/08-c6-live-usage.png)`.
- **Raw/private captures:** keep in `~/Desktop` or `~/vm-run/screens/` until redacted; copy only approved images into the repo.
- **Capture on macOS:** `screencapture -i docs/screenshots/<name>.png` (or `Cmd+Shift+4` then move the file). Put the terminal in a large readable font, show the prompt/command, and crop unrelated windows.

**Redaction rule before every commit:** no API keys, bearer tokens, `.virtax-state` contents, `VIRTAX_API_KEY`, SSH private keys, or unrelated personal info may be visible. If a secret appears, retake the screenshot or blur it in Preview. Run `git status --short` and inspect staged images with `git diff --cached --stat` before committing.

### Required and optional screenshots

| File in `docs/screenshots/` | Gate / when | What it must show | Status |
|---|---|---|---|
| `00-g0-vx-node-list.png` | G0, after `./virtax-install up` | `vx node list`: `ctl-0`; `worker-0` serving/included/alive; `ingress-0` alive; all same build | **Required** |
| `01-g0-install-up.png` | G0, right after `virtax-install up` | `Virtax <version> is up!`; note worker/DKMS success. Crop or omit any token/secret lines | Optional (sensitive — redact) |
| `02-c0-tests-green.png` | C0/C1, on server | `./scripts/dev-check.sh` passing: fmt, clippy, tests | Recommended |
| `03-c1-core-properties.png` | G1, on server | `cargo test -p meter-core --release` showing unit + property tests green | Recommended |
| `04-c2-day1-probe.png` | G2, after creating M1/M2 | `probe.sh` / process+tap mapping output: PIDs, VMM cmdline, tap names, ifindex, rx/tx counters | **Required** |
| `05-c2-known-bytes.png` | G2, during 32 MiB M1→M2 transfer | Before/after tap counters for both machines with the expected ≈32 MiB delta and which counter is guest-send vs guest-receive | **Required** |
| `06-c3-agent-running.png` | G3, on server | `tail` of agent log with ticks + `state.json` (`epoch`, `seq`) and spool draining | Recommended |
| `07-c4-dedupe-tests.png` | G4, on server | Retry-storm/concurrency tests passing; optional `--unsafe-disable-dedupe` warning line | Recommended |
| `08-c6-live-usage.png` | G6, after live M1 load | `virtax-meter usage "$M1"` with nonzero CPU/memory/net/running values (show command and machine ID) | **Required** |
| `09-c6-usage-json.png` | G6, after the same load | `virtax-meter usage "$M1" --json \| jq` or `curl .../machines/$M1/usage \| jq` matching the plain output | **Required** |
| `10-c5-hibernate-wake.png` | G5, during 10-round hibernate/wake | Usage before/during/after one round: `hibernated_ms` rises, `running_ms` flat while hibernated, CPU/net flat, no huge delta on wake | **Required** |
| `11-c7-fork-isolation.png` | G7, after fork M1→M3 | Parent and child usage side by side: child starts from zero and accrues its own totals; parent keeps its totals; PSS split if measured | **Required** |
| `12-c7-tamper.png` | G7, while guest load runs | Guest-root `scripts/tamper.sh` output plus host `usage`/refmeter showing totals still match | **Required** |
| `13-c7-torture-pass.png` | G7, after 50-cycle run | Torture summary: seed, cycles, PASS, max errors; agreement with reference meter | **Required** |
| `14-c7-negctl-fail.png` | G7, dedupe-off control | Negative-control report showing **FAIL by double count** with a visible nonzero difference vs deduped run | **Required** |
| `15-g8-clean-replay.png` | G8, clean server copy | `./scripts/quickstart.sh` output: two `usage` reads with totals rising; no manual hidden steps | **Required** |
| `16-g8-repo-public.png` | G8, after pushing | Public GitHub repo page with README rendered and results/screenshot links visible | **Required** |
| `17-g8-submission-confirmation.png` | G8, after submitting | Submission confirmation with project/URL; redact personal data if needed | **Required** |
| `18-g8-video-thumbnail.png` | G8, after upload | Video title/thumbnail or unlisted link page showing the ≤3 min upload | Optional |

**Also save text evidence alongside the screenshots:** `docs/day1/probe.txt`, `docs/day1/counters.txt`, `docs/day1/sdk-events.log`, `docs/results/hibernate-wake.log`, `docs/results/tamper-<seed>.log`, `docs/results/run-<seed>.json`, `docs/results/negctl-<seed>.json`, and `docs/results/ref-<seed>.json`. Screenshots should mirror these logs, not replace them.

---

## Time map (hard gates)

| Day | Must finish | Gate |
|---|---|---|
| **Today 27 Dec** | Server + virtax cluster up; workspace builds; core tests green | G0, G1 |
| **28 Dec** | Day-one probe solved; mapping documented; agent skeleton ticking | G2 |
| **29 Dec** | Agent → collector → SQLite → API → CLI live for two machines | G3, G4, G6 |
| **30 Dec** | State tracker; torture 50 cycles pass; negative control fails; tamper passes; error table filled | G5, G7 |
| **31 Dec** | README replayed from clean checkout; video recorded; repo public; submitted | G8 |
| **Buffer** | Official deadline 2 Jan 23:59 CET (3 Jan 04:29 IST) | — |

---

## 0. Today — server and virtax cluster (Gate G0)

### 0.1 Choose the host

**boxd is not usable as the virtax worker** (verified 27 Dec): its machine has kernel 6.18 and a working `/dev/kvm`, but `/lib/modules/6.18.0-boxd6/build` is absent, there are no kernel headers/module packages, and networking is behind boxd's own proxy. `virtax-install` needs a stock distro kernel it can build `virtax-host-dkms` against over apt.

Get an external Linux server with:

| Requirement | Target |
|---|---|
| OS / arch | Ubuntu 24.04 or 26.04, Debian 13, Fedora 43+; **x86-64** |
| Virtualization | KVM: `/dev/kvm` present and accessible (bare metal, or cloud instance with **nested virtualization**) |
| Kernel | **6.17 or newer** (`uname -r`) with matching headers available |
| SSH | key-based login, user with **passwordless `sudo`** (`ssh … 'sudo -n true'`) |
| Resources | 4 vCPU, 8 GiB RAM, **≥ 120 GiB SSD** (64 GiB pool + room for images/machines); 2 vCPU / 4 GiB is the minimum if budget forces it |
| Network | Public IPv4 **directly on the Ethernet card** is simplest; card name from `ip route get 1.1.1.1` |
| Ports (if firewall) | 22/tcp, 7400/tcp, 80/tcp, 443/tcp, 30000–32767 tcp+udp |

If the provider uses 1:1 NAT (public IP not on card), follow the "cloud that translates addresses" note in the docs: card/private IP goes in `at`, `blocks`, ingress `addresses`, and public IP in `ssh`; configure the cloud firewall, and use an SSH tunnel for the API if direct `:7400` fails.

### 0.2 SSH alias on the laptop

Add to `~/.ssh/config` (replace values):

```sshconfig
Host virtax-worker
  HostName <PUBLIC_IP>
  User ubuntu
  IdentityFile ~/.ssh/<your-key>
```

```bash
[laptop] chmod 600 ~/.ssh/<your-key>
[laptop] ssh virtax-worker 'echo ssh-ok; sudo -n true && echo sudo-ok'
```

### 0.3 Verify the server (before installing anything)

```bash
[laptop] ssh virtax-worker 'set -u
  echo "== os =="; lsb_release -ds
  echo "== arch/kernel =="; uname -m; uname -r
  echo "== glibc =="; ldd --version | head -1
  echo "== kvm =="; ls -l /dev/kvm; test -r /dev/kvm && test -w /dev/kvm && echo KVM_OK || echo KVM_FAIL
  echo "== cpu virt =="; grep -m1 -oE "vmx|svm" /proc/cpuinfo || true
  echo "== mem/disk/cpu =="; free -h; df -h / /var; nproc
  echo "== net =="; ip -br -4 addr; ip route get 1.1.1.1
  echo "== sudo/systemd =="; sudo -n true && echo sudo-ok; systemctl --version | head -1
  echo "== headers =="; ls -d /lib/modules/$(uname -r)/build 2>&1 || true
'
```

**Checklist — all must be true:**

- [ ] OS is one virtax supports; `uname -m` = `x86_64`.
- [ ] `KVM_OK` (not just `/dev/kvm` exists — you can read/write it; run the script as root or ensure user is in `kvm` group).
- [ ] `uname -r` starts with `6.17` or higher.
- [ ] `/lib/modules/$(uname -r)/build` exists after kernel setup.
- [ ] `sudo-ok` without a password prompt.
- [ ] RAM ≥ 4 GiB (8 GiB preferred); root/`/var` free ≥ 120 GiB.
- [ ] Note `$NIC` (dev in `ip route get 1.1.1.1`) and `$CARD_IP` (src in same output).
- [ ] `net.ipv4.conf.all.rp_filter` is `0` or `2`. Fix if `1`:
  `ssh virtax-worker 'sudo sysctl -w net.ipv4.conf.all.rp_filter=2 && echo "net.ipv4.conf.all.rp_filter=2" | sudo tee /etc/sysctl.d/70-virtax-rpfilter.conf'`

### 0.4 Kernel 6.17+ on Ubuntu 24.04 (if `uname -r` is 6.8)

```bash
[laptop] ssh virtax-worker 'sudo apt-get update && sudo apt-get install -y linux-generic-hwe-24.04 && sudo reboot'
# wait ~30s, reconnect:
[laptop] ssh virtax-worker 'uname -r; ls -d /lib/modules/$(uname -r)/build; dpkg -l "linux-headers-$(uname -r)" | tail -1'
```

If it still boots the old kernel: `sudo apt-get update && sudo apt-get full-upgrade -y && sudo update-grub && sudo reboot`, then check `uname -r` again. Do **not** continue on 6.8. Debian 13: `sudo apt install -t trixie-backports linux-image-amd64` and purge cloud kernels as the docs say. Fedora 43+: `sudo dnf upgrade --refresh && sudo reboot`.

**Firewall:** if `sudo ufw status` or the cloud security group is active, allow the ports in §0.1. `virtax-install up` prints the exact `ufw`/iptables lines if something is blocked — apply them, don't guess. A quick check from the laptop: `nc -vz <PUBLIC_IP> 22`.

### 0.5 Install virtax from the laptop

```bash
[laptop] mkdir -p ~/virtax-one && cd ~/virtax-one
[laptop] curl -fsSL https://storage.googleapis.com/virtax-releases/install-virtax-install.sh | sh
[laptop] ./virtax-install init --example single-node
```

Edit `~/virtax-one/cluster.toml` (keep the generated `[control]`, `[[worker]]`, pool `file`/`size`, etc.; change only these values):

| Key | Value |
|---|---|
| `[cluster] ssh` | `"ubuntu@<PUBLIC_IP>"` (or `"virtax-worker"` if the alias works for the installer) |
| `[cluster] at` | `"$CARD_IP"` (usually same as public IP on a dedicated server) |
| both `[[cluster.ranges]]` → `blocks` | `["$CARD_IP/32"]` |
| `[[ingress]]` → `addresses` | `["$CARD_IP"]` |
| `[cluster.worker] outside` | `"$NIC"` (from `ip route get 1.1.1.1`) |

```bash
[laptop] cd ~/virtax-one
[laptop] ./virtax-install up cluster.toml --dry-run
[laptop] ./virtax-install up cluster.toml
```

Expected: `Virtax <version> is up!` with `control nodes: 1`, `joined learners: 2` (worker + ingress). Copy the release version from this output — call it `$VX_VERSION` below. **The worker line must show DKMS building `virtax-host-dkms` and loading the host module for your 6.17+ kernel.**

`~/virtax-one/.virtax-state/` now exists and controls the cluster: **never commit it, copy it, or delete it.** Back it up privately once.

Install `vx` on the laptop and write `env.sh`:

```bash
[laptop] curl -fsSL https://storage.googleapis.com/virtax-releases/install-vx.sh | sh
[laptop] cat > ~/virtax-one/env.sh <<'EOF'
export PATH="$HOME/.local/bin:$PATH"
export VIRTAX_API="<PUBLIC_IP>"          # or 127.0.0.1 if using the SSH tunnel below
export VIRTAX_API_KEY="$(cat "$HOME/virtax-one/.virtax-state/api-key")"
EOF
[laptop] source ~/virtax-one/env.sh
[laptop] vx node list
```

Expected `vx node list`: `ctl-0` control; `worker-0` worker with `MEMBERSHIP serving`, `PLACEMENT included`, `HEALTH alive`; `ingress-0` ingress `serving`/`alive`; all same build. If `vx node list` hangs on `:7400`, either open 7400 in the firewall or tunnel:

```bash
[laptop] ssh -f -N -L 7400:$CARD_IP:7400 virtax-worker
[laptop] export VIRTAX_API=127.0.0.1
```

Also do now (takes minutes): register the team on the hackathon page, join `#virtax-hackathon` on boxd Discord, star `boxd-sh/virtax`.

**GATE G0 — do not write counting code until all are checked:**

- [ ] `uname -r` ≥ 6.17, `/dev/kvm` usable, `/lib/modules/$(uname -r)/build` exists.
- [ ] `virtax-install up` succeeded with DKMS module loaded.
- [ ] `vx node list` shows `worker-0` **serving / included / alive**; `ingress-0` alive; `ctl-0` present.
- [ ] `vx range list` (and `vx machine list`) works from the laptop with `env.sh`.
- [ ] Cluster version recorded (`$VX_VERSION`, e.g. `0.1.21`).
- [ ] `.virtax-state/` backed up privately and **not** inside the git repo.

If G0 fails: fix the server/firewall; do not move to the next phase.

---

## 1. Prepare the build host and sync path

The agent and torture harness run on the server and call the virtax SDK there, so the server also needs the cluster env (keep the key private, mode 600):

```bash
[laptop] ssh virtax-worker 'mkdir -p ~/virtax-one && chmod 700 ~/virtax-one'
[laptop] scp ~/virtax-one/.virtax-state/api-key virtax-worker:~/virtax-one/api-key
[laptop] ssh virtax-worker 'cat > ~/virtax-one/env.sh <<EOF
export VIRTAX_API="<PUBLIC_IP>"
export VIRTAX_API_KEY="$(cat "$HOME/virtax-one/api-key")"
EOF
chmod 600 ~/virtax-one/env.sh ~/virtax-one/api-key'
# if you use an SSH tunnel for the API, replace VIRTAX_API with 127.0.0.1 on both laptop and server
```

```bash
[laptop] ssh virtax-worker 'sudo apt-get update && sudo apt-get install -y build-essential pkg-config curl jq git rsync iproute2 python3 linux-tools-common'
[laptop] ssh virtax-worker 'curl --proto "=https" --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile default && source ~/.cargo/env && rustup component add rustfmt clippy && rustc --version && cargo --version'
[laptop] ssh virtax-worker 'mkdir -p ~/virtax-meter ~/vm-run'
```

Rust must be **1.100 or newer** for the `virtax` crate. Sync from laptop (after every meaningful edit; excludes local build, git, secrets):

```bash
[laptop] rsync -az --delete \
  --exclude target --exclude .git --exclude '.virtax-state' \
  --exclude '*.db' --exclude '*.db-*' --exclude run \
  /Users/raihaniqbal/virtax-hostmeter/ virtax-worker:~/virtax-meter/
```

Run builds/tests on the server, where the binaries will actually run:

```bash
[laptop] ssh virtax-worker 'cd ~/virtax-meter && source ~/.cargo/env && cargo test --workspace'
```

Optional but useful: `brew install watchexec` on laptop and use a second terminal for `cargo check` locally; final tests always on the server.

---

## 2. C0 — workspace, fixtures skeleton, scripts (today, 30–45 min)

### 2.1 Create the skeleton on the laptop

```bash
[laptop] cd /Users/raihaniqbal/virtax-hostmeter
[laptop] mkdir -p crates docs/results docs/day1 scripts
[laptop] cargo new --lib crates/core --name meter-core
[laptop] cargo new --lib crates/agent --name meter-agent
[laptop] cargo new --lib crates/collector --name meter-collector
[laptop] cargo new --bin crates/cli --name virtax-meter-cli
[laptop] mkdir -p crates/agent/tests/fixtures/proc crates/agent/tests/fixtures/sys/class/net crates/agent/tests/fixtures/vx
```

Write root `Cargo.toml` (workspace with no root package):

```toml
[workspace]
resolver = "2"
members = ["crates/core", "crates/agent", "crates/collector", "crates/cli"]

[workspace.package]
version = "0.1.0"
edition = "2021"
license = "Apache-2.0"
```

In `crates/cli/Cargo.toml`, make the binary name `virtax-meter` and disable autobins (so a second `refmeter` bin can be added later without a duplicate `main.rs` target):

```toml
[package]
name = "virtax-meter-cli"
version = "0.1.0"
edition = "2021"
autobins = false

[[bin]]
name = "virtax-meter"
path = "src/main.rs"
```

Write `.gitignore`:

```gitignore
/target
**/*.rs.bk
*.db
*.db-wal
*.db-shm
/run/
/state/
/spool/
.virtax-state/
virtax-one/
.env
```

### 2.2 Add dependencies

```bash
[laptop] # core
[laptop] cargo add -p meter-core serde --features derive
[laptop] cargo add -p meter-core serde_json thiserror
[laptop] cargo add -p meter-core --dev proptest

[laptop] # agent
[laptop] cargo add -p meter-agent meter-core --path crates/core
[laptop] cargo add -p meter-agent tokio --features rt-multi-thread,macros,time,signal,sync,fs
[laptop] cargo add -p meter-agent serde --features derive
[laptop] cargo add -p meter-agent serde_json ureq procfs thiserror anyhow tracing
[laptop] cargo add -p meter-agent tracing-subscriber --features env-filter
[laptop] cargo add -p meter-agent uuid --features v4
[laptop] cargo add -p meter-agent --dev tempfile tokio-stream
[laptop] # after G0, pin the SDK to the cluster release (replace 0.1.X):
[laptop] cargo add -p meter-agent virtax@=0.1.X
[laptop] # collector
[laptop] cargo add -p meter-collector meter-core --path crates/core
[laptop] cargo add -p meter-collector axum
[laptop] cargo add -p meter-collector tokio --features rt-multi-thread,macros,time,signal,sync,fs,net
[laptop] cargo add -p meter-collector serde --features derive
[laptop] cargo add -p meter-collector serde_json thiserror anyhow tracing
[laptop] cargo add -p meter-collector tracing-subscriber --features env-filter
[laptop] cargo add -p meter-collector uuid --features v4
[laptop] cargo add -p meter-collector rusqlite --features bundled
[laptop] cargo add -p meter-collector --dev tempfile proptest

[laptop] # cli
[laptop] cargo add -p virtax-meter-cli meter-core --path crates/core
[laptop] cargo add -p virtax-meter-cli meter-agent --path crates/agent
[laptop] cargo add -p virtax-meter-cli meter-collector --path crates/collector
[laptop] cargo add -p virtax-meter-cli clap --features derive
[laptop] cargo add -p virtax-meter-cli tokio --features rt-multi-thread,macros,time,signal,sync,fs,net,process
[laptop] cargo add -p virtax-meter-cli serde --features derive
[laptop] cargo add -p virtax-meter-cli serde_json anyhow ureq tracing
[laptop] cargo add -p virtax-meter-cli tracing-subscriber --features env-filter
[laptop] cargo add -p virtax-meter-cli --dev assert_cmd tempfile
```

### 2.3 Scripts and docs skeletons

`scripts/dev-check.sh`:

```bash
#!/usr/bin/env bash
set -euo pipefail
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

```bash
[laptop] chmod +x scripts/dev-check.sh
[laptop] cat > docs/results.md <<'EOF'
# Measured results (fill only from recorded runs; never hand-edit numbers)
(placeholder — populated after 30 Dec runs)
EOF
[laptop] printf '# Day-one findings\n\n_Filled during C2; do not code around guesses._\n' > docs/day1-findings.md
```

Create empty placeholders for fixtures later: `crates/agent/tests/fixtures/proc/.gitkeep`, `.../sys/class/net/.gitkeep`, `.../vx/.gitkeep` (or real captured files in C2). `scripts/probe.sh` is written in C2.

### 2.4 Verify C0

```bash
[laptop] cd /Users/raihaniqbal/virtax-hostmeter
[laptop] cargo fmt --all
[laptop] cargo check --workspace
[laptop] ./scripts/dev-check.sh
[laptop] rsync -az --delete --exclude target --exclude .git --exclude '.virtax-state' --exclude '*.db' --exclude run \
  ./ virtax-worker:~/virtax-meter/
[laptop] ssh virtax-worker 'cd ~/virtax-meter && source ~/.cargo/env && ./scripts/dev-check.sh'
[laptop] git add .gitignore Cargo.toml Cargo.lock crates docs scripts RUNBOOK.md README.md plan.md
[laptop] git commit -m "C0: Rust workspace, fixtures skeleton, runbook"
```

**Gate C0:** workspace builds clean, clippy/fmt/tests green on the Linux server, commit exists. No secrets or DB files in `git status`.

---

## 3. C1 — `meter-core` counting rules (today evening → 28 Dec morning; Gate G1)

**Files to create:**

| File | Contents |
|---|---|
| `crates/core/src/types.rs` | `MachineId`, `AgentId`, `Seq`, `Epoch`, `CpuNs`, `Bytes`, `ByteMs`, `SourceKind`, `RunState`, `SourceReading`, `Sample`, `Delta`, `LossNote`, `Deltas` |
| `crates/core/src/delta.rs` | `classify(...) -> DeltaRule` for normal / reset / new-gen / first-seen-new-source / first-seen-existing-source |
| `crates/core/src/dedupe.rs` | `decide(key_exists, newest_applied_seq, incoming_seq)` → `Accept` / `Duplicate` / `StaleSeq` |
| `crates/core/src/memory.rs` | `integrate_memory(prev, cur, max_gap)` → `(byte_ns, unobserved_ns)` trapezoid + clamp |
| `crates/core/src/state.rs` | `StateEvent`, `fold_state(events)` → `running_ms`, `hibernated_ms`, `unobserved_ms` covering full range; duplicate/out-of-order handling |
| `crates/core/src/loss.rs` | `max_lost_ms(event_kind, interval)` and loss-note builders |
| `crates/core/src/lib.rs` | re-exports; **no I/O, no async, no clock reads** |
| `crates/core/tests/properties.rs` | proptest P1–P7 from `plan.md` (10k cases) |

Rules to encode exactly (from `README.md` §4): dedupe key `(machine_id, agent_id, epoch, seq)`; lower counter with same gen → restart-from-zero delta + anomaly; new gen → full value as delta; first-seen new source → delta = value; first-seen existing source under a new epoch → baseline = value, delta = 0 + loss note; stale seq rejected; trapezoid clamped at `max_gap` with remainder as `unobserved`; conservation `running + hibernated + unobserved == wall`.

**Verify:**

```bash
[laptop] cargo test -p meter-core
[laptop] cargo test -p meter-core --release -- --nocapture
[laptop] rsync -az --delete --exclude target --exclude .git --exclude '.virtax-state' --exclude '*.db' --exclude run ./ virtax-worker:~/virtax-meter/
[laptop] ssh virtax-worker 'cd ~/virtax-meter && source ~/.cargo/env && cargo test -p meter-core --release'
[laptop] git add crates/core && git commit -m "C1: pure counting rules with unit and property tests"
```

**GATE G1:**

- [ ] All unit tests from `plan.md` C1 pass (normal/reset/new-gen/first-seen variants; dedupe decisions; trapezoid gap cases; state fold cases; overflow/u64::MAX/zero/equal values).
- [ ] P1–P7 property tests pass at 10k randomized cases.
- [ ] `core` has no I/O/async imports and no floating-point arithmetic.
- [ ] `./scripts/dev-check.sh` green on server.

If G1 fails, fix before starting the agent; the collector's correctness depends on this crate.

---

## 4. C2 — Day-one probe + metadata adapter (28 Dec; Gate G2 — HARD GATE)

> **Do not write agent/collector counting logic until this gate passes.** The probe determines how a machine maps to host PIDs/taps, where counters live, and what memory means. Everything downstream depends on it.

### 4.1 Create lab resources (`[vx]`, on laptop)

```bash
[laptop] source ~/virtax-one/env.sh
[laptop] mkdir -p ~/virtax-one/lab
[laptop] vx range list
[laptop] vx network create --name meter-lab --json | jq -r .id | tee ~/virtax-one/lab/net
[laptop] NET=$(cat ~/virtax-one/lab/net)
[laptop] vx disk from-image docker.io/library/alpine:3.20 --name meter-boot1 --json | jq -r .id > ~/virtax-one/lab/boot1
[laptop] vx disk wait "$(cat ~/virtax-one/lab/boot1)"
[laptop] vx disk from-image docker.io/library/alpine:3.20 --name meter-boot2 --json | jq -r .id > ~/virtax-one/lab/boot2
[laptop] vx disk wait "$(cat ~/virtax-one/lab/boot2)"
```

On the **server**, snapshot the host *before* creating machines:

```bash
[laptop] ssh virtax-worker 'mkdir -p ~/vm-run && ip -o link show > ~/vm-run/links.before && (pgrep -af virtax-vmm || true) > ~/vm-run/vmm.before'
```

Create two machines on the lab network (M1 is the load machine; M2 is the receiver for the known-bytes test):

```bash
[laptop] NET=$(cat ~/virtax-one/lab/net)
[laptop] BOOT1=$(cat ~/virtax-one/lab/boot1); BOOT2=$(cat ~/virtax-one/lab/boot2)
[laptop] M1=$(vx machine create "$BOOT1" --name meter-m1 --net "eth0=$NET" --wait --json -- sh -c 'while :; do sleep 3600; done' | jq -r .id); echo "$M1" > ~/virtax-one/lab/m1
[laptop] M2=$(vx machine create "$BOOT2" --name meter-m2 --net "eth0=$NET" --wait --json -- sh -c 'while true; do nc -l -p 9000 > /dev/null; done' | jq -r .id); echo "$M2" > ~/virtax-one/lab/m2
[laptop] vx machine get "$M1"
[laptop] vx machine get "$M2"     # note the eth0 address of M2 -> IP2
[laptop] echo "export M1=$(cat ~/virtax-one/lab/m1) M2=$(cat ~/virtax-one/lab/m2) NET=$(cat ~/virtax-one/lab/net) IP2=<M2_ETH0_ADDR>" >> ~/virtax-one/lab/env.sh
[laptop] source ~/virtax-one/lab/env.sh
```

If `nc -l -p 9000` does not work with Alpine's busybox nc, try `nc -l -p 9000 -k` or `nc -l 9000`; verify the receiver machine stays running (`vx machine get "$M2"` phase `running`). M2 is disposable.

### 4.2 Snapshot host after create and find the new objects

```bash
[laptop] ssh virtax-worker 'ip -o link show' > ~/virtax-one/lab/links.after
[laptop] scp virtax-worker:~/vm-run/links.before ~/virtax-one/lab/links.before
[laptop] diff -u ~/virtax-one/lab/links.before ~/virtax-one/lab/links.after
[laptop] ssh virtax-worker 'pgrep -af virtax-vmm || true' | tee ~/virtax-one/lab/vmm.after
[laptop] cat ~/virtax-one/lab/vmm.after
```

Expected: two new tap interfaces (one per machine) and new/existing `virtax-vmm` PIDs. Note the VMM worker may keep spare pre-started VMM processes, so not every VMM PID is a running machine — distinguish via cmdline/env/cgroup/fds/state.

Inspect **every** VMM PID and capture the mapping evidence:

```bash
[laptop] ssh virtax-worker 'for p in $(pgrep -f virtax-vmm); do
  echo "=== PID $p ==="
  echo -n "cmdline: "; tr "\0" " " < /proc/$p/cmdline; echo
  echo -n "stat(utime stime starttime): "; awk "{print \$14, \$15, \$22}" /proc/$p/stat
  echo -n "cgroup: "; tr "\n" " " < /proc/$p/cgroup; echo
  echo -n "exe: "; readlink /proc/$p/exe
  echo "fds:"; sudo ls -l /proc/$p/fd 2>/dev/null | grep -E "tap|tun|vx|mch|net" || true
  echo "smaps_rollup:"; sudo grep -E "^(Pss|Pss_Anon|Pss_Shmem|Rss|Shared_Clean|Shared_Dirty|Private_Clean|Private_Dirty|Anonymous|Swap):" /proc/$p/smaps_rollup 2>/dev/null || true
done' | tee ~/virtax-one/lab/vmm-inspect.txt
```

Also inspect command-line of each VMM and the tap interfaces; search for the machine ID `mch_...` anywhere in `/proc/<pid>` metadata and in tap names/aliases:

```bash
[laptop] ssh virtax-worker 'for p in $(pgrep -f virtax-vmm); do echo "== $p env =="; sudo cat /proc/$p/environ | tr "\0" "\n" | grep -iE "mach|mch|name|id" || true; done'
[laptop] ssh virtax-worker 'ls -l /sys/class/net; for i in /sys/class/net/*; do echo "$(basename $i) ifindex=$(cat $i/ifindex) rx=$(cat $i/statistics/rx_bytes) tx=$(cat $i/statistics/tx_bytes)"; done'
[laptop] ssh virtax-worker 'ip -o -d link show | sed "s/^/LINK /"; command -v bpftool >/dev/null && sudo bpftool net show || true; sudo ls -la /sys/fs/bpf/virtax-net 2>&1 || true'
```

**Questions to answer (record in `docs/day1-findings.md`):**

1. **pid → machine_id**: which field identifies the machine? (cmdline arg, env var, cgroup, fd/tap, API join, or no direct mapping → then correlation by tap/creation time). How do you distinguish a machine's VMM from spare/unused VMM processes? Does the mapping survive hibernate/wake and fork?
2. **tap → machine_id**: how does each tap name map to machine_id/net device? What is the tap's `ifindex`, name pattern, and link details? Are there multiple taps per machine if there are multiple net devices?
3. **counter source**: do `/sys/class/net/<tap>/statistics/{rx,tx}_bytes` exist and count guest traffic? Which direction (`rx` vs `tx`) corresponds to guest-send and guest-receive? Check eBPF programs on the tap and `/sys/fs/bpf/virtax-net`; record what you find. Do counters reset when tap disappears/reappears on wake/fork?
4. **CPU**: confirm VMM `/proc/<pid>/stat` fields 14+15 rise with guest CPU. Record `getconf CLK_TCK` (ticks/sec). Check for a per-VMM cgroup `cpu.stat` (prefer it if present, note path).
5. **memory**: does `/proc/<pid>/smaps_rollup` PSS change when the guest allocates memory? What do RSS vs PSS look like for source and fork sharing COW pages? Record caveats.
6. **state**: which `vx` phases exist (running, stopped, paused, hibernated, moving…)? What does VMM/tap do when hibernated (disappear, stay, new PID on wake)? What does the SDK event stream (`client.events().watch`, `machine.watch()`) deliver for create/hibernate/wake/fork, with what ordering/latency?

### 4.3 Write and run `scripts/probe.sh`

Create `scripts/probe.sh` (versioned, run as root on the server; prints a snapshot, changes nothing):

```bash
#!/usr/bin/env bash
# Read-only host probe for day-one discovery. Usage: sudo bash scripts/probe.sh
set -uo pipefail
echo "== date =="; date -u
echo "== kernel =="; uname -a; echo "CLK_TCK=$(getconf CLK_TCK)"
echo "== virtax-vmm processes =="
for p in $(pgrep -f virtax-vmm || true); do
  echo "--- pid=$p"
  echo -n "cmdline: "; tr '\0' ' ' < "/proc/$p/cmdline"; echo
  awk '{print "utime="$14" stime="$15" threads="$20" starttime="$22}' "/proc/$p/stat" 2>/dev/null
  echo -n "cgroup: "; tr '\n' ' ' < "/proc/$p/cgroup" 2>/dev/null; echo
  grep -E '^(Pss|Pss_Anon|Pss_Shmem|Rss|Shared_Clean|Shared_Dirty|Private_Clean|Private_Dirty|Anonymous|Swap):' "/proc/$p/smaps_rollup" 2>/dev/null || true
  ls -l "/proc/$p/fd" 2>/dev/null | grep -E 'tap|tun|vx|mch|net' || true
done
echo "== links =="; ip -o -d link show || true
echo "== net counters =="
for d in /sys/class/net/*; do
  echo "$(basename "$d") ifindex=$(cat "$d/ifindex" 2>/dev/null) rx=$(cat "$d/statistics/rx_bytes" 2>/dev/null) tx=$(cat "$d/statistics/tx_bytes" 2>/dev/null)"
done
echo "== addresses/routes =="; ip -br -4 addr; ip route show
echo "== tc ingress filters =="
for d in /sys/class/net/*; do n=$(basename "$d"); echo "-- $n"; tc filter show dev "$n" ingress 2>/dev/null | head -20; done
echo "== bpf =="; ls -la /sys/fs/bpf/virtax-net 2>&1 || true
if command -v bpftool >/dev/null; then
  echo "-- prog list"; sudo bpftool prog list 2>&1 | head -80
  echo "-- map list"; sudo bpftool map list 2>&1 | head -80
fi
echo "== modules =="; lsmod | grep -E 'virtax|kvm|tun' || true
```

```bash
[laptop] chmod +x scripts/probe.sh
[laptop] rsync -az --delete --exclude target --exclude .git --exclude '.virtax-state' --exclude '*.db' --exclude run ./ virtax-worker:~/virtax-meter/
[laptop] ssh virtax-worker 'sudo bash ~/virtax-meter/scripts/probe.sh' | tee docs/day1/probe.txt
```

### 4.4 Run the four measurements

**(a) CPU.** Find M1's VMM PID from the mapping above, then:

```bash
[laptop] PID=<m1-vmm-pid>
[laptop] ssh virtax-worker "awk '{print \"before ticks=\", \$14+\$15, \"start=\", \$22}' /proc/$PID/stat"
[laptop] vx machine exec "$M1" -- sh -c 'i=0; while [ $i -lt 8000000 ]; do i=$((i+1)); done'
[laptop] ssh virtax-worker "awk '{print \"after ticks=\", \$14+\$15, \"start=\", \$22}' /proc/$PID/stat"
```

Expected: `after - before > 0`; `(after-before)/CLK_TCK` roughly matches the command's guest CPU time (record both and `CLK_TCK`). Also check whether `vx` reports the same PID/machine mapping. If the PID disappears, re-find it.

**(b) Memory (PSS/RSS).** Use M1's VMM PID:

```bash
[laptop] ssh virtax-worker "sudo grep -E '^(Pss|Rss|Shared_Clean|Private_Dirty):' /proc/$PID/smaps_rollup"
[laptop] vx machine exec "$M1" -- sh -c 'dd if=/dev/zero of=/dev/shm/blob bs=1M count=128 2>/dev/null; sync'
[laptop] ssh virtax-worker "sudo grep -E '^(Pss|Rss|Shared_Clean|Private_Dirty):' /proc/$PID/smaps_rollup"
[laptop] vx machine exec "$M1" -- sh -c 'rm -f /dev/shm/blob; sync'
```

Record PSS/RSS before and after. If `/dev/shm` is missing in Alpine, `mount -t tmpfs tmpfs /dev/shm` inside guest first. Expected: host VMM PSS/RSS rises roughly with the allocated 128 MiB (not necessarily exactly; record what you see). Note whether guest `vx machine get` "Memory" stays fixed at the configured max.

**(c) Network (known bytes, both directions).**

```bash
[laptop] # find M1/M2 tap names from the diff in 4.2: T1, T2
[laptop] T1=<m1-tap>; T2=<m2-tap>; IP2=<m2-eth0-ip>
[laptop] ssh virtax-worker "for t in $T1 $T2; do echo before \$t rx=\$(cat /sys/class/net/\$t/statistics/rx_bytes) tx=\$(cat /sys/class/net/\$t/statistics/tx_bytes); done"
[laptop] vx machine exec "$M1" -- sh -c "dd if=/dev/zero bs=1M count=32 2>/dev/null | nc $IP2 9000"
[laptop] sleep 1
[laptop] ssh virtax-worker "for t in $T1 $T2; do echo after \$t rx=\$(cat /sys/class/net/\$t/statistics/rx_bytes) tx=\$(cat /sys/class/net/\$t/statistics/tx_bytes); done"
```

Expected: the sender `T1` and receiver `T2` each show ≈ 32 MiB (33,554,432 bytes) plus protocol headers on the appropriate counter; record which of rx/tx is guest-send and which is guest-receive for each tap. If sysfs counters do **not** move, inspect eBPF maps (`bpftool map dump` for maps under `/sys/fs/bpf/virtax-net`) and record the alternative counter location; do not guess.

**(d) Hibernate → wake → fork.** Record behavior:

```bash
[laptop] vx machine hibernate "$M1" --wait
[laptop] vx machine get "$M1"
[laptop] ssh virtax-worker 'pgrep -af virtax-vmm || true; ip -o link show'
[laptop] # check whether M1 tap still exists and counters; then wake:
[laptop] vx machine wake "$M1" --wait
[laptop] vx machine get "$M1"
[laptop] ssh virtax-worker 'pgrep -af virtax-vmm || true; ip -o link show'
```

Record: does the VMM process disappear on hibernate? Does it come back with a new `(pid, starttime)`? Does the tap disappear and reappear with a new `(ifindex, name)` or persist? Do sysfs counters reset? What phase names does `vx` print for hibernated and waking?

Fork M1 while it holds the 128 MiB blob (re-allocate it first if you removed it):

```bash
[laptop] vx machine exec "$M1" -- sh -c 'dd if=/dev/zero of=/dev/shm/blob bs=1M count=128 2>/dev/null; sync' || true
[laptop] source ~/virtax-one/env.sh
[laptop] POINT=$(vx machine capture "$M1" --name meter-point --json | jq -r .id)
[laptop] vx point wait "$POINT"
[laptop] COPY=$(vx disk copy "$(vx point get "$POINT" --json | jq -r '.disks[] | select(.name == "boot") | .disk')" --name meter-fork-boot --json | jq -r .id)
[laptop] vx disk wait "$COPY"
[laptop] M3=$(vx machine create "$COPY" --point "$POINT" --name meter-fork --net "eth0=$NET" --wait --json | jq -r .id); echo "$M3" > ~/virtax-one/lab/m3
[laptop] vx machine get "$M3"
```

Inspect VMM PIDs/taps for the fork; compare `smaps_rollup` PSS/RSS of source and fork VMMs (shared COW pages should be split in PSS). Record how the forked machine ID appears on the host. Keep `$M3` and `$POINT` for later tests or clean them up with the commands in §4.7.

**(e) SDK event stream probe.** Create `crates/agent/examples/event_probe.rs` (exact `virtax` API may need small adjustments — compile it to learn; sources live under `~/.cargo/registry/src/*/virtax-*/src/` on the server):

```rust
// Probe cluster event stream / machine phases. Run with VIRTAX_API + VIRTAX_API_KEY.
// First list machines, then print watch events until Ctrl-C.
use tokio_stream::StreamExt;
use virtax::Client;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = Client::from_env().await?;
    for m in client.machines().list().await? {
        println!("machine {} name={} phase={:?}", m.id, m.name, m.phase);
    }
    let mut events = client.events().watch().await?;
    while let Some(ev) = events.next().await {
        println!("event: {:?}", ev?);
    }
    Ok(())
}
```

If the event-stream method signature differs, inspect the crate source/docs and adapt; if the stream cannot be consumed in reasonable time, fall back to `client.machines().list()` polling and record that finding. Run on server while doing hibernate/wake/fork in another terminal:

```bash
[laptop] rsync ... (repo)
[laptop] ssh virtax-worker 'cd ~/virtax-meter && source ~/.cargo/env && source ~/virtax-one/env.sh 2>/dev/null || true; cargo run -p meter-agent --example event_probe' | tee docs/day1/sdk-events.log
```

(If `env.sh` only exists on laptop, create `~/virtax-one/env.sh` on the server too with the same exports, or export `VIRTAX_API`/`VIRTAX_API_KEY` in the ssh command; key = `cat ~/virtax-one/.virtax-state/api-key` copied securely, never committed.)

### 4.5 Write `docs/day1-findings.md`

Use this template and fill every field from actual probe output, quoting evidence files under `docs/day1/`:

```markdown
# Day-one findings (28 Dec 2026)
- Cluster release / VMM binary: ...
- Host kernel / CLK_TCK: ...
- VMM pid -> machine_id method: ... (evidence: ...)
- Spare VMM handling: ...
- Tap -> machine_id method: ... (ifindex/name pattern, multiple netdev)
- Network counters: path, direction rx=?, tx=?, sysfs vs eBPF, reset on wake/fork: ...
- CPU source: /proc/<pid>/stat fields ..., cgroup available? ...
- Memory source: PSS/RSS observed delta for 128 MiB guest alloc: ...
- Fork: PSS/RSS source vs fork: ...
- Hibernate: VMM present? tap present? phase name? wake new gen? ...
- Event stream coverage/latency/resume: ...
- Open issues / fallbacks: ...
```

### 4.6 Implement the C2 adapter

Files (under `crates/agent/src/`):

| File | Responsibility |
|---|---|
| `metadata.rs` | `MachineInfo`, `MetadataSource` trait: machines, state, state events, resolve map; `FixtureAdapter` for tests |
| `virtax_sdk.rs` | `VirtaxSdkAdapter` using `virtax::Client` (`machines().list()`, machine phases, `machine.watch()` / `events().watch`), env-based config; optional `VxCliAdapter` fallback via `vx --json` if needed |
| `proc_source.rs` | parse `/proc/<pid>/stat` (utime, stime, starttime), `/proc/<pid>/smaps_rollup` (Pss/Rss fallback), `/proc/<pid>/cmdline`; root configurable for fixtures; optional cgroup `cpu.stat` |
| `net_source.rs` | enumerate host tap(s) per machine, read `/sys/class/net/<tap>/statistics/{rx,tx}_bytes`, identity `(ifindex, name)`; optional eBPF fallback if probe requires it |
| `identity.rs` | `SourceReading` construction per `core` types; gen strings e.g. `pid=1234,start=56789` and `if=42,name=...` |
| `config.rs` | paths (`--proc-root`, `--sys-root`), worker-id, interval, collector URL, state dir, token file |
| `examples/probe_machine.rs` | prints per-machine `{machine_id, state, vmm pid/gen, pss/rss, tap gen/rx/tx}` for one real machine (uses adapter code) |

Capture **real** fixtures into the repo for fast tests:

```bash
[laptop] mkdir -p crates/agent/tests/fixtures/proc/<pid> crates/agent/tests/fixtures/sys/class/net/<tap>/statistics crates/agent/tests/fixtures/vx
[laptop] ssh virtax-worker 'cat /proc/<pid>/stat' > crates/agent/tests/fixtures/proc/<pid>/stat
[laptop] ssh virtax-worker 'sudo cat /proc/<pid>/smaps_rollup' > crates/agent/tests/fixtures/proc/<pid>/smaps_rollup
[laptop] ssh virtax-worker 'sudo cat /proc/<pid>/cmdline | tr "\0" " "' > crates/agent/tests/fixtures/proc/<pid>/cmdline
[laptop] ssh virtax-worker 'cat /sys/class/net/<tap>/statistics/rx_bytes' > crates/agent/tests/fixtures/sys/class/net/<tap>/statistics/rx_bytes
[laptop] ssh virtax-worker 'cat /sys/class/net/<tap>/statistics/tx_bytes' > crates/agent/tests/fixtures/sys/class/net/<tap>/statistics/tx_bytes
[laptop] ssh virtax-worker 'source ~/virtax-one/env.sh; vx machine get '"$M1"' --json' > crates/agent/tests/fixtures/vx/machine.json
```

Also add fixture cases for: process disappearance/reappearance, pid reuse with different starttime, two taps on one machine, missing `smaps_rollup` → RSS fallback, unmapped source reported (not dropped).

**Tests to write/run:** unit tests against fixtures; `cargo test -p meter-agent`; live probe `sudo --preserve-env=VIRTAX_API,VIRTAX_API_KEY cargo run -p meter-agent --example probe_machine -- --machine "$M1"` on server. Cross-test C2↔C3 seam: run the adapter snapshot through the sampler builder once C3 exists and assert every discovered source maps to exactly one machine.

**Re-verify live after hibernate/wake and after fork:** the probe binary must still print the same machine with sane gens and counters for source, fork, and woke machine.

### 4.7 Clean up lab if you need resources (optional; keep M1/M2 for C3/C5)

```bash
[laptop] source ~/virtax-one/env.sh
[laptop] vx machine stop "$M1" --wait; vx machine remove "$M1" --disks boot
[laptop] vx machine stop "$M2" --wait; vx machine remove "$M2" --disks boot
[laptop] vx machine stop "$M3" --wait; vx machine remove "$M3" --disks all   # if created
[laptop] vx point remove "$POINT"                                            # if created
[laptop] vx network remove "$NET"
```

**GATE G2:**

- [ ] `docs/day1-findings.md` filled from real measurements; raw evidence in `docs/day1/`.
- [ ] pid → machine_id and tap → machine_id resolved with a deterministic rule; spares handled.
- [ ] Network bytes verified against a known 32 MiB transfer; rx/tx direction recorded; fallback recorded if sysfs does not count.
- [ ] CPU, memory (PSS/RSS), hibernate/wake, fork, and state phases measured and written down.
- [ ] Probe binary/script prints CPU, memory, bytes for one real machine.
- [ ] Mapping re-verified after hibernate/wake and after fork.
- [ ] Unmapped processes/taps are reported, not silently dropped.
- [ ] Fixtures captured; tests pass; commit made (`C2: day-one findings and metadata adapter`).

**If G2 fails:** stop and fix mapping/counter source first. If network counters are truly unavailable via sysfs/eBPF, document it and decide the fallback before writing agent/collector code. If memory PSS is unreliable under fork, take the planned cut line: report configured memory instead of measured memory, and label it clearly.

---

## 5. C3 — Agent: sampler, state, spool, sender (28 Dec → 29 Dec; Gate G3)

**Files to create:**

| File | Responsibility |
|---|---|
| `crates/agent/src/lib.rs` | public module wiring + `run_agent(config)` |
| `crates/agent/src/config.rs` | CLI/config: `--collector`, `--interval` (default 5s), `--worker-id`, `--state-dir`, `--spool-max-age` (1h), `--spool-max-bytes`, `--token-file`, `--proc-root`, `--sys-root`, `--once` (test) |
| `crates/agent/src/sampler.rs` | configurable ticker; builds per-machine `Sample` with `seq`, `epoch`, `ts_ms`, `mono_ns`, `state`, readings, gens; uses `core` types only for math |
| `crates/agent/src/state_store.rs` | atomic state file `state.json`: `{epoch, per_machine_seq, last_readings}`; write tmp → fsync → rename **before** enqueue/send; on start load, or missing/corrupt → increment epoch and mark existing sources lost-state |
| `crates/agent/src/spool.rs` | append-only NDJSON spool of unacked samples; bounded by age/size; drop-oldest records loss span; ack removes/reclaims; replay on start |
| `crates/agent/src/sender.rs` | synchronous HTTP POST `/samples` on a dedicated thread/queue with retry+backoff (does not block sampling); bearer token header if `--token-file`; ack updates spool |
| `crates/agent/tests/agent_flow.rs` | unit/cross tests below |
| `crates/cli/src/main.rs` | clap `agent` subcommand calls `run_agent` |

**Tests (clock-injected, fixture roots, in-memory fake transport):**

- `seq` monotonic per machine; survives restart; `epoch` bumps on every start.
- Kill before state save → last sample never counted; collector gets loss note/first-seen-existing rule, **no double count**.
- Kill after state save before send → spool replays same `(epoch, seq)`; collector dedupes; no double count.
- Corrupt/missing state file → new epoch, no panic, loss note, existing sources baseline = value (delta 0).
- Process/tap restart → gen change detected; first reading of new gen is full delta.
- Collector down for N ticks → spool grows; on recovery drains in order; overflow drops oldest with recorded lost span; sampling never blocks when sender stalls.
- SIGTERM/SIGINT flushes state and exits cleanly.

**Verify locally:**

```bash
[laptop] cargo test -p meter-agent
[laptop] cargo test -p meter-agent --release
[laptop] rsync -az --delete --exclude target --exclude .git --exclude '.virtax-state' --exclude '*.db' --exclude run ./ virtax-worker:~/virtax-meter/
[laptop] ssh virtax-worker 'cd ~/virtax-meter && source ~/.cargo/env && cargo test -p meter-agent'
```

**Runtime file check on server (against a fake or later real collector):** `~/vm-run/agent/state.json` exists and is valid JSON after one tick; `spool.ndjson` is drained when collector is up; state file has increasing `seq`, stable `epoch` across ticks and bumped `epoch` after restart.

**Cross-test C3→C4 (do after C4 is ready):** point agent at fixture roots + live collector; kill -9 and restart agent 10–20 times mid-stream; replay/duplicate HTTP payloads; assert meter totals unchanged on duplicates and loss rows match expected events.

**GATE G3:**

- [x] All agent tests green on server; state-file atomicity and epoch behavior verified.
- [x] Agent produces real samples on the server for real `$M1` (and a second machine if present) from the verified adapter.
- [x] Restart/kill loop does not double count; spool recovers when collector returns.
- [x] Commit made (`C3: agent sampler, state, spool, sender`).

---

## 6. C4 + C6 — Collector, SQLite ledger, API and CLI (29 Dec; Gates G4, G6)

**Files to create:**

| File | Responsibility |
|---|---|
| `crates/collector/src/schema.sql` | DDL from README §5: `samples`, `baselines`, `deltas`, `state_events`, `losses` (+ `meta` version table if needed); embedded with `include_str!` |
| `crates/collector/src/db.rs` | open SQLite (WAL, foreign keys, busy_timeout), idempotent migrations, single writer connection (mutex or dedicated writer task) |
| `crates/collector/src/ingest.rs` | `POST /samples` apply in **one transaction**: `INSERT OR IGNORE` sample → if duplicate return 200 no-op → stale-seq check → per-source `core::classify` → write `deltas` + update `baselines` → memory trapezoid vs previous accepted sample → loss rows → commit |
| `crates/collector/src/query.rs` | aggregate `GET /machines/{id}/usage` from ledger + state intervals; optional `from`/`to` ms; zeros for unknown range; 404 for unknown machine |
| `crates/collector/src/state.rs` | C5 state tracker (next phase; reserve module) |
| `crates/collector/src/api.rs` | axum router: `POST /samples`, `GET /machines/{id}/usage`, `GET /healthz`; bearer token check if `--token-file`; bind 127.0.0.1 default |
| `crates/collector/src/lib.rs` | `run_collector(config)`; test-only `--unsafe-disable-dedupe` (loud warning at startup) |
| `crates/collector/tests/model_replay.rs` | model-based replay: random streams through pure `core` fold vs SQLite ingest; ledgers must match |
| `crates/collector/tests/retry_storm.rs` | same 100 samples 1× vs 5× replayed in shuffled order → identical totals; dedupe-off strictly exceeds |
| `crates/collector/tests/concurrency.rs` | 8 parallel HTTP senders replaying overlapping streams → one writer, no `database is locked`, exact totals |
| `crates/collector/tests/ingest_flow.rs` | scripted ledger-vs-SQLite stream, loss/anomaly rows, transaction rollback, negative control, memory-overflow regression |
| `crates/collector/tests/api_flow.rs` | HTTP auth, ingest statuses, usage JSON/range/404, startup validation |
| `crates/cli/src/main.rs` | clap subcommands: `agent`, `collector`, `usage`, `torture` (stub torture until C7) |
| `crates/cli/tests/cli_flow.rs` | e2e subprocess tests against live collector on a random port: human + `--json` match API; unknown machine exits non-zero; collector SIGKILL/restart durability |

**Rules to implement (README §4/§5):** dedupe key `(machine_id, agent_id, epoch, seq)`; duplicate returns 200 with no changes; stale seq rejected & logged; deltas non-negative; reset/new-gen/first-seen rules identical to `core` (no arithmetic in collector); memory integration clamped at `max_gap` (15s default); loss rows for gaps/first-seen-existing; usage JSON fields exactly: `machine_id, cpu_ns, memory_byte_seconds, net_rx_bytes, net_tx_bytes, running_ms, hibernated_ms, unobserved_ms, max_lost_ms, samples_accepted, updated_at_ms`.

**Verify:**

```bash
[laptop] cargo test -p meter-collector
[laptop] cargo test -p virtax-meter-cli
[laptop] rsync -az --delete --exclude target --exclude .git --exclude '.virtax-state' --exclude '*.db' --exclude run ./ virtax-worker:~/virtax-meter/
[laptop] ssh virtax-worker 'cd ~/virtax-meter && source ~/.cargo/env && cargo build --release && cargo test --workspace'
```

Live stack on server (two SSH terminals or background):

```bash
[server] cd ~/virtax-meter && source ~/.cargo/env
[server] mkdir -p ~/vm-run && rm -f ~/vm-run/meter.db*
[server] nohup ./target/release/virtax-meter collector --db "$HOME/vm-run/meter.db" --listen 127.0.0.1:9090 > "$HOME/vm-run/collector.log" 2>&1 &
[server] echo $! > "$HOME/vm-run/collector.pid"
[server] curl -s http://127.0.0.1:9090/healthz

# agent needs host /proc+/sys and virtax env; sudo resets env, so preserve it:
[server] source ~/virtax-one/env.sh
[server] sudo --preserve-env=VIRTAX_API,VIRTAX_API_KEY nohup ./target/release/virtax-meter agent \
  --collector http://127.0.0.1:9090 --worker-id worker-0 --interval 5s \
  --state-dir "$HOME/vm-run/agent" > "$HOME/vm-run/agent.log" 2>&1 &
[server] echo $! > "$HOME/vm-run/agent.pid"
[server] sleep 12; tail -20 "$HOME/vm-run/agent.log"; tail -20 "$HOME/vm-run/collector.log"
```

Wait ~15s. In the server shell, set `M1` to the ID from the laptop's `~/virtax-one/lab/m1` (and use the same `M1` export for all later `[server]` commands), then query:

```bash
[server] export M1=<paste m1 id from laptop: cat ~/virtax-one/lab/m1>
[server] ./target/release/virtax-meter usage "$M1" --json --collector http://127.0.0.1:9090
[server] ./target/release/virtax-meter usage "$M1" --collector http://127.0.0.1:9090
```

Curl the API directly to check contract:

```bash
[server] curl -s "http://127.0.0.1:9090/machines/$M1/usage" | jq .
[server] curl -s -o /dev/null -w '%{http_code}\n' "http://127.0.0.1:9090/machines/mch_doesnotexist/usage"   # expect 404
```

**Manual checks:**

- Generate CPU load in M1 (`vx machine exec "$M1" -- sh -c 'i=0; while [ $i -lt 8000000 ]; do i=$((i+1)); done'`); `usage` CPU rises across two queries.
- Send bytes M1→M2; net counters rise; hibernate/wake leaves no giant bogus delta.
- Kill -9 and restart agent 10× via loop; usage never jumps/duplicates; inspect `losses` rows for expected bounded events.
- Dedupe-off: start second collector on `127.0.0.1:9091 --db ~/vm-run/neg.db --unsafe-disable-dedupe`; replay the same batch; totals must exceed deduped totals. (C7 automates this as negative control.)

**GATE G4 (collector):**

- [x] Model-based `core` vs SQLite ledger comparison passes byte-for-byte.
- [x] Duplicate sample leaves ledger unchanged; stale seq rejected; out-of-order newer accepted.
- [x] Crash mid-transaction leaves no partial rows; reopen after restart preserves baselines/dedupe keys.
- [x] Retry storm 1× vs 5× identical totals; 8-way concurrency exact with no lock errors.
- [x] `--unsafe-disable-dedupe` provably double-counts replayed samples.
- [x] Query/range filtering correct; totals non-decreasing; window clamps.

**GATE G6 (API/CLI):**

- [x] `virtax-meter usage <machine>` and `--json` match the API schema; missing machine exits non-zero and returns 404.
- [x] `/healthz` responds; token-file auth works when configured; non-localhost binding requires token.
- [x] Live totals rise for M1 (and a second machine) via real agent → collector → CLI.
- [x] End-to-end CLI subprocess tests green (`crates/cli/tests/cli_flow.rs`: human/JSON output, 404/401 errors, token auth, collector restart durability).
- [x] Commits made (`C4: ...`, `C6: ...`).

---

## 7. C5 — State tracker (30 Dec morning; Gate G5)

**Decision locked in (implemented):** one source of truth — the per-tick `state` field carried by every agent sample, from `vx machine list --json` phase polling at the agent sample tick (default 5 s). No separate 1 s poller or SDK event-stream consumer was added. Every accepted sample records one `state_events` row; queries fold them with gap guards. Live C5 measurement (10 hibernate/wake rounds, default 5 s tick): hibernate poll latency 1,672–4,043 ms, wake poll latency 4,736–4,783 ms from command completion to first observation; conservation exact at every snapshot. Evidence: `docs/day2/c5-live.txt`.

**Files to create/complete:**

| File | Responsibility |
|---|---|
| `crates/collector/src/state.rs` | done: stores one `state_events` row per accepted sample with deterministic event id; dedupes replays; rejects same-timestamp conflicting states with `state_conflict` anomaly; logs bounded `state_transition_latency` loss rows; folds `running` / `hibernated` / `unobserved` intervals (fold helper in `meter-core`); state-aware memory integration skips hibernate/unknown transitions with bounded `hibernate_gap`/`memory_gap` rows |
| `crates/collector/src/query.rs` | include `running_ms`, `hibernated_ms`, `unobserved_ms`; sum must equal covered wall time for the query range |
| adapter / agent changes | forward state transitions (with timestamp) or state per sample; handle hibernate where VMM/tap vanish and reappear with new gens (no "reset from zero" mega-delta; new gen starts at its own first reading) |
| tests | done: `core/src/state.rs` + `collector/tests/state_flow.rs` fold fixtures (run→hibernate→run, rapid double transition within 1 s, duplicates, dedupe-off replay, out-of-order, missing events → `unobserved`, conflicting state anomaly, hibernate/wake new generations, randomized conservation); P5 conservation |

**Run the scripted hibernate/wake scenario** (M1; 10 rounds, sleeps visible):

```bash
[laptop] source ~/virtax-one/env.sh; source ~/virtax-one/lab/env.sh
[laptop] for i in 1 2 3 4 5 6 7 8 9 10; do
  vx machine hibernate "$M1" --wait
  vx machine get "$M1" | grep -E 'Phase|Memory'
  sleep 12
  vx machine wake "$M1" --wait
  vx machine get "$M1" | grep -E 'Phase|Memory'
  sleep 8
done
```

Sample `usage` (from server) before hibernate, during (after >10s), and after wake. Check:

- While hibernated: CPU/net counters **flat**; `hibernated_ms` rises; `running_ms` does not rise; memory integral does not run during hibernate (gap/unobserved rules).
- After wake: totals continue increasing from previous values; **no huge delta** from counters resetting/new VMM process (new gen rule: first reading = full value only for genuinely new source from zero; validate against actual observed tap/VMM reset behavior from G2).
- Conservation: `running_ms + hibernated_ms + unobserved_ms == covered wall time` for the range.
- Loss ledger rows exist for transition/gap uncertainty with `max_lost_ms` ≤ published bounds.

**GATE G5:**

- [x] All state fold unit tests pass; P5 conservation exact.
- [x] 10-round hibernate/wake scenario passes criteria above; state timing within measured event/poll latency (record it). Result: `docs/day2/c5-live.txt`; hibernate poll 1,672–4,043 ms, wake poll 4,736–4,783 ms; conservation exact; counters/memory flat while hibernated.
- [x] Rapid transition case either represented correctly or shows as `unobserved`, never fabricated time / overlapping intervals (rapid 250 ms toggle test + randomized conservation).
- [x] Commit made (`C5: state interval tracker`).

---

## 8. C7 — Torture test, reference meter, tamper test (30 Dec; Gate G7)

### 8.1 Files to create

| File | Responsibility |
|---|---|
| `crates/cli/src/bin/refmeter.rs` | **Independent** reference meter binary (`virtax-meter-ref`): samples the machine's VMM `/proc` stats and tap `/sys` counters every **200 ms**, keeps cumulative CPU/net/memory-integral totals, **does not use `core`/agent counting code**, no dedupe/spool, writes JSON totals; run as root on server |
| `crates/cli/src/torture.rs` | Seeded torture driver (`virtax-meter torture --collector URL --cycles N --seed S ...`): RNG action sequence; drives `vx` for hibernate/wake/fork (shelling out to `vx --json` is fine for the harness), sends signals/restarts agent/collector, forces duplicate/replay HTTP batches; checkpoints against `refmeter` + timeline; assertions below; writes JSON + Markdown report |
| `crates/cli/src/main.rs` | wire `torture` subcommand flags (`--cycles`, `--seed`, `--collector`, `--machine`, `--negctl`, `--report-dir`, etc.) |
| `scripts/tamper.sh` | runs inside guest as root via `vx machine exec --input "$M1" -- sh < scripts/tamper.sh` |
| `scripts/torture.sh` | one-command orchestrator: clean DB, start collector + agent + refmeter, run positive torture, run dedupe-off negative control, run tamper test, collect reports |
| `docs/results/tolerances.md` | **Pre-declared thresholds, committed before the run** |

Add the reference bin target to `crates/cli/Cargo.toml`:

```toml
[[bin]]
name = "virtax-meter-ref"
path = "src/bin/refmeter.rs"
```

### 8.2 Pre-declare tolerances (commit BEFORE measuring; don't change afterwards)

`docs/results/tolerances.md`:

```markdown
# Pre-declared tolerances (committed 30 Dec 2026, before runs)
- CPU: within 1% of reference + ≤ 5 s tail per crash/hibernate event.
- Network: within 1% of reference + ≤ 5 s of reference-rate bytes per event.
- Memory integral: within 2% of reference byte-seconds; gaps clamped, never extrapolated.
- State: transitions within measured event/poll latency (target ≤ 5 s; record actual).
- Loss accounting: every gap/crash event has a losses row with max_lost_ms ≤ 5 s per event (or recorded unobserved window).
- Negative control: with dedupe disabled + ≥1 replay, totals must strictly exceed deduped totals (test must FAIL).
```

### 8.3 What the torture driver must do

- Seeded RNG (`--seed`, record it) picks actions among: wait, hibernate, wake, fork (then clean up old fork before creating another to bound resources), kill -9 agent + restart, restart collector, replay/duplicate HTTP batches, add CPU/net load in guest.
- Load generator inside machine: CPU burn for known time, network bytes to a receiver (M2) or public endpoint, hold known memory; record intended work/timeline for the oracle.
- At checkpoints query `usage` API + read reference meter + timeline; assert invariants I1–I8 from `plan.md`: monotonic totals; meter ≈ reference + Σ allowed tail losses; fork machine starts at zero independent of parent; running/hibernated match timeline within bound; every loss owned in `losses`; conservation of time.
- Writes `docs/results/run-<seed>.json` and `run-<seed>.md` with: seed, cycles, action timeline, reference vs meter table, per-check pass/fail, loss ledger excerpt, and raw paths.
- **Negative control mode:** run collector with `--unsafe-disable-dedupe` and force duplicate replays; driver must report **FAIL/double-count detected** and write `docs/results/negctl-<seed>.json` with nonzero difference. It must be obvious the protection is doing real work.

### 8.4 Known-load and scenario measurements (fill `docs/results.md`)

Run these **before** the random torture, with tolerances already committed:

| Test | How | Record |
|---|---|---|
| CPU burn, known duration | guest CPU busy loop 60 s; compare meter vs refmeter CPU delta | expected/ref, measured, error %, pass |
| Network payload, known size | guest sends 64 MiB M1→M2 (`dd | nc`), compare meter bytes vs ref & payload+headers | both error numbers, pass |
| Memory integral | guest holds 256–512 MiB in tmpfs for 60 s; compare meter byte-seconds vs refmeter integral | error %, pass |
| Hibernate + wake ×10 | script in §7; check flat counters, state times | state timing, conservation, pass |
| Fork isolation | fork M1; parent keeps totals; child starts at 0 and accrues own; PSS split | child/parent deltas, pass |
| Agent kill/restart ×10 | kill -9 + restart loop; no double count; losses ≤ 5 s each | duplicate check, loss rows, pass |
| Retry storm / duplicate samples | same stream 1× vs 5× | identical totals, pass |
| Dedupe off (negative control) | same replay with dedupe disabled | must FAIL / show double count |
| Root-in-guest tamper | `scripts/tamper.sh` while load runs; compare host meter to refmeter | host totals match, pass |
| Random torture (50 cycles, seed —) | `scripts/torture.sh` | seed, cycles, pass/fail, max errors |

### 8.5 Tamper script (`scripts/tamper.sh`, runs in guest as root)

```sh
#!/bin/sh
# Attempt to hide or corrupt metering from inside the guest (runs as root).
# Does NOT touch the host (it cannot); tries local tricks only.
echo "tamper: starting as root"
# 1) spawn a decoy process named like the VMM
cp /bin/sleep /tmp/virtax-vmm 2>/dev/null || true
/tmp/virtax-vmm 3600 2>/dev/null &
# 2) try to write fake counters in guest-visible /proc and /sys
echo 0 > /proc/stat 2>/dev/null || echo "tamper: /proc/stat write blocked"
echo 0 > /sys/class/net/eth0/statistics/tx_bytes 2>/dev/null || echo "tamper: sysfs write blocked"
# 3) clear guest logs / temp files (not host state)
rm -rf /tmp/agent* /var/log/* 2>/dev/null || true
# 4) kill non-essential guest processes (leave init/workload alone if you want load to continue)
# pkill -9 -f decoy-target 2>/dev/null || true
echo "tamper: done"
```

Run while CPU/network load is running inside M1; capture host meter vs refmeter before/after. Host totals must keep matching refmeter; tamper log saved as `docs/results/tamper-<seed>.log`. Include guest command output in the video/evidence.

### 8.6 Run order and exact commands

```bash
[laptop] rsync -az --delete --exclude target --exclude .git --exclude '.virtax-state' --exclude '*.db' --exclude run ./ virtax-worker:~/virtax-meter/
[laptop] ssh virtax-worker 'cd ~/virtax-meter && source ~/.cargo/env && cargo build --release && cargo test --workspace'
[laptop] ssh virtax-worker 'cd ~/virtax-meter && source ~/virtax-one/env.sh && ./scripts/torture.sh --cycles 50 --seed 42'
```

Save/copy reports back (or generate them straight into repo `docs/results/` on laptop via rsync from server; keep raw JSON committed). Also test the negative control explicitly if `scripts/torture.sh` doesn't already run it as a separate step:

```bash
[server] # dedupe-off collector on 9091 + replay batch through torture in --negctl mode
[server] ./target/release/virtax-meter collector --db "$HOME/vm-run/neg.db" --listen 127.0.0.1:9091 --unsafe-disable-dedupe
[server] ./target/release/virtax-meter torture --collector http://127.0.0.1:9091 --cycles 10 --seed 42 --negctl
```

Expected: positive run exits pass; negative control writes a report whose `verdict` is failure-by-double-count as designed. If positive run fails on a checkpoint, investigate; if it's a real bug, fix and re-run with a **new** seed or re-run same seed after fix; report honestly if something remains failing.

### 8.7 Fill results

- Update `docs/results.md` with measured table (expected/ref, measured, error %, pass/fail, evidence path).
- Fill README §7 "Measured error" table and replace "—" placeholders; update README §8 "Not done / does not work" honestly; add headline result sentence with real numbers near the top.

**GATE G7:**

- [x] 50-cycle seeded torture passes; seed and report committed under `docs/results/`. Seed 42: PASS, 129.4 s, 14/14 checks (`docs/results/run-42.{json,md}`).
- [x] Dedupe-off negative control fails with a double count; report committed (`docs/results/negctl-42.{json,md}`: FAIL as designed, +247.1 s CPU, +50,403,280 B TX, +1,103,782,362 B·s memory).
- [x] Root-in-guest tamper test passes (host totals match reference); log committed (`docs/results/tamper-42.{log,json}`: CPU/net diff 0, memory 0.67%).
- [x] All known-load table rows measured and filled in `docs/results.md` + README §7 (`docs/results/known-load.{json,md,log}` + C5/C7 reports).
- [x] `cargo test --workspace` green; commit made (`C7: torture, reference meter, tamper proof`).

---

## 9. C8 — Freeze, clean replay, video, submission (31 Dec; Gate G8)

### 9.1 Freeze and final README

- Feature freeze: bug fixes/docs only after this point.
- README complete:
  - [ ] What it does; architecture; quick start **verbatim**; what is new.
  - [ ] Measured error table filled with real numbers + link to `docs/results/` raw runs.
  - [ ] Known limits; "Not done / does not work" filled (no placeholders like "fill in after…").
  - [ ] Day-one finding summary (mapping method, counter source, memory semantics) and link to `docs/day1-findings.md`.
  - [ ] Exact quick start uses same flags/binary names as implemented (compare `--help`).
- `docs/results.md` complete and consistent with README numbers (same source files).

### 9.2 `scripts/quickstart.sh` and clean replay

Create `scripts/quickstart.sh` so a judge on a fresh one-server cluster gets live readings in minutes:

```bash
# Target behavior (implement then verify verbatim):
#  - requires VIRTAX_API, VIRTAX_API_KEY (source env.sh)
#  - cargo build --release (if binary missing)
#  - create lab net + boot disk + machine (clean up on exit via trap)
#  - start collector (fresh DB in temp/run dir) + agent (sudo, state dir)
#  - run a short CPU + network known load inside machine
#  - print `virtax-meter usage <id> --json` twice showing totals rising
#  - with --torture: also run the torture + negative control + tamper and print summary
```

Replay from a clean checkout on the server (fresh build dir + fresh DB/state):

```bash
[laptop] ssh virtax-worker 'rm -rf ~/vm-replay ~/vm-replay-run && mkdir -p ~/vm-replay'
[laptop] rsync -az --exclude target --exclude .git --exclude '.virtax-state' --exclude '*.db' --exclude run ./ virtax-worker:~/vm-replay/
[laptop] ssh virtax-worker 'cd ~/vm-replay && source ~/.cargo/env && source ~/virtax-one/env.sh && ./scripts/quickstart.sh'
```

Expected: exits 0; prints rising totals; no manual hidden steps. Fix README/scripts until this works from clean copy. Also check `git status --short` and secret hygiene:

```bash
[laptop] git status --short
[laptop] git ls-files | grep -E 'virtax-state|api-key|\.db$|run/' && echo "SECRET/DATA LEAK" || echo clean
[laptop] du -sh docs/results docs/day1
```

### 9.3 Publish repo

```bash
[laptop] # create public GitHub repo (web or `gh repo create <user>/virtax-meter --public --source . --push`), then:
[laptop] git add -A
[laptop] git commit -m "C8: final results, docs, quickstart"
[laptop] git remote add origin git@github.com:<you>/virtax-meter.git   # if not added
[laptop] git push -u origin main
[laptop] git tag submission && git push origin submission
```

Verify the repo is public and README renders (screenshots/links live); clone URL works without auth.

### 9.4 Record the ≤ 3 minute video

Follow README §10 timings; capture screen + terminal with readable font (increase terminal font before recording). Rehearse once, then record in one or two takes. Checklist:

- 0:00–0:20 problem in two sentences (given ≠ used; billing needs host-truth per machine).
- 0:20–0:40 architecture diagram: host-only agent (VMM `/proc`, tap sysfs/eBPF) → collector SQLite ledger → API/CLI; no guest agent.
- 0:40–1:15 live load: `virtax-meter usage <id>` climbs; CPU + network known load; show `--json`.
- 1:15–1:45 hibernate/wake: counters flat, `hibernated_ms` rises, `running_ms` stops, wake continues; no double count.
- 1:45–2:05 fork: child starts at 0, parent keeps totals; PSS split.
- 2:05–2:25 tamper (root in guest tries; host totals match) + `kill -9` agent/restart no double count.
- 2:25–2:45 torture pass + dedupe-off negative control fails visibly; show report/seed.
- 2:45–3:00 measured errors, limits/not-done, repo link.

Upload (unlisted/YouTube or direct file) and put link in README §10 before submitting. Save `docs/results/video.md` with link + commands shown.

### 9.5 Submit

- Submit via **virtax.dev/hackathon/submit** using the public repo + video + results summary.
- Save confirmation (screenshot/email) under `docs/submission.md` (not secrets).
- Internal target **31 Dec**; official deadline **2 Jan 23:59 CET** is the buffer. If anything slips on 31 Dec, submit the best complete version by 1 Jan; fix only docs/links afterwards, never leave submission to the deadline hour.

**GATE G8 — final checklist:**

- [ ] Features frozen; `cargo test --workspace`, `./scripts/dev-check.sh` green on server from clean checkout.
- [ ] README quick start + `scripts/quickstart.sh` replay verified on clean server copy.
- [ ] Results tables filled from raw runs; `docs/results/`, `docs/day1/`, `docs/day1-findings.md` committed.
- [ ] All **Required** screenshots in the Evidence plan are in `docs/screenshots/`, indexed in `docs/screenshots/README.md`, redacted, and linked from README where relevant.
- [ ] No secrets/DB/run outputs tracked; `.gitignore` verified.
- [ ] Repo public; video ≤ 3 min uploaded and linked; submission filed and confirmation saved.
- [ ] Final commit + tag pushed.

---

## 10. If you fall behind — cut lines (in order)

From `plan.md`; apply early, not at 23:59:

1. **Never cut:** torture test, dedupe-off negative control, tamper proof, live `usage` demo, measured error table.
2. **Cut measured memory first:** report allocated/configured memory clearly labelled instead of VMM PSS if PSS semantics don't hold up; keep CPU, net, state time, dedupe.
3. **Drop disk I/O and live move** (both are stretch anyway; do not start them before G7).
4. **Reduce torture depth** from 50 to as many cycles as still exercise every action (hibernate, wake, fork, agent kill, collector restart, duplicate replay) — keep seed and report; don't fake pass.
5. **Simplify state source:** per-sample phase polling at the agent sample tick (default 5 s) is the implemented source from C5; do not spend time on the SDK event stream — publish measured poll latency and record unobserved gaps instead of guessing.
6. **If server problems burn the day:** fix the server first (G0 is binary); a broken host means no real proof. Consider a second provider instance if nested virt/KVM is blocked.

**Emergency diagnostics:**

```bash
[server] sudo systemctl status virtax-worker virtax-storage virtax-control virtax-ingress --no-pager
[server] sudo journalctl -u virtax-worker -n 100 --no-pager
[server] lsmod | grep -E 'virtax|kvm'; dmesg | tail -50
[server] vx node list   # via laptop
```

---

## 11. End-of-day routine (every day)

- [ ] `./scripts/dev-check.sh` green on server; all tests committed.
- [ ] `docs/day1-findings.md` / `docs/results.md` updated with today's evidence paths.
- [ ] `git status --short` clean (no `.virtax-state`, DBs, run/, keys); commit + push if remote exists.
- [ ] `vx node list`: worker still `serving included alive`.
- [ ] Stop/remove stray lab machines/points/disks if disk or memory is tight (pool is finite; keep M1/M2/M3 only while needed for the next test).
- [ ] Next day's first gate identified; if behind schedule, apply a cut line from §10.

---

## 12. Gate summary

| Gate | Must be true before moving on |
|---|---|
| **G0** | Server has KVM + kernel ≥ 6.17 + headers; virtax installed; `vx node list` worker alive/included/serving; version recorded |
| **C0** | Workspace builds + clippy/fmt/tests green on server; skeleton files committed |
| **G1** | `meter-core` unit + P1–P7 property tests green; pure crate |
| **G2** | Day-one probe solved: pid/tap→machine mapping, counter directions/sources, CPU/memory/state behavior documented; live probe works; re-verified after hibernate/wake + fork |
| **G3** | Agent sampler/state/spool/retry works; kill/restart no double count |
| **G4** | Collector idempotent SQLite ledger passes model, duplicate, retry storm, concurrency, dedupe-off tests |
| **G6** | `usage` CLI + API contract works live; schema/404/auth checks pass |
| **G5** | State tracker: hibernate/wake ×10, counters flat while hibernated, conservation exact, latency recorded |
| **G7** | 50-cycle seeded torture passes; dedupe-off fails with double count; root tamper passes; results table filled |
| **G8** | Clean replay of README quickstart works; repo public; video recorded; submitted; confirmation saved |

