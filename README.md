# virtax-meter

Host-side, per-machine usage metering for [virtax](https://virtax.dev).

> **Status:** design + build plan (hackathon, 27 Dec – 31 Dec 2026). Implementation is starting now.
> Measured numbers are intentionally left as `—` until the 30 Dec correctness run; nothing is claimed before it is measured.

`virtax-meter` measures what each machine on a virtax worker actually consumed — CPU time, memory over time, network bytes, running time and hibernated time — and serves the totals through a small API and CLI.

It runs **only on the host**. Nothing is installed inside the machine, so the machine being billed cannot fake or hide its own numbers.

---

## 1. Problem

Teams that sell or share machines on virtax need to know what each machine actually used, to bill it or charge it back. There is no per-machine usage metering in virtax: its usage report counts what machines were given, and the monitoring docs list no per-machine metrics.

A usable total must stay correct when a machine:

- hibernates and wakes,
- is forked (cloned) into a new machine,
- and when the meter itself crashes or is restarted, or samples are duplicated/retried.

### Cross-check of what virtax already has (docs, 27 Dec 2026)

Checked against `docs.virtax.dev` and the `boxd-sh/virtax` README, so the gap is stated precisely:

- **Hourly usage report** (`vx usage-reports`): anonymous cluster-wide *counts and sizes* sent to boxd. `machineMemory` is explicitly "what they were given, never what they use". It is not per-machine and not time-based usage.
- **Capacity commands** (`vx node get`, `vx cluster totals`): host/worker-level memory given/in use/put away and pool usage. Per worker, not per machine, and no CPU-time or bytes counters.
- **OpenTelemetry** (`[cluster.telemetry]`): host-level metrics, traces and logs. `virtax-vmm` "sends traces and logs only". The four Grafana dashboards are cluster/worker level (compute pressure, storage pool, ingress); none reports per-machine usage.
- **Roadmap / hackathon fit**: the README roadmap lists "more integration points … custom API endpoints, **metering**", and the hackathon ideas list "Integration points: eBPF programs, a placement plugin, **metering**, a custom API endpoint". The README also says "the tenant model and the billing on top are yours". So this project builds exactly an integration point virtax asks for.
- **Implications for the design** (verify on day one):
  - Networking on workers is **eBPF-based** ("no bridges and no VLAN per network"); inter-worker traffic is Geneve on `virtax-net-tun`. The internals docs say each net device is a **tap on its worker** with an eBPF program on that tap, so start with the tap's sysfs counters (`/sys/class/net/<tap>/statistics/{rx,tx}_bytes`) and verify on day one that they count all traffic (check tc/eBPF stats as fallback).
  - A **Rust SDK exists** (`virtax` on crates.io, async on tokio) plus a gRPC Control API, Python and TypeScript SDKs. Metadata changes and state events can come from the SDK's cluster event stream (`client.events().watch`, `machine.watch()`), with polling as fallback.
  - Forked machines share the point's memory copy-on-write via virtax's own kernel module, and workers can move machine memory to a put-away file. PSS (not RSS) is required for fair per-machine memory, and host-resident memory is the right billing basis for chargeback (not guest "used" memory).

## 2. Solution

One agent per worker reads the host's own counters every 5 seconds, maps each VMM process and each tap to a machine ID, and ships numbered samples to a collector. The collector applies each sample **at most once** inside a single SQLite transaction, integrates memory over time, tracks state intervals, and records every quantity that could be lost together with its upper bound.

Why this is different from other metering entries:

- **Host-side only.** The guest cannot tamper with its own numbers, even as root inside the machine.
- **Exactly-once by construction.** At-least-once delivery + sequence numbers + a dedupe key in the same transaction as the delta. Retries and restarts cannot double count.
- **Honest about loss.** Usage between the last sample and a crash/hibernate is bounded and reported per event (target: ≈ 5 s per event).
- **Proven by torture test.** A randomized test hibernate/wakes, forks, kills the agent and checks totals against a high-frequency reference meter, including one deliberately broken run (dedupe off) that must fail.

### Scope

| | |
|---|---|
| **In scope** | CPU time, memory over time (byte-seconds), network bytes (rx/tx), running time, hibernated time |
| **Stretch, in order** | Disk I/O, then live move to a second server |
| **Out of scope** | Dashboards, pricing screens, invoices |

### Success criteria

1. CPU and network totals are within a published error margin that we measure.
2. Repeated hibernate, wake, fork and agent restarts never count usage twice.
3. Any usage that can be lost is stated with an upper bound.
4. As root inside a machine, trying to hide usage does not change host totals.

---

## 3. Architecture

```
┌───────────────────────────── worker (x86-64 Linux, KVM) ─────────────────────────────┐
│                                                                                        │
│   virtax VMM processes                 host-side net devices (eBPF)                    │
│   /proc/<pid>/stat                     tap sysfs or tc/eBPF byte counters             │
│   /proc/<pid>/smaps_rollup                     │                                       │
│          │                                     │                                       │
│          └──────────────┬──────────────────────┘                                       │
│                         ▼                                                              │
│            virtax-meter agent  (one per worker, samples every 5 s)                     │
│              · maps pid + tap → machine_id                                             │
│              · per-source identity + generation, seq, epoch, monotonic clock           │
│              · atomic state file (last readings) + bounded NDJSON spool                │
│                         │  HTTP POST /samples  (at-least-once, retries)                │
│                         ▼                                                              │
│            virtax-meter collector                                                      │
│              · single SQLite writer (WAL)                                              │
│              · idempotent apply: dedupe key → reject dup → delta → ledger              │
│              · state tracker: running / hibernated intervals                           │
│              · loss ledger (itemised, bounded)                                         │
│              · HTTP: POST /samples, GET /machines/{id}/usage                           │
└────────────────────────────────────────────────────────────────────────────────────────┘
          ▲                              ▲
          │ machine list / state         │ virtax-meter usage <machine>
          │ (vx CLI or REST, day-1 check)└─ CLI → HTTP
          └── virtax control plane
```

### Components

| Component | What it does | Hard part |
|---|---|---|
| **Agent** (one per worker) | Reads CPU and memory per VMM process and bytes per tap, every 5 s | Mapping each process and tap to a machine ID |
| **Collector** | Takes numbered samples and adds only the differences | Counting each sample exactly once |
| **State tracker** (inside collector) | Records running and hibernated intervals | Catching quick state changes |
| **API and command** | `GET /machines/{id}/usage`, `virtax-meter usage <machine>` | Keeping it small |
| **Torture test** | Randomly hibernates, wakes, forks and kills the agent, then checks totals | Knowing the right answer to compare with |

### What is read on the host (verified on day one, 28 Dec 2026)

Full evidence is in [`docs/day1-findings.md`](./docs/day1-findings.md) and raw captures in `docs/day1/`.

| Metric | Source | Verified behaviour |
|---|---|---|
| CPU time | `/proc/<pid>/stat` fields `utime+stime` (14+15) × 10 ms at `CLK_TCK=100` | A 3 s guest busy loop moved the VMM's `utime` by +302 ticks (3.02 s). All VMMs share the worker's cgroup, so `/proc/<pid>/stat` is the per-VMM source. |
| Memory | `/proc/<pid>/smaps_rollup` → total `Pss:` (preferred), `Rss` fallback | Writing 200 MB to guest `/dev/shm` raised host VMM PSS from 114,233 kB to 315,485 kB (+201,252 kB). On kernel 7.0 most guest RAM appears in `Pss_File`, so use total `Pss`, not `Pss_Anon`. A capture/fork leaves restored memory lazily resident, so each VMM reports its own smaller baseline. |
| Network bytes | Host tap `/sys/class/net/<tap>/statistics/{rx,tx}_bytes`, keyed **per device** | A known 100,000-byte TCP send from M1 to M2 added 101,040 bytes to M2's host-tap `tx` and 1,040 ACK bytes to M1's `rx`. **Host `rx` = machine TX (guest send); host `tx` = machine RX (guest receive).** Sysfs counted it; no eBPF fallback was needed. Counters reset when a tap is recreated. |
| Process identity | `pid` + `starttime` (`/proc/<pid>/stat` field 22) | Hibernate exits the VMM; wake promotes a spare with a new PID. PID reuse with a new starttime is a new generation. |
| Tap identity | `ifindex` + tap name | Hibernate removes the tap; wake reuses the same name with a new ifindex and counters reset to zero. |
| Tap → machine mapping | Worker journal (`journalctl -u virtax-worker`): `the tap carries its net tap=virtax-x...` inside the `virtax.machine.id=mch_...` span binds the tap; `the tap is gone tap=...` retires it | VMM → tap is read from `/proc/<pid>/fdinfo/<fd>` `iff: virtax-x...` for the VMM's `/dev/net/tun` fd. VMMs with no tap fd are pre-started spares and are never counted. |
| Machine state | `vx machine list --json` phase polling once per agent sample tick (default 5 s) | Observed phases: `running`, `paused`, `hibernated`, `stopped`. `running` and `paused` map to `Running` (paused keeps VMM, tap and resident memory); `hibernated` maps to `Hibernated`; other phases map to `Unknown`/unobserved. Every accepted sample carries the phase at sample time; the collector folds those observations. Polling (not the SDK event stream) is the verified source of truth, so transition timing is bounded by the sample interval. |

> **Day-one mapping rule (implemented in `meter-agent`):**
> 1. Find `virtax-vmm` processes by `argv[0]` basename (not substring — the worker's argv also mentions `virtax-vmm`).
> 2. Read `iff:` from their `/proc/<pid>/fdinfo/*` entries; a VMM with no `iff:` is a spare.
> 3. Map each tap to `virtax.machine.id` using the worker journal lines above (ANSI escapes stripped).
> 4. Join with machine phases from `vx machine list --json`; report any VMM/tap that does not resolve uniquely as `unmapped_pids` / `unmapped_taps` rather than dropping or guessing it.
>
> On the worker host, `vx` is not part of the server install: install the Linux client with `install-vx.sh` (to `~/.local/bin/vx`) and provide `VIRTAX_API` + `VIRTAX_API_KEY` (e.g. `VIRTAX_API=10.128.0.2` locally on the worker). The agent's `--vx-bin` flag selects the binary.

---

## 4. Counting rules

These rules are the core of the project and live in `meter-core` as pure functions with property tests.

**Identities**

- A **machine** is a virtax machine ID. A **source** is one billable counter stream: a VMM process (CPU, memory) or a tap (rx/tx). Each source has a **generation**: process = `(pid, starttime)`, tap = `(ifindex, name)`.
- The agent has a stable `agent_id` and an `agent_epoch`. `epoch` increments on every agent start and is persisted with its state.
- Every sample is numbered with a per-`(agent_id, machine_id)` monotonic `seq`.

**Dedupe / exactly-once**

- Dedupe key: `(machine_id, agent_id, epoch, seq)`.
- The collector inserts the sample, applies deltas, updates baselines and writes loss entries **in one SQLite transaction**.
- If the dedupe key already exists, the sample is acknowledged and **nothing is changed** (idempotent retry).
- A sample with `seq` older than the newest applied sample for that key (out of order) is rejected and logged; newer samples are processed normally.
- Result: delivery is at-least-once, application is at-most-once ⇒ effectively exactly-once.

**Counter deltas**

- For each accepted sample and each source:
  - Counter value **lower** than baseline → treat as restarted from zero: `delta = value`, record an anomaly.
  - Source **generation changed** (new process/tap) → new source starts at zero: `delta = value` (first reading is real usage since source creation).
  - Source unchanged, value ≥ baseline → `delta = value − baseline` (use checked/u128 arithmetic).
  - **First time this source is seen by the collector:**
    - If the agent reports it as newly created → baseline 0, `delta = value`.
    - If it is an existing source with lost agent state (new `epoch` on a source already known) → baseline = value, `delta = 0`, and write a loss entry with bound ≤ 5 s × sample interval + time the source kept running unobserved. We never guess usage we cannot attribute.

**Agent restart**

- The agent atomically persists last readings + `seq` (write temp → fsync → rename) **before** sending a sample, so a restart resumes from the saved baseline and continues the same `seq` sequence.
  - Crash **after** persisting, before sending: the spool replays the sample with the same `seq`; the collector dedupes it if it already arrived.
  - Crash **before** persisting: the sample was never counted; up to one sample interval (≈ 5 s) of usage is lost and recorded as a loss entry.
- If the state file is missing/corrupt: new `epoch`, existing-source rule above, loss entry recorded.

**Memory over time**

- Memory is a gauge, sampled every 5 s. The collector integrates it with the **trapezoid rule** between consecutive accepted samples.
- If the gap between accepted samples exceeds `max_gap` (15 s = 3 intervals), integrate only up to `max_gap` and record the remainder as `unobserved_ms`; never extrapolate across a blind spot.

**Fork**

- A fork is a new machine ID → no baselines, everything starts at zero. The parent continues unaffected.
- Shared copy-on-write pages are split fairly by **PSS**; if PSS is unavailable we fall back to RSS and state that forks can double-count shared pages.

**State intervals**

- **Source of truth:** the `state` field of every accepted agent sample, from `vx machine list --json` phase polling at the agent sample tick (default 5 s). Every accepted sample records one observation in `state_events` inside the same SQLite transaction as the sample.
- **Stable event ID:** `event_id` is a deterministic FNV-1a hash of `(machine, state, ts, agent, epoch, seq)`. Replaying the identical sample hits the primary key and changes neither state events nor totals, even with dedupe disabled.
- **Impossible transitions:** two different states for one machine at the same timestamp cannot come from one host clock. The first observation wins, the conflicting observation is rejected, and `anomalies(kind='state_conflict')` records both states.
- **Fold:** observations are sorted by timestamp; each observation attributes the interval until the next one to its state. `Unknown` counts as unobserved. If a gap exceeds `max_gap` (15 s = 3 default intervals), only one nominal sample interval keeps the previous state and the remainder becomes `unobserved_ms`; a long blind spot (agent/collector outage) is never fabricated as running time. No state time is invented before the first or after the last observation, and `from`/`to` queries clip coverage to the intersection with the observed span.
- Running and hibernated time are accumulated **separately**; counters are expected to stay flat while hibernated. If a counter rises while state = hibernated, the hard calculation still counts the counter (usage is usage) and an anomaly is logged.
- **Conservation:** `running_ms + hibernated_ms + unobserved_ms = covered wall time` for every range (exactly, with saturating overflow guards).
- **Memory across state changes:** the memory gauge is integrated only across `Running → Running` intervals. A `Running ↔ Hibernated` transition leaves that transition interval out of the integral and logs a bounded `hibernate_gap` row (≤ one sample interval × RSS); `Running ↔ Unknown` does the same as `memory_gap`. A hibernated machine's memory integral therefore never runs while it is hibernated, and wake does not create a trapezoid ramp from zero.

**Loss ledger**

Every potentially lost quantity is written to `losses` with reason, timestamp and an upper bound:

| Event | Max loss (CPU/net) | Max loss (memory integral) |
|---|---|---|
| Agent crash before state save | ≤ 5 s | ≤ 5 s × RSS |
| Hibernate/crash between samples | ≤ 5 s | ≤ 5 s × RSS |
| Agent state file lost | ≤ 5 s + unobserved window (recorded) | same |
| Collector down, spool available | 0 (replayed) | 0 |
| Spool overflow (bounded, default 1 h) | recorded per dropped span | recorded |
| State transition timing | ≤ poll interval (default 5 s; C5 measured: hibernate 1.67–4.04 s, wake 4.74–4.78 s) | — |
| State-transition memory gap (`Running ↔ Hibernated`, logged as `hibernate_gap`) | — | ≤ poll interval × RSS |

---

## 5. Data model (SQLite)

```sql
CREATE TABLE samples (
  machine_id TEXT NOT NULL, agent_id TEXT NOT NULL,
  epoch INTEGER NOT NULL, seq INTEGER NOT NULL,
  ts_ms INTEGER NOT NULL, mono_ns INTEGER NOT NULL,
  state TEXT NOT NULL, raw_json TEXT NOT NULL,
  PRIMARY KEY (machine_id, agent_id, epoch, seq)
);

CREATE TABLE baselines (            -- last applied raw reading per source
  machine_id TEXT NOT NULL,
  source TEXT NOT NULL,             -- 'cpu' | 'mem' | 'net'
  source_key TEXT NOT NULL,         -- process gen or tap key
  gen TEXT NOT NULL,                -- process (pid,starttime) / tap (ifindex,name)
  value INTEGER NOT NULL,
  ts_ms INTEGER NOT NULL,
  mono_ns INTEGER NOT NULL,
  PRIMARY KEY (machine_id, source, source_key)
);

CREATE TABLE deltas (               -- append-only usage ledger
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  machine_id TEXT NOT NULL, ts_ms INTEGER NOT NULL,
  cpu_ns INTEGER NOT NULL DEFAULT 0,
  net_rx_bytes INTEGER NOT NULL DEFAULT 0,
  net_tx_bytes INTEGER NOT NULL DEFAULT 0,
  mem_byte_ms INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE state_events (
  event_id TEXT PRIMARY KEY,
  machine_id TEXT NOT NULL, state TEXT NOT NULL, ts_ms INTEGER NOT NULL
);

CREATE TABLE losses (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  machine_id TEXT, reason TEXT NOT NULL, at_ms INTEGER,
  max_lost_ms INTEGER, detail TEXT
);
```

SQLite runs in WAL mode with a single writer connection inside the collector; an aggregate is always the sum of the append-only ledger, so totals are auditable and the demo's numbers can be recomputed from stored samples.

### Sample envelope (agent → collector)

```json
{
  "machine_id": "m-...",
  "agent_id": "worker-1",
  "epoch": 7,
  "seq": 1042,
  "ts_ms": 1798400000000,
  "mono_ns": 123456789000,
  "state": "running",
  "processes": [
    { "gen": "pid=1234,start=56789", "cpu_ns": 123456000, "rss_bytes": 0, "pss_bytes": 52428800 }
  ],
  "taps": [
    { "gen": "if=42,name=vx-abc", "rx_bytes": 1048576, "tx_bytes": 2097152 }
  ]
}
```

### API and CLI

`GET /machines/{id}/usage[?from=<ms>&to=<ms>]` →

```json
{
  "machine_id": "m-...",
  "cpu_ns": 0,
  "memory_byte_seconds": 0,
  "net_rx_bytes": 0,
  "net_tx_bytes": 0,
  "running_ms": 0,
  "hibernated_ms": 0,
  "unobserved_ms": 0,
  "max_lost_ms": 0,
  "samples_accepted": 0,
  "updated_at_ms": 0
}
```

```
virtax-meter usage <machine> [--json] [--collector http://127.0.0.1:9090]
```

Collector binds `127.0.0.1:9090` by default. If agent→collector traffic crosses a network, both sides use a shared bearer token (`--token-file`); TLS is out of scope for the hackathon and the collector should sit on a private network.

---

## 6. Rust implementation

### Workspace layout

```
virtax-meter/
├── Cargo.toml                  # workspace
├── crates/
│   ├── core/                   # pure counting logic: delta, reset, dedupe decision,
│   │                           #   memory trapezoid, state intervals  (no I/O, no async)
│   ├── agent/                  # procfs/sysfs discovery, sampler loop, atomic state, spool, sender
│   ├── collector/              # SQLite store, ingest transaction, state tracker, axum API
│   └── cli/                    # clap binary: agent | collector | usage | torture
├── docs/results.md             # measured error table
├── plan.md                     # component-by-component development + cross-testing plan
└── README.md
```

One release binary, `virtax-meter`, with subcommands:

```
virtax-meter agent     --collector http://127.0.0.1:9090 --interval 5s --worker-id worker-1
virtax-meter collector --db /var/lib/virtax-meter/meter.db --listen 127.0.0.1:9090
virtax-meter usage <machine> [--json]
virtax-meter torture   --collector http://127.0.0.1:9090 --cycles 50 --seed 42
```

### Crates

| Need | Crate | Why |
|---|---|---|
| Async runtime | `tokio` | sampler loop, HTTP, signals |
| HTTP server | `axum` + `serde`/`serde_json` | tiny API surface |
| HTTP client | `ureq` or `reqwest` | simple blocking retry sender on its own thread keeps the sampler loop deterministic |
| SQLite | `rusqlite` (bundled) | sync single-writer, no async pool complexity, WAL + `busy_timeout` |
| Virtax metadata | `virtax` (official Rust SDK, crates.io) | machine list/phases, worker id, cluster event stream; pin to the cluster's release version |
| CLI | `clap` (derive) | subcommands + JSON flag |
| /proc parsing | `procfs` (plus small hand-written parsers where needed) | targeted, cheap |
| /sys reading | `std::fs` + `ip -j -d link` or `rtnetlink` | verify tap mapping first, keep simple |
| Time | `std` `Instant`/`SystemTime` + `libc::sysconf(_SC_CLK_TCK)` | no chrono needed unless formatting |
| Errors | `thiserror` (libs) + `anyhow` (binary) | clear error types |
| Logging | `tracing` + `tracing-subscriber` | structured logs for demo/torture |
| IDs | `uuid` | agent epoch, machine generation |
| Tests | `proptest`, `tempfile`, `assert_cmd` | invariants, fixtures, CLI e2e |

Newtypes (`CpuNs`, `Bytes`, `ByteMs`, `Seq`, `Epoch`) and checked arithmetic in `core` make accidental mixing of units or silent wraparound a compile error. `core` is sync and I/O-free so the counting rules can be property-tested in milliseconds.

### Why Rust (and not Go)

Both languages fit this workload well; this is not a case where one is technically disqualified. The short version:

- **Rust wins on the money code.** Newtypes + exhaustive state enums + no GC make "what is a delta, what is a reset, what is a duplicate" explicit and testable; the counting core is pure and fast under property tests. Single static binary per node with tiny footprint and no runtime to install.
- **Go wins on iteration speed.** Faster compiles, simpler async/HTTP/DB glue, trivial cross-compilation to Linux from macOS. If the 5-day clock is the dominant risk or teammates are stronger in Go, Go is the pragmatic pick.
- **Rust has a first-class SDK.** Virtax publishes `virtax` on crates.io (async on tokio, typed ids, cluster event streams) and a gRPC Control API; Python and TypeScript SDKs exist too. Go has no official SDK and would need to speak gRPC or shell out to `vx`. That tips the SDK question toward Rust, not away.
- **Verdict:** you are fluent in Rust and have chosen it — that is the decisive factor. Stick with Rust. The places Rust could slow a hackathon (compile times, borrow-checker friction in the state tracker) are contained by keeping `core` sync/small, using `cargo check` in the inner loop, and keeping the SQLite layer synchronous. Go would only be the better call if writing speed or team familiarity clearly favored it.

Build on the Linux worker itself (x86-64) — no cross-compilation headaches. If targeting musl later, add it as a stretch only.

### Quick start (collector, agent and usage CLI)

```bash
# Build (on the Linux worker)
cargo build --release

# Terminal 1 — collector
./target/release/virtax-meter collector --db ./meter.db --listen 127.0.0.1:9090

# Terminal 2 — agent (needs read access to host /proc and /sys)
sudo ./target/release/virtax-meter agent \
  --collector http://127.0.0.1:9090 --worker-id worker-1 --interval 5s

# Terminal 3 — query
./target/release/virtax-meter usage <machine-id>
./target/release/virtax-meter usage <machine-id> --json
```

```bash
# Tests
cargo test --workspace
cargo test -p meter-core --features proptest
cargo run --release -p virtax-meter-cli -- torture --collector http://127.0.0.1:9090 --cycles 50 --seed 42
```

---

## 7. Tests and proof

### Unit and cross-component tests

- **Unit (`meter-core`):** deltas, counter reset, duplicate rejection, out-of-order rejection, trapezoid integration, gap clamping, state interval arithmetic.
- **Property tests:** applying a sample twice equals applying it once; totals never decrease; sums match ledger; all accepted deltas are non-negative; `running + hibernated + unobserved = covered time`.
- **Cross tests (no virtax needed):** fake `/proc` + `/sys` fixtures → agent → fake collector; synthetic sample streams with duplicates, retries, reordering, restarts → collector → SQLite → API/CLI. See `plan.md` for the full matrix.
- **Fault injection:** duplicate, reorder, delay, drop, agent crash before/after state save, collector crash mid-transaction, counter reset, new tap/pid, fork, hibernate race.
- **Tamper test:** as root inside a running machine, try to hide usage (kill processes, clear logs, run decoy processes, overwrite local files) and confirm host totals keep rising correctly.

### Torture test and reference meter

A separate high-frequency **reference meter** (200 ms sampling, no dedupe/spool logic, keeps a cumulative total) runs alongside the real meter during the torture test. The torture driver:

1. Starts with a known CPU burner + network sender inside the machine.
2. Randomly hibernates/wakes, forks, kills/restarts the agent, duplicates and replays HTTP requests, and restarts the collector.
3. Compares meter totals to reference totals + allowed tail-loss bounds per event.
4. Runs once with **duplicate protection disabled** (`--unsafe-disable-dedupe` test-only flag): the test must **fail** with a double-count, proving the protection is doing real work.

### Measured error (fill after 30 Dec run)

| Test | Expected / reference | Measured | Published error margin | Pass |
|---|---|---|---|---|
| CPU burn, known duration | — | — | — | — |
| Network payload, known size | — | — | — | — |
| Memory integral (byte-seconds) | — | — | — | — |
| Hibernate + wake (10 rounds, C5 live) | counters flat while hibernated, state times correct | 10/10 rounds: during hibernate running +0 ms, CPU/net/memory +0; `hibernated_ms` +10,001–10,005 ms per round; wake first-reading CPU 110–190 ms, net 0 B; conservation exact at every snapshot (final M1: running 115,122 ms, hibernated 150,128 ms, unobserved 0); poll latency hibernate 1,672–4,043 ms, wake 4,736–4,783 ms; 20 `state_transition_latency` + 20 `hibernate_gap` rows, all bounds ≤5 s; 20 `generation_changed` net anomalies, zero backwards/hibernated-rise anomalies | State timing ≤5 s poll interval; transition memory bounded by ≤1 interval × RSS | ✅ ([`docs/day2/c5-live.txt`](./docs/day2/c5-live.txt)) |
| Fork: child starts at zero, parent continues | — | — | — | — |
| Agent kill/restart (10 rounds) | no double count, ≤ 5 s lost per crash | — | — | — |
| Retry storm / duplicate samples | identical totals with 1× and 5× delivery | — | — | — |
| Dedupe off (negative control) | **must fail** | — | — | — |
| Root-in-guest tamper | host totals unchanged | — | — | — |
| Random torture (50 cycles, seed —) | within reference + bounds | — | — | — |

**Published error margins (to be finalised from the table):** target CPU and network ≤ 1 % + bounded tail loss per crash, memory ≤ 2 % of reference integral, state transitions within measured event/poll latency. Thresholds are fixed before the run, not after.

---

## 8. Known limits and what does not work

Being explicit about this is part of the success criteria. This list will be updated with the final measured numbers.

- **Memory means host-attributed resident memory, not guest "used" memory.** PSS counts shared pages proportionally; VMM overhead and page cache are included; swapped/ballooned pages are not resident. Good for chargeback, not a guest-internal memory report.
- **Sub-5 s memory spikes can be missed** and memory integration is sampled, not exact. CPU and network counters are cumulative, so between samples they are exact; only the tail on process/hibernate/crash is lost (≤ ≈ 5 s per event, itemised in `losses`).
- **State transitions come from per-sample `vx machine list --json` polling, not the SDK event stream.** The phase is read at each agent sample tick (default 5 s), so transition timing is bounded by the sample interval: C5 measured hibernate poll latency 1,672–4,043 ms and wake 4,736–4,783 ms from command completion to first observation. A transition is never overlapped or fabricated; if observations are missing for more than 15 s the uncertain remainder is `unobserved_ms`. The SDK event stream remains the production hardening path for lower latency.
- **Tap mapping depends on the worker journal.** The agent reads tap-to-machine bindings from `journalctl -u virtax-worker`; if the journal is cleared while a tap is alive, that tap is reported as unmapped rather than guessed. A cursor-based reader or control-plane mapping API would be the production hardening.
- **Paused machines count as running.** Pause keeps the VMM, tap and resident memory on the worker while freezing guest execution; CPU/network simply stay flat, while memory and running time continue.
- **Single-worker guarantees only.** Multi-worker, wake-on-another-server and live move are designed for (all keys are by `machine_id`; agent epoch/gen rules handle a source appearing on a new worker) but are **not tested** in this hackathon unless time remains. Live move is a stretch goal.
- **Fork shared-memory fairness depends on PSS**; RSS fallback can double-count shared COW pages.
- **Not hardened against a malicious host root.** The threat model is a malicious guest; the host and collector are trusted.
- **No auth/TLS in the default deployment** beyond a shared bearer token; collector is meant for localhost/private network.
- **Out of scope:** disk I/O (stretch), dashboards, pricing, invoices, historical retention/compaction policy.
- **Not done / does not work:** *fill in on 31 Dec after the README replay and torture run.*

---

## 9. What is new

- First host-side per-machine metering for virtax that a guest cannot influence, covering CPU time, memory over time, network, running and hibernated time in one ledger.
- An idempotent ingest design (dedupe key + baseline update + delta in one transaction) that survives agent crashes, retries, restarts and forks without double counting, with losses bounded and itemised rather than hidden.
- A randomized torture test with a high-frequency reference meter and a negative control (dedupe off must fail), plus a root-in-guest tamper test.
- PSS-based fair accounting for forked/cloned machines.

---

## 10. Hackathon submission

- **Public repo:** this repository (make public before submitting).
- **README:** this file (what it does, how to run it, what is new, results, limits).
- **Results table:** above, filled from the 30 Dec run, raw torture log committed under `docs/`.
- **Video:** ≤ 3 minutes, screen recording, script:

| Time | Show |
|---|---|
| 0:00–0:20 | The problem in two sentences |
| 0:20–0:40 | Architecture diagram and what runs where (host-side, no guest agent) |
| 0:40–1:15 | CPU and network load on a machine, usage climbing |
| 1:15–1:45 | Hibernate and wake: hibernated time counted separately, totals continue |
| 1:45–2:05 | Fork starts at zero; root inside the machine cannot hide usage |
| 2:05–2:35 | Kill and restart the agent; torture test, including duplicate protection off run that fails |
| 2:35–3:00 | Measured error, what does not work, repo link |

- **Submit:** through virtax.dev/hackathon/submit. Official deadline 2 Jan 23:59 CET (3 Jan 04:29 IST); internal submit target 31 Dec.
- **Prep checklist:** register team on the hackathon page; join `#virtax-hackathon` on the boxd Discord and star `boxd-sh/virtax`; x86-64 Linux server with `/dev/kvm` and kernel 6.17+ (`ls -l /dev/kvm`, `uname -r`); install virtax with the one-server guide; `vx node list` shows the server.

Day-by-day build plan and the cross-testing matrix are in [`plan.md`](./plan.md). Ordered commands, file paths and verification gates are in [`RUNBOOK.md`](./RUNBOOK.md).
