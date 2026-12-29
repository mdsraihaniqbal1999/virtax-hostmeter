# virtax-meter — build and cross-testing plan (Rust)

Companion to [`README.md`](../README.md). This file is the working plan: **what to build, in what order, with what tests, and how the pieces are cross-tested at every seam.**
Target submit: **31 Dec** (official deadline 2 Jan 23:59 CET). Hardware: one x86-64 Linux server with KVM, kernel 6.17+, virtax installed (`vx node list` works).

---

## 0. Ground rules

1. **Verify on day one, before writing counting code:** how VMM processes and taps map to machine IDs, and whether host process memory (PSS/RSS) reflects guest usage. Everything else depends on this.
2. **Build in component order; each component ships with its own tests and a cross-test at the seam to the previous component.**
3. **`core` is pure.** All counting math lives in a sync, I/O-free library so it can be property-tested in milliseconds.
4. **Fail closed on correctness.** Unknown gaps become `unobserved`, losses go in the loss ledger; never extrapolate or guess.
5. **Cut lines if behind:** keep CPU, network, state time and tests. Fall back to machine-settings memory instead of measured memory. Drop disk I/O (stretch) and live move (stretch). Never drop the torture test or the dedupe-off negative control.
6. **Measure before claiming.** Error thresholds chosen before the 30 Dec run; no numbers in the README until measured.

---

## 1. Language decision: Rust vs Go

The workload: small long-running host daemons, `/proc`+`/sys` parsing, 64-bit counters, time integration, SQLite, a tiny JSON API, CLI, and a chaos test harness.

| | Rust | Go |
|---|---|---|
| Correctness of counting logic | Newtypes, enums, checked arithmetic, exhaustive matches; no nil maps; no data races | Solid, but weaker type-level separation of units/generations |
| Sampling loop | No GC pauses at all | GC pauses negligible at 5 s sampling; irrelevant in practice |
| Deployment | Single static binary, tiny footprint | Single static binary (CGO off), trivial cross-compile |
| Iteration speed | Slower compiles; `cargo check` helps | Fast compiles, simple stdlib HTTP/DB |
| Concurrency | `tokio` (or threads); borrow checker friction in state machines | Goroutines are simplest here |
| SQLite | `rusqlite` (bundled) — synchronous, simple | `database/sql` + driver; needs CGO unless pure-Go driver |
| Virtax SDK | **Official `virtax` crate** (crates.io, tokio) + gRPC Control API; machine list, phases, event stream built in | No official Go SDK; would need gRPC client or shelling out to `vx` |
| Hackathon risk | Compile times, borrow-checker stalls | Team unfamiliarity if not a Go shop |

**Verdict: Rust**, because the author is fluent in Rust and already chose it — fluency outweighs the small stylistic advantages, and Rust's type system genuinely helps the billing-critical core. Rust also has the official `virtax` SDK (`virtax` on crates.io: typed ids, tokio async, cluster event streams), matching the cluster's release version; Go has no official SDK and would talk to the gRPC Control API or shell out to `vx`. Go would be better only if writing speed/team familiarity clearly favored it, or if a teammate who must review code only knows Go. Neither is disqualified.

**Mitigations for Rust risks:**
- Build on the Linux worker itself; no cross-compilation.
- Workspace with a tiny `core` crate; `cargo check` in the inner loop; run `cargo test -p meter-core` constantly.
- Sync `rusqlite` + sync `ureq` sender on a dedicated thread keeps async surface minimal (only the axum server and sampler tick use tokio, or even use threads throughout).
- Use the official `virtax` Rust SDK for machine list/phases/worker and the cluster event stream; pin the crate to the release the cluster runs (docs: crate version matches the release, e.g. `0.1.15`). Shelling out to `vx --json` stays as a fallback adapter behind the same trait.
- Networking is eBPF-based (no bridge/VLAN per network; Geneve via `virtax-net-tun` between workers), but the internals docs say each net device is a **tap on its worker** with an eBPF program on it. Start with `/sys/class/net/<tap>/statistics`; verify on day one that it counts redirected traffic (tc/eBPF stats as fallback) and isolate the source behind a `NetSource` trait.

---

## 2. Component model and interfaces

```
            ┌─────────────────────────────┐
 /proc,/sys │  C2 discovery (MetadataSource)│──virtax Rust SDK / cluster events (vx fallback)
            └──────────────┬──────────────┘
                           │ id maps, machine state
                           ▼
                 ┌──────────────────┐   Sample    ┌──────────────────────┐
                 │ C3 agent         │────────────▶│ C4 ingest + SQLite   │
                 │ sampler, state,  │  HTTP POST  │ (idempotent apply)   │
                 │ spool, retry     │◀─── ack ────│                      │
                 └──────────────────┘             └──────┬───────────────┘
                         uses                          uses│
                 ┌──────────────────┐             ┌───────▼───────────┐
                 │ C1 meter-core    │             │ C5 state tracker  │
                 │ pure counting    │             └───────┬───────────┘
                 └──────────────────┘                     │
                 ┌──────────────────┐             ┌───────▼───────────┐
                 │ C7 torture +     │◀── API ────▶│ C6 API + CLI      │
                 │ reference meter  │             └───────────────────┘
                 └──────────────────┘
```

### Core types (in `meter-core`)

```rust
pub struct MachineId(pub String);
pub struct Seq(pub u64);            // per (agent_id, machine_id)
pub struct Epoch(pub u64);          // increments on every agent start

pub enum SourceKind { Cpu, Mem, Net }

pub struct SourceReading {
    pub kind: SourceKind,
    pub key: String,       // stable within machine: process key or tap key
    pub gen: String,       // process: "pid,starttime"; tap: "ifindex,name"
    pub value: u64,        // cpu_ns / rss or pss bytes / rx or tx bytes
}

pub struct Sample {
    pub machine_id: MachineId,
    pub agent_id: String,
    pub epoch: Epoch,
    pub seq: Seq,
    pub ts_ms: i64,
    pub mono_ns: u64,
    pub state: RunState,          // Running | Hibernated | Unknown
    pub readings: Vec<SourceReading>,
}

pub enum ApplyOutcome {
    Accepted { deltas: Deltas, low_baselines: Vec<LossNote> },
    Duplicate,                  // dedupe key already applied → no-op
    StaleSeq,                   // seq < newest applied → reject
}

pub fn classify(first_seen_gen: Option<&str>, stored_gen: &str, stored_val: u64,
                incoming_gen: &str, incoming_val: u64) -> DeltaRule;
// DeltaRule: Normal{delta} | RestartedFromZero{delta, anomaly} | FirstSource{baseline0}
pub fn integrate_memory(prev: (u64 /*mono_ns*/, u64 /*bytes*/), cur: (u64, u64),
                        max_gap_ns: u64) -> (u64 /*byte_ns*/, u64 /*unobserved_ns*/);
pub fn fold_state(events: &[StateEvent]) -> StateIntervals;
```

Every rule in README §4 is one small pure function here. The agent and collector never do arithmetic on counters themselves.

---

## 3. Components in build order

Build order = dependency order. Each component has **deliverables**, **unit tests**, **cross tests** (seam tests) and an **exit criterion** (done when).

### C0 — Repo, workspace, fixtures (27 Dec, 30–45 min)

**Deliverables**
- `cargo new --lib crates/core`, `crates/agent`, `crates/collector`, `crates/cli` (binary `virtax-meter`).
- Deps pinned: `tokio`, `axum`, `serde`, `serde_json`, `rusqlite` (bundled), `clap`, `procfs`, `ureq`/`reqwest`, `thiserror`, `anyhow`, `uuid`, `tracing`, dev: `proptest`, `tempfile`, `assert_cmd`.
- Fake host fixtures under `crates/agent/tests/fixtures/`: fake `/proc/<pid>/{stat,status,smaps_rollup}`, fake `/sys/class/net/<tap>/statistics/*`, fake `vx` JSON output. Agent takes root paths via config so tests point at fixtures.
- `docs/results.md`, `.gitignore` (`target/`, `*.db*`, spool/state dirs).
- CI-ish local script: `cargo fmt --check && cargo clippy -- -D warnings && cargo test --workspace`.

**Exit:** empty workspace builds and tests green on the Linux worker.

### C1 — `meter-core`: counting rules (27 Dec evening – 28 Dec morning)

**Deliverables**
- `classify()` delta/reset/first-source rules, checked arithmetic, `u128` internals.
- Dedupe decision: given `(last_applied_seq, sample.seq)` and key existence → `Accept | Duplicate | StaleSeq`. Key = `(machine_id, agent_id, epoch, seq)`.
- Memory trapezoid with `max_gap`, producing `(byte_ns, unobserved_ns)`.
- State interval folding: input state events → `running_ms`, `hibernated_ms`, `unobserved_ms` covering full range; handles duplicate and out-of-order events.
- Loss bound helper: given event kind + interval → `max_lost_ms`.

**Unit tests**
- Counter normal delta; lower value with same gen → from-zero delta + anomaly; new gen → full value; first time seen new source → full value; first time seen existing source (new epoch, lost state) → 0 + loss note.
- Duplicate key → `Duplicate`; older seq → `StaleSeq`; newer seq → `Accept`.
- u64::MAX values, zero values, equal values (delta 0).
- Trapezoid: flat, rising, falling, gap ≤ max_gap, gap > max_gap (clamp + unobserved), zero-length interval.
- State: run→hibernate→run, hibernate→run→hibernate in one second, duplicate event ignored, out-of-order sorted by timestamp.

**Property tests (proptest)**
- P1 **Idempotence:** applying any sample twice = applying once (no baseline movement, zero extra delta).
- P2 **Monotonicity:** totals never decrease across any accepted sequence.
- P3 **Non-negative deltas:** every `Accepted` delta has all fields ≥ 0.
- P4 **Additivity:** sum of deltas + final baseline − initial baseline = total raw counter growth (modulo recorded resets).
- P5 **Conservation of time:** `running + hibernated + unobserved == end − start` exactly.
- P6 **Reset safety:** after reset, delta ≤ incoming value, never underflows.
- P7 **Fork independence:** applying a new machine's samples never changes any other machine's state.

**Cross test (C1 ↔ C4 seam, later automated):** replay the same synthetic sample stream through `core` alone and through the SQLite ingest path; ledgers must match byte-for-byte.

**Exit:** all unit + property tests green, including 10k randomized sequences.

### C2 — Host discovery and metadata adapter (day-one verification, 27–28 Dec)

**Deliverables**
- `MetadataSource` trait: `worker_machines() -> Vec<MachineInfo>`, `machine_state(id) -> RunState`, `events() -> stream of phase/state changes`, and `resolve()` returning the pid→machine_id and netdev→machine_id maps.
- `VirtaxSdkAdapter` (official `virtax` crate: `client.machines().list()`, machine phases/worker, `client.events().watch`, `machine.watch()`) + `VxCliAdapter` fallback (`vx --json`) + `FixtureAdapter` (tests).
- `ProcSource`: list `virtax-vmm` processes from `/proc/*/cmdline`; read `stat` (utime+stime, field 22 starttime), `smaps_rollup` (Pss/Rss); optional cgroup `cpu.stat` if virtax provides per-VMM cgroups.
- `NetSource`: enumerate each machine's host-side tap(s) and rx/tx byte counters — start with sysfs `/sys/class/net/<tap>/statistics`, use tc/eBPF stats if the day-one probe shows sysfs misses redirected traffic; identity `(ifindex, name)` per device.
- Mapping strategy chosen **from the day-one findings** (cmdline/env machine id? netdev name/alias? SDK worker + machine join?). No guessing — record the finding in README §3.

**Day-one verification script (`scripts/probe.sh` or a `probe` bin)**
- [ ] Start one machine, run a command in it.
- [ ] `pgrep -af virtax-vmm` → find VMM pid(s); confirm which pid(s) belong to the machine and how to derive its machine id.
- [ ] Find the host tap(s) for the machine's net device(s); compare `/sys/class/net/<tap>/statistics/{rx,tx}_bytes` with `tc` / eBPF maps while sending known bytes; record rx/tx direction and how counters map → machine id.
- [ ] Call `client.events().watch` / `machine.watch()` with the `virtax` Rust SDK: confirm events cover create/hibernate/wake/fork/move and how to resume from an event id; note phase names.
- [ ] CPU load inside: confirm VMM process `utime+stime` rises (and compare with cgroup `usage_usec` if available).
- [ ] Send a file of known size: confirm tap rx/tx rises by ≈ payload + headers.
- [ ] Compare guest-observed memory with host PSS/RSS; note page cache, ballooning, overcommit effects.
- [ ] Hibernate: does the VMM process disappear? What does `vx` report? Where does state transition appear? Same for wake and fork.
- [ ] Record all answers in `docs/day1-findings.md` and update README §3/§8 accordingly.

**Unit tests** (against fixtures): parse real captured `/proc` and `/sys` samples; process disappearance/reappearance; two taps on one machine; multiple processes per machine if applicable; pid reuse with different starttime; missing smaps_rollup falls back to Rss.

**Cross test (C2 ↔ C3 seam):** run the probe's mapping output through the agent's discovery to produce a `MachineSnapshot` for a real machine and for fixtures; assert every discovered process/tap maps to exactly one machine, and unmapped sources are reported (not silently dropped).

**Exit:** a small script/binary prints CPU, memory and bytes for one real machine. Day-one findings written down. Live mapping verified again after a hibernate/wake and after a fork.

### C3 — Agent: sampler, state file, spool, retry sender (28–29 Dec)

**Deliverables**
- 5 s ticker (configurable for tests, e.g. 100 ms) → builds `Sample` per machine with all readings + gens + seq (persisted per machine) + epoch (persisted, bumped on start) + `ts_ms` + `mono_ns` + state from metadata.
- **Write-ahead state:** atomically persist `{epoch, seq, per-machine last readings}` (tmp → fsync → rename) **before** enqueueing the sample for send. On start: load state; if missing/corrupt → new epoch and mark existing sources as lost-state (collector applies first-seen existing rule).
- **Spool:** append-only NDJSON queue (bounded, default 1 h or N MB) for samples not yet acknowledged; retry with backoff; ack removes from spool. Sending does not block sampling.
- Graceful shutdown on SIGTERM/SIGINT: finish current sample, flush state, exit.

**Unit tests** (clock-injected, fixture proc/sys, in-memory fake transport)
- Samples numbered monotonically per machine; seq survives restart; epoch bumps on restart.
- Crash simulation: kill before state save → last sample not in spool → on restart same epoch? (new epoch) baseline rules produce loss note, no double count; kill after state save before send → replay from spool with same seq → duplicate on collector, no double count.
- Corrupt state file → recover with new epoch, no panic, loss note raised.
- Counter drops (simulated restart of process/tap) → new gen detected and reported.
- Collector down for N ticks → spool grows, resumes and drains in order; spool overflow drops oldest and records the dropped span.
- Sampling never blocks when transport stalls (bounded queue).

**Cross test (C3 → C4 with real collector):** agent pointed at fixture root + live collector; kill -9 and restart agent mid-stream ×20; inject HTTP-level request duplication via a tiny proxy or by resending payloads; assert collector totals equal single-delivery totals and loss ledger matches expected events.

**Exit:** live totals rise for two machines through the real agent → real collector; agent survives kill/restart without double count in a scripted 10-round test.

### C4 — Collector: idempotent ingest + SQLite ledger (29 Dec)

**Deliverables**
- `POST /samples` handler → validate → single SQLite transaction:
  1. `INSERT OR IGNORE` sample row; if 0 rows changed → return 200 (duplicate, nothing else touched).
  2. Stale-seq check → reject with logged anomaly.
  3. Apply `core::classify` per source → write `deltas` rows, update `baselines`.
  4. Memory trapezoid vs previous accepted sample → `deltas.mem_byte_ms`, or gap loss.
  5. Loss notes → `losses`.
  6. Commit.
- Schema from README §5, WAL mode, `busy_timeout`, single writer connection (mutex or dedicated writer task), migrations idempotent at startup.
- `GET /machines/{id}/usage` aggregation from ledger (optional `from`/`to` ms range).
- `GET /healthz` for scripts.
- Test-only `--unsafe-disable-dedupe` flag: skips the dedupe insert check so replayed samples double-count. Logs a loud warning on startup.

**Unit tests** (in-memory/temp SQLite)
- Apply → duplicate → apply sequence leaves ledger unchanged on duplicate.
- Out-of-order older seq rejected; newer seq accepted.
- Crash mid-transaction simulation (drop tx without commit, reopen DB) → DB consistent, nothing half-applied.
- Reopen DB after restart → baselines and dedupe keys persist, retries after collector restart still deduped.
- Query returns correct sums, time-window filtering clamps correctly.
- `--unsafe-disable-dedupe` actually double-counts a replayed sample (so the negative control is real).

**Cross tests (C1↔C4, C3↔C4):**
- **Model-based:** run random sample streams (with resets, gens, duplicates, reorders) through `core` reference model and through HTTP ingest; compare full ledger.
- **Retry storm:** send the same 100 samples 1× vs 5× in random order; totals must be identical.
- **Concurrency:** 8 parallel senders replaying overlapping streams; one writer, no "database is locked" failures, totals exact.

**Exit:** README §4 rules demonstrably hold on the SQLite/HTTP path; duplicate test green; dedupe-off test red by design.

### C5 — State tracker (inside collector) (30 Dec morning)

**Deliverables**
- Primary source: the `virtax` cluster event stream (`client.events().watch` / `machine.watch()`) consumed by the collector (or forwarded by the agent); reconciliation fallback: periodic phase poll (`client.machines().list()` or agent samples' state field). Pick one source of truth on day one and document it; record event-stream resume semantics.
- Stores `state_events` with stable `event_id` (e.g., hash of machine+state+transition timestamp bucket) → duplicate events idempotent.
- Folds events into running/hibernated/unobserved intervals on query (or incrementally); rejects impossible transitions with anomaly log.
- Agent keeps reporting while state = hibernated? If the VMM process is gone, CPU/net/mem sources vanish and new gens appear on wake — collector must not report "reset from zero" as usage during hibernation, and state time must cover the gap.

**Unit tests**
- Fold fixtures: run→hibernate→run, rapid double transitions within 1 s, duplicate events, out-of-order events, missing events (→ unobserved).
- Conservation invariant P5 across all fixtures.

**Cross test (C5 ↔ C4 ↔ real virtax):**
- Script: load → hibernate → wait → wake → wait → hibernate → wake. Assert hibernated_ms rises while counters stay flat, running_ms stops while hibernated, wake continues totals, no double count, state timing within poll interval.
- Rapid toggle (if fast enough to race the poller): assert no overlapping intervals and any missed transition shows as unobserved rather than fabricated time.

**Exit:** state times correct on the scripted hibernate/wake run; summed interval coverage = wall time.

### C6 — API + CLI (29–30 Dec, kept small)

**Deliverables**
- `virtax-meter usage <machine> [--json] [--collector URL]` — HTTP GET to collector, human table or JSON.
- Collector routes: `POST /samples`, `GET /machines/{id}/usage`, `GET /healthz`.
- Shared bearer token (`--token-file`) for non-localhost binding; bind 127.0.0.1 by default.
- JSON contract test: schema fields from README §5 (names, integer types, missing machine → 404, unknown range → zeros).

**Unit/cross tests**
- `assert_cmd` CLI e2e against a live collector on a random port with seeded DB: text and JSON outputs match API; non-existent machine exit code non-zero.
- Usage is non-decreasing across two calls during active load.
- `--unsafe-disable-dedupe` run via API shows inflated totals only when replays occur.

**Exit:** `virtax-meter usage <machine>` returns live correct totals; API response matches documented schema.

### C7 — Torture harness, reference meter, tamper test (30 Dec)

**Deliverables**
- **Reference meter** (separate bin/module): samples the same `/proc` + `/sys` sources every 200 ms, keeps cumulative totals, never restarts/dedupes/spools. Independent code path from the agent (own parsers) so a bug in `core` cannot hide.
- **Load generator** in a test machine: CPU burn for known duration; send known byte count; hold known memory. Records exact intended work and timestamps.
- **Event timeline recorder:** timestamps each injected action (hibernate, wake, fork, agent kill, collector kill, duplicate replay) for the oracle.
- **Torture driver** (`virtax-meter torture --cycles N --seed S --collector URL`):
  - seeded RNG chooses actions among {hibernate, wake, fork, kill -9 agent + restart, restart collector, duplicate/replay HTTP batches, wait};
  - at checkpoints queries API + reads reference meter + timeline;
  - assertions: monotonic totals; meter ≈ reference + Σ allowed tail losses; forked machine totals start at 0 and only its own samples affect it; running/hibernated match timeline within poll bound; every loss is in `losses` with bound ≤ 5 s × events.
  - writes a JSON + human report to `docs/results/run-<seed>.json`.
- **Negative control mode:** run with collector `--unsafe-disable-dedupe` + forced duplicate replays → driver must report FAIL (double count detected). CI/demo asserts the failure.
- **Tamper test script:** as root inside the machine, try to hide usage: kill local processes, truncate local logs, run decoy processes named like the VMM, touch fake counter files, clear `dmesg`-visible patterns — confirm host-side totals still match reference.

**Exit:** 50-cycle torture run passes with seed recorded; dedupe-off run fails as expected; tamper test passes; results table filled in README and `docs/results.md`.

### C8 — Packaging, docs, replay, video (31 Dec)

- [ ] Freeze features; bug fixes only.
- [ ] README complete: what it does, how to run, what is new, **measured error table**, known limits / what does not work (no placeholders left).
- [ ] Run the README quick-start steps from a clean checkout on the worker (fresh DB, fresh state dir) — it must work verbatim.
- [ ] Commit torture outputs, day-one findings, and the probe script.
- [ ] Make repo public; record the ≤ 3 min video per README §10; submit at virtax.dev/hackathon/submit.
- [ ] Internal deadline 31 Dec; official 2 Jan 23:59 CET. If anything slips, the official deadline is the real backstop — but aim for 31 Dec.

---

## 4. Cross-testing matrix

Every seam is tested twice: with fixtures (fast, CI) and with real virtax (slow, demo/evidence).

| Seam | What crosses | Method | Key cases |
|---|---|---|---|
| C1 ↔ C4 | Sample → deltas + baseline updates | Model-based replay: pure `core` fold vs SQLite ingest | Reset, new gen, first-seen existing vs new source, duplicates, stale seq, gaps |
| C2 ↔ C3 | pid/tap → machine map, state | Fixture files + captured real `/proc`, `/sys`; live probe | Multiple taps, pid reuse, hibernate (process gone), fork (new process/tap), unmapped source reported |
| C3 ↔ C4 | HTTP samples, retries, spool replay | Fake transport + real HTTP; kill/restart agent; replay proxy | Crash before state save, crash after save before send, corrupt state, collector down, spool overflow |
| C4 ↔ C5 | State observations + source disappearance | Fixture event streams; scripted hibernate/wake on real VM | Rapid transitions, duplicate/out-of-order events, gaps → unobserved |
| C4 ↔ C6 | Usage rows → API JSON → CLI output | Contract tests + `assert_cmd` e2e on seeded DB | Schema fields, 404, empty range, human vs JSON |
| C1/C4 ↔ C7 | Totals vs independent reference | 200 ms reference meter + seeded torture timeline | Duplicate storm, collector restart, agent kill, hibernate overlap, fork isolation |
| C7 ↔ real virtax | Chaos actions → metrics | Full torture run on worker + in-guest load | 50 cycles, dedupe-off negative control, root tamper |
| C1 → C7 (negative) | Dedupe disabled | `--unsafe-disable-dedupe` | Must fail on first replayed batch |

### Fault-injection checklist

| Fault | Injected where | Expected behavior |
|---|---|---|
| Duplicate HTTP delivery | proxy / replay tool | No extra delta (unless dedupe disabled → must double count) |
| Out-of-order delivery | shuffled replay | Older `seq` rejected & logged; newer accepted, no double count |
| Agent SIGKILL before state save | kill loop | ≤ 1 interval lost + loss entry; same-source first-seen rule; no double count |
| Agent SIGKILL after state save, before send | hook/delay in sender | Sample replayed from spool; collector dedupes; 0 extra delta |
| Corrupt/missing agent state | delete/truncate file | New epoch, existing sources set baseline=value, loss entry, no panic |
| Collector SIGKILL mid-transaction | kill loop | No partial apply; after restart, retried sample applies exactly once |
| Counter reset (process/tap recreated) | real fork / tap recreate / fixture | From-zero delta for that generation, anomaly logged |
| New tap on same machine | fixture + real second NIC | New source from zero; other tap baselines untouched |
| Clock jump | test injection | `mono_ns` used for durations; wall clock only for display/range filter; no negative deltas |
| Spool overflow | cap spool size small in config | Oldest dropped with recorded loss span; totals never invented |

### Invariants asserted in tests (and in torture checkpoints)

- **I1** Totals are monotonic non-decreasing per machine.
- **I2** `apply(apply(S)) == apply(S)` for every sample S (idempotence, including on restart).
- **I3** Every accepted delta ≥ 0; ledger sum equals aggregate queried by API.
- **I4** `running_ms + hibernated_ms + unobserved_ms == covered_wall_ms`.
- **I5** Forked machine shares no baseline, ledger row or state with its parent.
- **I6** Every gap or crash event has a `losses` row with `max_lost_ms`, and tail loss per CPU/net/state event ≤ published bound.
- **I7** With dedupe disabled and ≥1 replay, totals strictly exceed the deduped totals (negative control).
- **I8** In-guest root actions never change host-side counter sources or totals.

---

## 5. Day-by-day schedule (mapped to components)

### Tonight, 27 Dec — setup + C0/C1
- [ ] Register team on the hackathon page.
- [ ] Join `#virtax-hackathon` on the boxd Discord; star `boxd-sh/virtax`.
- [ ] x86-64 Linux server (bare metal or nested-virt VM): `ls -l /dev/kvm`, `uname -r` ≥ 6.17.
- [ ] Install virtax (one-server guide); confirm `vx node list`.
- [ ] C0 workspace + fixtures; start C1 pure rules + property tests.

### 28 Dec — C2 (find the numbers) + C3 start
- [ ] Start one machine; find VMM process (`pgrep -af virtax-vmm`) and tap (`ip -d link`); solve both mappings.
- [ ] CPU load → process CPU time rises; known-size transfer → tap counters rise.
- [ ] Check whether process memory (PSS/RSS) reflects machine usage; check hibernate/fork effects.
- [ ] Write `docs/day1-findings.md`; **gate: do not build counting beyond core until mappings are settled.**
- [ ] Probe prints CPU, memory, bytes for one machine.
- [ ] C3 agent ticker + state file + spool.

### 29 Dec — C3 finish, C4 collector, C6 API/CLI
- [ ] Counting logic + unit tests for differences, resets, duplicate samples (C1 done).
- [ ] Collector + SQLite schema + idempotent transaction (C4); retry storm test.
- [ ] Agent 5 s sampling, saved last reading, retry (C3); kill/restart tests.
- [ ] `GET /machines/{id}/usage` + `usage` command (C6).
- [ ] **Done when live totals rise for two machines.**

### 30 Dec — C5 state tracker + C7 proof
- [x] Running + hibernated time counted separately; hibernate/wake, fork, agent restart tests.
- [x] Torture test with seeded random actions + reference meter; 50-cycle pass (seed 42).
- [x] Dedupe-off run fails (negative control).
- [x] Root-in-guest tamper test passes.
- [x] Known loads vs meter; record error table.

### 31 Dec — C8 wrap-up
- [ ] Morning: fixes only, no new features.
- [ ] README complete (results, limits, what does not work); replay README from scratch.
- [ ] Record ≤ 3 min video per README §10 script.
- [ ] Public repo; submit at virtax.dev/hackathon/submit.

**Official deadline:** 2 Jan 23:59 CET (3 Jan 04:29 IST) — buffer for video/replay issues.

---

## 6. Risks and cut lines

| Risk | Likelihood | Impact | Mitigation | Cut line |
|---|---|---|---|---|
| pid/tap → machine mapping unavailable or ambiguous | Medium | Fatal | Day-one probe; fall back to `vx` API join or ifalias; if truly unavailable, map by process start time correlation with create events | Document gap; do not fake mapping |
| Host RSS/PSS ≠ guest memory under fork/overcommit | High | Medium | Label as host-attributed memory; use PSS; publish caveat; fallback to machine-settings allocated memory | Per plan: report allocated memory from settings |
| State transitions missed | Medium | Medium | Primary: cluster event stream via Rust SDK; reconciliation poll (~1 s); record unobserved instead of guessing | Publish measured transition error bound |
| Multi-worker / wake-on-another-server / live move | Medium | Medium | Keys are per `machine_id`; agent epoch/gen rules make handoff safe by design; test only if time after core | Stretch: documented as untested |
| Rust iteration too slow / compile stalls | Low–Med | Medium | Small `core` crate, sync SQLite, threads over heavy async, `cargo check` loop | — |
| Network counters not in sysfs taps (eBPF path) | Medium | High | Day-one probe: tc/eBPF map stats or per-VMM fds; isolate in `NetSource`; worst case count via eBPF hook on the machine's netdev | Document gap if unreadable |
| `virtax` crate version vs cluster release mismatch | Low | Medium | Pin crate version to release (docs versioning); test against cluster `vx cluster version` at startup | Fallback `vx --json` adapter |
| Torture oracle disagreement | Medium | Medium | Independent reference meter (own parsers) + timeline + generous pre-declared bounds; investigate every failure | Publish failing case honestly rather than hide |
| Scope creep (dashboards, pricing) | Low | Medium | Explicit out of scope in README | Drop immediately |

---

## 7. Definition of done (submission checklist)

- [ ] Public repository with Rust workspace, tests green (`cargo test --workspace`).
- [ ] README: what it does, how to run it verbatim from clean checkout, what is new, measured error table, known limits and what does not work.
- [x] Results table + raw torture logs (`docs/results/`) committed.
- [x] Torture test passes with seed; dedupe-off run fails as designed; root tamper test passes.
- [ ] Day-one findings documented (`docs/day1-findings.md`) with mapping method and memory-semantics finding.
- [ ] Video ≤ 3 minutes following README §10 timings.
- [ ] Submitted via virtax.dev/hackathon/submit.
