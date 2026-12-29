# virtax-meter — architecture diagram

> Host-side, per-machine usage metering for **virtax**: CPU time, memory over time (PSS),
> network bytes, running time and hibernated time. **One host agent per worker, no agent inside the guest.**
>
> *Diagrams below use Mermaid; GitHub renders them directly.*

## At a glance

```text
Guest machine (untrusted)
        │
        ▼
virtax-vmm process + host tap on the worker   ──►  host counters: /proc + /sys + worker journal + vx phases
        │
        ▼
virtax-meter agent (host-side, sudo)  ──►  numbered samples over HTTP (retry + spool)
        │
        ▼
virtax-meter collector  ──►  one SQLite transaction per sample: dedupe → delta → baseline → state → loss
        │
        ▼
GET /machines/{id}/usage  ──►  virtax-meter usage <machine> [--json]
```

## 1. System architecture

```mermaid
flowchart LR
    subgraph Guests["Guest machines — untrusted"]
        G1["Machine M1<br/>guest apps + guest root"]
        G2["Machine M2<br/>guest apps + guest root"]
    end

    subgraph Worker["virtax worker host — trusted, x86-64 Linux + KVM"]
        VMM["virtax-vmm process<br/>one per running machine"]
        TAP["host tap per machine<br/>virtax-x... device"]
        PROC["/proc/&lt;pid&gt;/stat<br/>/proc/&lt;pid&gt;/smaps_rollup<br/>/proc/&lt;pid&gt;/fdinfo"]
        SYS["/sys/class/net/&lt;tap&gt;/statistics<br/>rx_bytes / tx_bytes"]
        JOURNAL["worker journal<br/>virtax.machine.id <-> tap"]
        VXCLI["vx machine list --json<br/>phase poll once per tick"]

        subgraph Agent["virtax-meter agent — sudo, one per worker"]
            MAP["Map sources to machine_id<br/>gen = (pid,starttime) or (ifindex,name)"]
            SAMPLE["Sample loop, default 5 s<br/>seq + epoch + mono clock"]
            STATE["state.json — atomic save<br/>last readings, seq, epoch"]
            SPOOL["spool.ndjson — bounded<br/>replay when collector is down"]
        end
    end

    subgraph CollectorHost["Collector — localhost or private network"]
        HTTP["HTTP ingest<br/>POST /samples"]
        TX["Single SQLite transaction<br/>dedupe key: machine + agent + epoch + seq<br/>delta -> baseline -> state event -> loss row"]
        DB[("SQLite WAL<br/>samples, baselines, deltas<br/>state_events, losses")]
        API["Usage API<br/>GET /machines/{id}/usage"]
        CLI["virtax-meter usage &lt;machine&gt;<br/>human or --json"]
    end

    CP["virtax control plane<br/>machine metadata / phases"]

    G1 --> VMM
    G2 -.->|"runs on same worker"| VMM
    VMM --> TAP
    VMM --> PROC
    TAP --> SYS
    TAP --> JOURNAL
    CP --> VXCLI

    PROC --> MAP
    JOURNAL --> MAP
    VXCLI --> MAP
    MAP --> SAMPLE
    SYS --> SAMPLE
    SAMPLE --> STATE
    SAMPLE --> SPOOL
    STATE -.->|"restart resumes"| SAMPLE
    SPOOL -->|"HTTP retry until ACK"| HTTP

    HTTP --> TX --> DB
    DB --> API --> CLI
    CLI -.->|"queries"| API
```

### What runs where

| Layer | Runs on | Reads / writes | Responsibility |
|---|---|---|---|
| **Guest machines** | Inside virtax microVMs | Only their own workloads | Untrusted; never measured from inside, cannot change host counters |
| **virtax worker** | Host | `virtax-vmm`, taps, journal, `vx machine list` | Provides the kernel/process/network truth |
| **virtax-meter agent** | Worker host, `sudo` | `/proc/<vmm>/*`, tap sysfs, worker journal, `vx` CLI | Maps each VMM/tap to a `machine_id`; builds numbered samples; persists state + spool; retries delivery |
| **virtax-meter collector** | Localhost / private server | SQLite WAL file | Applies each sample at most once; integrates memory and state intervals; records every loss bound |
| **Usage API + CLI** | Collector + operator laptop/worker | `GET /machines/{id}/usage` | Returns auditable totals as human text or JSON |

## 2. One sample's path

```mermaid
sequenceDiagram
    autonumber
    participant H as Host sources
    participant A as Agent
    participant S as state.json + spool
    participant C as Collector
    participant DB as SQLite
    participant U as API / CLI

    loop Every sample interval (default 5 s)
        A->>H: read VMM stat/smaps, tap rx/tx, vx phase, journal mapping
        H-->>A: counter values, generations, state
        A->>A: map pid/tap to machine_id; build sample (epoch, seq, state)
        A->>S: atomic state save; append to spool
        A->>C: POST /samples (retry until acknowledged)
        alt New dedupe key
            C->>DB: BEGIN, store sample, compute deltas/baselines/state/losses, COMMIT
            DB-->>C: committed
            C-->>A: ACK accepted
            A->>S: trim delivered spool entry
        else Duplicate key (retry or crash replay)
            C->>DB: key already exists
            C-->>A: ACK duplicate — nothing changed
            A->>S: trim spool entry
        else Collector unreachable
            A->>S: keep entry in bounded spool; retry later
        end
    end

    U->>C: GET /machines/{id}/usage
    C->>DB: SUM(deltas) + fold(state_events)
    DB-->>C: totals + loss bounds
    C-->>U: usage JSON
```

## 3. Why the totals stay correct

| Concern | Mechanism |
|---|---|
| **Exactly-once application** | Delivery is at-least-once; the collector transaction checks `(machine_id, agent_id, epoch, seq)`. A duplicate is acknowledged with **no change**. |
| **Agent crash / restart** | State is saved atomically before sending; a restart resumes the sequence and replays the spool. Missing/corrupt state starts a new epoch and rebaselines existing sources with a recorded loss bound. |
| **Collector crash / restart** | Each sample is one SQLite transaction. Retried samples either commit once or are rejected as duplicates after restart. |
| **Hibernate / wake** | New VMM PID and new tap ifindex form a new source generation; counters start from zero. Hibernated time is tracked separately and counters stay flat. |
| **Fork / clone** | Child is a new `machine_id`, so it has no parent baseline or ledger; both start empty. PSS splits shared copy-on-write pages fairly. |
| **Counter reset / new tap** | A lower value than the baseline or a changed generation is treated as a fresh source starting from zero, with an anomaly logged. |
| **Network direction** | Host tap `rx` = **machine TX** (guest send); host tap `tx` = **machine RX** (guest receive). |
| **Honest loss** | Every possible gap is written to `losses` with a reason and upper bound; long blind spots become `unobserved_ms` and memory is never extrapolated past `max_gap`. |
| **Guest tampering** | All counters are read on the host. Root inside the guest sees only its own namespace and cannot write host `/proc` or tap sysfs counters. |

## 4. Trust and failure boundaries

- **Untrusted:** guest machines and guest root.
- **Trusted:** the worker host, the collector host and their root users; the agent runs with `sudo` to read host `/proc`, `/sys` and the worker journal.
- **Transport:** agent → collector is HTTP with a shared bearer token (`--token-file`) when it crosses a network; default bind is localhost. TLS is out of scope for the hackathon.
- **Bounded failure window:** at the default 5 s tick, a crash or source replacement loses at most about one interval plus the source tail; the loss ledger states the bound per event. Long agent outages are recorded as lost, not invented.

Related docs: [README](../README.md) · [docs index](./README.md) · [measured results](./results.md) · [day-one findings](./day1-findings.md) · [screenshots walkthrough PDF](./screenshots/virtax-meter-screenshots-walkthrough.pdf).
