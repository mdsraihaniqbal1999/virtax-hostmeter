# Day 1 — discovery findings

_Probe window: 28 Dec 19:10–19:16 UTC; findings written 29 Dec 2026._

Observed on the real single-node virtax worker (`virtax-host`, GCP `n2-standard-2`,
Ubuntu 24.04.5, kernel `7.0.0-1022-gcp`, x86-64). Raw evidence:

Raw evidence in this folder:

- [`g0-host-checks.txt`](./g0-host-checks.txt) — host kernel, KVM and tool checks.
- [`g0-vx-node-list.txt`](./g0-vx-node-list.txt) — single-node cluster is up.
- [`probe.txt`](./probe.txt) — `sudo bash scripts/probe.sh` snapshot after the lab was running.
- [`probe-machines.txt`](./probe-machines.txt) — `probe_machine` example output for M1, M2 and M3 (CPU, PSS, tap bytes, generations, spares/unmapped).
- [`reverify-hibernate.txt`](./reverify-hibernate.txt) — before/while/after probe output and live mapping across a second M1 hibernate/wake.
- [`measurements.txt`](./measurements.txt) — recorded CPU, memory, network, hibernate/wake, fork and pause/resume measurements.
- Captured fixtures under `crates/agent/tests/fixtures/` (real `/proc/14895` M1 VMM, `/proc/14836` M2, `/proc/17727` M3, `/proc/8914` spare, three taps, `vx/machines.json`, worker journal snippet).

## Summary

| Question | Answer |
|---|---|
| Cluster release / binaries | virtax `0.1.25`; `/usr/local/bin/virtax-vmm`, `/usr/local/bin/virtax-worker`; guest kernel `6.18.66` |
| Host kernel / CLK_TCK | `7.0.0-1022-gcp`; `getconf CLK_TCK` = `100` (10 ms ticks) |
| VMM PID -> machine ID | No machine ID in cmdline/environ/cgroup. VMM -> tap via `/proc/<pid>/fdinfo/<tun fd>` `iff: virtax-x...`; tap -> machine via worker journal line containing both `virtax.machine.id=mch_...` and `tap=virtax-x...`. |
| Spare VMM handling | Worker pre-starts spares (e.g. PIDs 8914 and 18012) with **no** `/dev/net/tun` fd. A VMM with no `iff:` is a spare, not a machine; never count it. Worker's own argv contains `--vmm /usr/local/bin/virtax-vmm`, so filter `argv[0]` basename == `virtax-vmm` (not substring search). |
| Tap -> machine ID | Worker journal line `the tap carries its net tap=virtax-x...` inside a `virtax.machine.id=mch_...` span binds the tap; `the tap is gone tap=...` retires it. Tap names are `virtax-x` + 8 hex characters. One tap per machine net device (one NIC in this lab). |
| Network counters | `/sys/class/net/<tap>/statistics/{rx,tx}_bytes` exist and count redirected guest traffic. **Direction is host-tap view:** host `rx` = guest send (machine TX); host `tx` = guest receive (machine RX). Counters reset when the tap is recreated (hibernate/wake, fork). sysfs was sufficient; eBPF fallback not needed. |
| CPU source | `/proc/<pid>/stat` fields 14+15 (`utime+stime`) × 10 ms at CLK_TCK=100. No per-VMM cgroup: all VMMs share `system.slice/virtax-worker.service` (aggregate `cpu.stat` only). |
| Memory source | `/proc/<pid>/smaps_rollup` `Pss:` (bytes = kB × 1024), RSS as fallback. Guest tmpfs allocation of 200 MB raised host VMM PSS by ~201 MB. Configured memory (1 GiB) stays fixed in `vx`. |
| Fork | New machine ID, new VMM PID and new tap (`ifindex` 9); parent unchanged. Forking from a point needs a `vx disk copy` of the frozen boot disk **and** explicit `--net eth0=$NET` to allocate a fresh address. |
| Hibernate | Phase `hibernated`, `on=null`; VMM process exits and tap disappears. |
| Wake | Phase `running`, `on=worker-0`; new VMM PID (a promoted spare), same tap name but **new ifindex** (6 -> 8) and counters reset to 0. Guest process state continues. |
| Pause / resume | Phase `paused` keeps `on=worker-0`, same VMM PID, same tap/ifindex and resident memory; resume returns to `running`. Mapped to `Running` host usage because resources remain resident. |
| Other phases | `stopped` exists; not exercised beyond concept. Transitional/unknown phases map conservatively to `RunState::Unknown` (unobserved). |
| Event stream | Not probed with the Rust SDK during C2; C5 uses `vx machine list --json` phase polling as the verified reconciliation source and can add `client.events().watch`. See open issues. |

## Detailed evidence

### 1. PID / tap / machine mapping

At 19:11 UTC the two lab machines were created:

- M1 `mch_9eb5857f020203808e05` (name `meter-m1`, address `10.64.0.2`)
- M2 `mch_699f7dc83a80252c3bf8` (name `meter-m2`, address `10.64.0.3`)

Worker journal lines (exact shape, abridged):

```text
... virtax.machine{... virtax.machine.id=mch_9eb5857f020203808e05 ...}: virtax_network::network: the tap carries its net tap=virtax-xb7fbf67 index=6 scope=Cluster address=10.64.0.2 made=true ...
... virtax.machine{... virtax.machine.id=mch_699f7dc83a80252c3bf8 ...}: virtax_network::network: the tap carries its net tap=virtax-x6cf21ec index=7 scope=Cluster address=10.64.0.3 made=true ...
```

Process/fd evidence:

- PID 8923 was the M1 VMM: its cmdline was only
  `/usr/local/bin/virtax-vmm --orders /run/virtax/vmm/vmm.18f57fda5a0973e8.sock --storage /run/virtax/storage/blocks.sock`;
  `/proc/8923/fdinfo/29` had `iff: virtax-xb7fbf67`; `/proc/8923/fd/29 -> /dev/net/tun`.
- PID 14836 was the M2 VMM with `iff: virtax-x6cf21ec` (same binary/cmdline shape).
- PIDs 8914 and 14895 (and later 18012) had no tun fd at that moment: worker pre-starts spares. The worker process (PID 8802) also matched `pgrep -f virtax-vmm` because its argv contains `--vmm /usr/local/bin/virtax-vmm`; filtering on `argv[0]` basename avoids this.
- `/proc/<pid>/environ`, cmdline, and cgroup contain no machine ID; every VMM shares `0::/system.slice/virtax-worker.service`.
- `vx machine list --json` carries machine IDs, names, `on` worker and phase, but no PID/tap.

Deterministic rule implemented in `meter-agent`: read VMM `iff:` taps from fdinfo; parse worker journal for tap -> `virtax.machine.id`; join; VMMs with no tap are spares; anything with a tap that does not map uniquely is reported in `unmapped_pids` / `unmapped_taps`.

### 2. Network direction and accuracy

Transferred 100,000 payload bytes over TCP from M1 (`10.64.0.2`) to M2 (`10.64.0.3`) with BusyBox `dd bs=1000 count=100 | nc`. Host tap sysfs deltas:

| Tap | Machine | host rx delta | host tx delta | Meaning |
|---|---|---:|---:|---|
| `virtax-xb7fbf67` | M1 sender | +101,040 | +1,040 | M1 transmitted 101,040 B of frames; received 1,040 B of ACKs |
| `virtax-x6cf21ec` | M2 receiver | +1,040 | +101,040 | M2 transmitted 1,040 B ACKs; received 101,040 B of frames |

So `machine_rx = host_tap.tx_bytes` and `machine_tx = host_tap.rx_bytes`.
Payload + ~1.04% TCP/IP/Ethernet headers explains 101,040 vs 100,000; the tap counts L2 frame bytes including headers.

The taps have `tun type tap pi off vnet_hdr on multi_queue` and both host-side MACs `02:00:0a:40:00:01`; MAC cannot be used to map a tap to a machine. `/sys/fs/bpf/virtax-net` exists with pinned maps (`VIRTAX_TAPS`, `VIRTAX_NAMES`, ...), but sysfs counters worked, so no eBPF counter fallback was needed. The distro `bpftool` wrapper wanted a kernel-specific `linux-tools-7.0.0-1022-gcp` package; direct map dump was not required for the chosen design.

### 3. CPU

M1 VMM 8923 `/proc/8923/stat` fields `14 15` (`utime stime`) before/after a 3-second guest busy loop (`timeout 3 yes > /dev/null`):

```text
before: 173 38
after:  475 38
delta:  +302 ticks = 3.02 s at CLK_TCK=100
```

Fields 14+15 track guest CPU time (plus VMM overhead) at 10 ms resolution. No per-VMM cgroup exists, so `/proc/<pid>/stat` is the CPU source.

### 4. Memory (PSS / RSS)

M1 VMM 8923 `smaps_rollup` during the probe:

| Guest action | Host VMM PSS | Host VMM RSS |
|---|---:|---:|
| Idle after boot | 114,233 kB | 125,760 kB |
| Wrote 200 MB to guest `/dev/shm/blob` (tmpfs) | 315,485 kB | 327,016 kB |
| Removed the 200 MB file | 125,017 kB | 136,552 kB |

The 200 MB guest allocation raised host PSS by 201,252 kB (~201 MB), so the VMM's resident memory tracks guest RAM. After removal ~190 MB was released; the remaining ~11 MB was extra resident/VMM activity. `vx machine get` still reports the configured 1 GiB shape, not usage.

Note on the kernel 7.0 `/proc/<pid>/smaps_rollup`: guest RAM appears largely in `Pss_File` (Pss_Anon was only ~1.6 MB), so the meter uses the total `Pss:` line, never `Pss_Anon`.

### 5. Hibernate, wake, fork, pause

- **Hibernate** `vx machine hibernate M1 --wait` at 19:14:33 UTC (`hibernated` returned at 19:14:35):
  phase `hibernated`, `on=null`; worker logged `a vmm is ended pid=8923` and `the tap is gone tap=virtax-xb7fbf67`; tap disappeared from `/sys/class/net`.
- **Wake** beginning 19:14:45 UTC, done 19:14:48:
  phase `running`, `on=worker-0`; spare VMM PID 14895 took over `virtax-xb7fbf67`; tap name was **reused** but `ifindex` changed **6 -> 8** and counters reset to `rx=0 tx=0`; the guest's `sleep` process was still running. A new spare VMM was started (17727, later promoted to M3).
  A second hibernate/wake check (captured in [`reverify-hibernate.txt`](./reverify-hibernate.txt)) confirmed the rule again: while hibernated the probe reports `phase=hibernated`, `state=hibernated`, no process/tap readings, and the tap disappears; after wake the same machine maps to promoted spare PID 18012 and tap `virtax-xb7fbf67` with **ifindex 10** and zeroed counters. `unmapped_pids` and `unmapped_taps` stayed empty.
- **Fork**: `vx machine capture M1 --name meter-point-m1` at 19:15:15 produced ready point `pnt_d096baeb86e246bb9c0c` with frozen boot disk `dsk_cb9b5851ffe9880ffa52`. Creating directly from the frozen disk failed with `a frozen disk can be copied, and no machine can have it as a block`; after `vx disk copy` to `dsk_710fe76afa1e2c194902` (name `meter-boot3`), creating without `--net` failed with `the devices do not line up with the point the machine is to start from`. Passing `--net eth0=$NET` succeeded at 19:15:34: M3 `mch_94f56446a7683673b558`, address `10.64.0.4`, new tap `virtax-x91d2dbd` ifindex 9, VMM PID 17727 (promoted spare). Parent M1 kept the same machine ID/PID/tap; after capture both M1 and M3 had smaller independent resident VMM memory (M1 PSS ~13.8 MB, M3 ~10.3 MB: restored/captured memory is lazily resident).
- **Pause/resume** on M3: `vx machine pause M3 --wait` returned phase `paused`; VMM PID 17727, tap `virtax-x91d2dbd` and ifindex 9 stayed unchanged, `on=worker-0` remained; `vx machine resume M3 --wait` returned `running`. No new generation.

### 6. Mapping re-verified after hibernate/wake and fork

After wake and fork, the live mapping was:

```text
M1 mch_9eb5857f020203808e05 -> VMM 14895 -> tap virtax-xb7fbf67 (ifindex 8)
M2 mch_699f7dc83a80252c3bf8 -> VMM 14836 -> tap virtax-x6cf21ec (ifindex 7)
M3 mch_94f56446a7683673b558 -> VMM 17727 -> tap virtax-x91d2dbd (ifindex 9)
spares: 8914, 18012 (no tun fd)
```

## Open issues / fallbacks

- **Event stream / state source (resolved in C5)**: `vx machine list --json` polling is the state source of truth, carried as the `state` field of each accepted agent sample (default 5 s tick; no separate 1 s poller or SDK event stream). The Rust SDK `client.events().watch` probe was not completed. C5 measured 10 hibernate/wake rounds live: hibernate poll latency 1,672–4,043 ms and wake 4,736–4,783 ms from command completion to the first state observation; every snapshot conserved time exactly and during-hibernate counters/memory were flat ([`../day2/c5-live.txt`](../day2/c5-live.txt)).
- **Journal availability**: tap -> machine uses the current `journalctl -u virtax-worker` history (89,656 bytes of worker messages at probe time). Persistent journal is present (24 MB archived/active). If journal history is cleared while a tap is alive, that tap is reported as `unmapped` rather than guessed; a restart/recreate of the tap restores mapping via the new journal line. For production hardening, a cursor-based incremental reader or a worker mapping API would be better.
- **Paused state**: mapped to `Running` for state-time accounting because the VMM, tap and memory remain on the worker; CPU/net counters simply stay flat while paused. If a separate paused bucket is wanted later, `To meter-core` `RunState` would need extending.
- **Moving/live move** and multi-worker wake: not tested in single-node lab (out of hackathon proof scope; all keys remain machine-scoped).
- **Disk I/O** stretch goal not probed.
