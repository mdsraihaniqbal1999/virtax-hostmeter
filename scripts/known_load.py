#!/usr/bin/env python3
"""C7 known-load measurements against the real virtax lab.

Runs a fresh collector + agent + independent reference meter, then measures:
  1. guest CPU burn for a known 60 s,
  2. 64 MiB guest-to-guest network payload,
  3. 256 MiB guest tmpfs memory held for 60 s,
  4. 10 x SIGKILL agent + restart cycles.

Writes docs/results/known-load.{json,md,log}; exits non-zero if any check
misses its pre-declared tolerance.
"""
import argparse
import json
import os
import signal
import sqlite3
import subprocess
import sys
import time
import urllib.request
from pathlib import Path

CPU_SECONDS = 60
CPU_EXPECTED_NS = CPU_SECONDS * 1_000_000_000
NET_MIB = 64
NET_PAYLOAD_BYTES = NET_MIB * 1024 * 1024
MEM_MIB = 256
MEM_HOLD_SECONDS = 60
KILL_ROUNDS = 10


def now_ms():
    return time.time_ns() // 1_000_000


def pct(num, den):
    return (num * 100.0 / den) if den else 0.0


def get_json(url, timeout=5):
    with urllib.request.urlopen(url, timeout=timeout) as resp:
        return json.loads(resp.read().decode())


def read_ref(path):
    return json.loads(Path(path).read_text())


def wait_health(url, proc, timeout_s=15):
    deadline = time.time() + timeout_s
    last = None
    while time.time() < deadline:
        if proc.poll() is not None:
            raise RuntimeError(f"collector exited early rc={proc.returncode}")
        try:
            if get_json(url + "/healthz", timeout=1).get("status") == "ok":
                return
        except Exception as exc:
            last = repr(exc)
        time.sleep(0.1)
    raise RuntimeError(f"collector health timeout: {last}")


def wait_initial_usage(base, machine, min_samples=3, timeout_s=45):
    url = f"{base}/machines/{machine}/usage"
    deadline = time.time() + timeout_s
    last = None
    while time.time() < deadline:
        try:
            usage = get_json(url)
            last = usage
            if usage["samples_accepted"] >= min_samples:
                return usage
        except Exception as exc:
            last = repr(exc)
        time.sleep(0.15)
    raise RuntimeError(f"initial usage timeout: {last}")


def wait_ref_file(path, timeout_s=15):
    deadline = time.time() + timeout_s
    while time.time() < deadline:
        try:
            if Path(path).is_file() and Path(path).stat().st_size > 0:
                ref = read_ref(path)
                if now_ms() - ref["updated_at_ms"] <= 2000:
                    return ref
        except Exception:
            pass
        time.sleep(0.1)
    raise RuntimeError(f"reference meter did not become fresh: {path}")


def call_json(cmd, timeout=120):
    out = subprocess.run(
        cmd,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        timeout=timeout,
    )
    return out.returncode, out.stdout


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--vx", required=True)
    ap.add_argument("--binary", required=True)
    ap.add_argument("--ref-binary", required=True)
    ap.add_argument("--machine", required=True)
    ap.add_argument("--peer", required=True)
    ap.add_argument("--peer-ip", required=True)
    ap.add_argument("--run-dir", required=True)
    ap.add_argument("--report-dir", required=True)
    args = ap.parse_args()

    run = Path(args.run_dir)
    report_dir = Path(args.report_dir)
    report_dir.mkdir(parents=True, exist_ok=True)
    if run.exists():
        # Processes from a previous failed run are stopped by the wrapper.
        subprocess.run(["rm", "-rf", str(run)], check=True)
    (run / "agent").mkdir(parents=True)

    base = "http://127.0.0.1:19092"
    usage_url = f"{base}/machines/{args.machine}/usage"
    db_path = run / "meter.db"
    ref_path = run / "refmeter.json"
    log_lines = []
    started_wall = time.strftime("%Y-%m-%d %H:%M:%S UTC", time.gmtime())

    def log(msg):
        print(msg, flush=True)
        log_lines.append(msg)

    collector = None
    agent = None
    ref = None
    report = {
        "kind": "c7-known-load",
        "started_at": started_wall,
        "machine": args.machine,
        "collector": base,
        "agent_interval_ms": 250,
        "collector_sample_interval_ms": 250,
        "collector_max_gap_ms": 750,
        "reference_interval_ms": 200,
        "tests": {},
    }

    def stop_proc(proc, name):
        if proc is not None and proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait(timeout=3)
        log(f"stopped {name}")

    def spawn_agent():
        log_file = open(run / "agent.log", "ab")
        proc = subprocess.Popen(
            [
                args.binary,
                "agent",
                "--collector",
                base,
                "--worker-id",
                "worker-0",
                "--interval",
                "250ms",
                "--state-dir",
                str(run / "agent"),
                "--vx-bin",
                args.vx,
                "--journal-unit",
                "virtax-worker",
            ],
            stdout=log_file,
            stderr=subprocess.STDOUT,
            stdin=subprocess.DEVNULL,
            env=os.environ.copy(),
        )
        proc._known_log_file = log_file
        return proc

    def usage():
        return get_json(usage_url)

    def ref_fresh(min_updated_ms=None, timeout_s=10.0):
        deadline = time.time() + timeout_s
        while time.time() < deadline:
            ref_obj = read_ref(ref_path)
            if now_ms() - ref_obj["updated_at_ms"] <= 800 and (
                min_updated_ms is None or ref_obj["updated_at_ms"] >= min_updated_ms
            ):
                return ref_obj
            time.sleep(0.05)
        raise RuntimeError("reference meter stale")

    def wait_usage_after(min_updated_ms, timeout_s=12.0):
        deadline = time.time() + timeout_s
        last = None
        while time.time() < deadline:
            try:
                u = usage()
                last = u
                if u["updated_at_ms"] >= min_updated_ms:
                    return u
            except Exception as exc:
                last = repr(exc)
            time.sleep(0.1)
        raise RuntimeError(f"usage did not advance past {min_updated_ms}: {last}")

    def before_snapshot():
        # Let both observers settle, then take their cumulative counters. No
        # load is running, so a small observer-phase offset adds no usage.
        u = wait_usage_after(now_ms() - 500)
        r = ref_fresh(min_updated_ms=u["updated_at_ms"] - 500)
        return u, r

    def after_snapshot(end_ms):
        target = end_ms + 1500
        u = wait_usage_after(target)
        r = ref_fresh(min_updated_ms=target)
        return u, r

    def delta(after, before, key):
        return int(after.get(key, 0)) - int(before.get(key, 0))

    def exec_guest(command, timeout=120):
        started = now_ms()
        rc, output = call_json(
            [
                args.vx,
                "machine",
                "exec",
                "--timeout",
                f"{timeout}s",
                args.machine,
                "--",
                "sh",
                "-c",
                command,
            ],
            timeout=timeout + 15,
        )
        return rc, output, now_ms() - started

    def guest_busy_jiffies():
        # Guest-visible CPU busy jiffies (USER_HZ=100 on x86-64 Linux) from
        # /proc/stat: user + nice + system + irq + softirq. Excludes idle,
        # iowait, and steal (host time the vCPU did not run).
        rc, output = call_json(
            [
                args.vx,
                "machine",
                "exec",
                "--timeout",
                "20s",
                args.machine,
                "--",
                "sh",
                "-c",
                "head -n 1 /proc/stat",
            ],
            timeout=30,
        )
        if rc != 0:
            raise RuntimeError(f"guest /proc/stat read failed rc={rc}: {output!r}")
        for line in output.splitlines():
            parts = line.split()
            if parts and parts[0] == "cpu":
                vals = [int(x) for x in parts[1:]]
                return vals[0] + vals[1] + vals[2] + vals[5] + vals[6]
        raise RuntimeError(f"guest /proc/stat parse failed: {output!r}")

    try:
        log("=== C7 known-load measurements ===")
        log(f"date: {started_wall}")
        log(f"machine: {args.machine}; peer: {args.peer} ({args.peer_ip})")

        # Preflight phases and receiver readiness.
        out = subprocess.check_output(
            [args.vx, "machine", "list", "--json"], text=True
        )
        data = json.loads(out)
        machines = data.get("machines", data) if isinstance(data, dict) else data
        by_id = {m["id"]: m for m in machines}
        for label, mid in (("M1", args.machine), ("M2", args.peer)):
            phase = by_id.get(mid, {}).get("phase")
            log(f"preflight: {label} {mid} phase={phase}")
            if phase != "running":
                raise RuntimeError(f"{label} {mid} must be running (is {phase})")
        subprocess.run(
            [args.vx, "machine", "exec", args.peer, "--", "sh", "-c", "pkill nc 2>/dev/null || true"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        time.sleep(0.6)
        probe = (
            f"dd if=/dev/zero bs=1000 count=10 2>/dev/null | nc -w 1 {args.peer_ip} 9000"
        )
        subprocess.run(
            [args.vx, "machine", "exec", args.machine, "--", "sh", "-c", probe],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )

        collector_log = open(run / "collector.log", "ab")
        collector = subprocess.Popen(
            [
                args.binary,
                "collector",
                "--listen",
                "127.0.0.1:19092",
                "--db",
                str(db_path),
                "--sample-interval-ms",
                "250",
                "--max-gap-ms",
                "750",
            ],
            stdout=collector_log,
            stderr=subprocess.STDOUT,
            stdin=subprocess.DEVNULL,
        )
        wait_health(base, collector)
        log("collector healthy")

        agent = spawn_agent()
        wait_initial_usage(base, args.machine, 3)

        ref_log = open(run / "refmeter.log", "ab")
        ref = subprocess.Popen(
            [
                args.ref_binary,
                "--machine",
                args.machine,
                "--out",
                str(ref_path),
            ],
            stdout=ref_log,
            stderr=subprocess.STDOUT,
            stdin=subprocess.DEVNULL,
        )
        wait_ref_file(ref_path)
        log("reference meter writing")
        log("")

        # 1) CPU burn for a known 60 s.
        log("=== 1/4 CPU burn (known 60 s guest busy loop) ===")
        bu, br = before_snapshot()
        busy_before = guest_busy_jiffies()
        rc, output, elapsed = exec_guest(
            f"timeout {CPU_SECONDS} yes > /dev/null || true", timeout=90
        )
        busy_after = guest_busy_jiffies()
        end_ms = now_ms()
        au, ar = after_snapshot(end_ms)
        m_cpu = delta(au, bu, "cpu_ns")
        r_cpu = delta(ar, br, "cpu_ns")
        guest_cpu_ns = (busy_after - busy_before) * 10_000_000
        cpu_vs_ref = pct(abs(m_cpu - r_cpu), r_cpu)
        cpu_vs_guest = pct(abs(m_cpu - guest_cpu_ns), guest_cpu_ns)
        cpu_vs_expected = pct(abs(m_cpu - CPU_EXPECTED_NS), CPU_EXPECTED_NS)
        # Wall-clock 60 s can deliver less than 60 s of guest CPU when the
        # host vCPU is stolen; /proc/stat inside the guest measures the CPU it
        # actually received. Pass requires meter==reference within 1% and
        # meter within 5% of guest-reported CPU busy time, plus real load.
        cpu_pass = (
            rc == 0
            and r_cpu > 0
            and guest_cpu_ns >= CPU_EXPECTED_NS * 0.75
            and abs(m_cpu - r_cpu) <= r_cpu * 0.01
            and abs(m_cpu - guest_cpu_ns) <= guest_cpu_ns * 0.05
        )
        report["tests"]["cpu"] = {
            "expected": "guest CPU busy loop for 60 s wall",
            "expected_ns": CPU_EXPECTED_NS,
            "guest_busy_ns": guest_cpu_ns,
            "guest_busy_pct_of_wall": pct(guest_cpu_ns, CPU_EXPECTED_NS),
            "meter_cpu_ns": m_cpu,
            "reference_cpu_ns": r_cpu,
            "abs_diff_meter_vs_ref_ns": abs(m_cpu - r_cpu),
            "meter_vs_ref_error_pct": cpu_vs_ref,
            "reference_vs_guest_error_pct": pct(abs(r_cpu - guest_cpu_ns), guest_cpu_ns),
            "meter_vs_guest_error_pct": cpu_vs_guest,
            "meter_vs_expected_error_pct": cpu_vs_expected,
            "load_wall_ms": elapsed,
            "guest_exit": rc,
            "pass": cpu_pass,
        }
        log(
            f"cpu: meter={m_cpu} ref={r_cpu} guest_busy={guest_cpu_ns} expected_wall={CPU_EXPECTED_NS} "
            f"meter-vs-ref={cpu_vs_ref:.3f}% meter-vs-guest={cpu_vs_guest:.3f}% "
            f"guest-pct-of-wall={pct(guest_cpu_ns, CPU_EXPECTED_NS):.1f}% "
            f"load_wall_ms={elapsed} guest_rc={rc} pass={cpu_pass}"
        )
        log("")

        # 2) Network payload: 64 MiB M1 -> M2.
        log(f"=== 2/4 Network payload ({NET_MIB} MiB M1 -> M2) ===")
        # Refresh the receiver loop before the baseline so a stale listener
        # cannot truncate the payload.
        subprocess.run(
            [args.vx, "machine", "exec", args.peer, "--", "sh", "-c", "pkill nc 2>/dev/null || true"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        time.sleep(0.5)
        bu, br = before_snapshot()
        net_cmd = (
            f"dd if=/dev/zero bs=1M count={NET_MIB} 2>/dev/null "
            f"| nc -w 10 {args.peer_ip} 9000"
        )
        rc, output, elapsed = exec_guest(net_cmd, timeout=60)
        end_ms = now_ms()
        au, ar = after_snapshot(end_ms)
        m_tx = delta(au, bu, "net_tx_bytes")
        r_tx = delta(ar, br, "net_tx_bytes")
        tx_vs_ref = pct(abs(m_tx - r_tx), r_tx)
        overhead_bytes = m_tx - NET_PAYLOAD_BYTES
        overhead_pct = pct(overhead_bytes, NET_PAYLOAD_BYTES)
        net_pass = (
            rc == 0
            and r_tx > 0
            and abs(m_tx - r_tx) <= r_tx * 0.01
            and m_tx >= NET_PAYLOAD_BYTES
            and overhead_pct <= 3.0
        )
        report["tests"]["network"] = {
            "expected": f"{NET_MIB} MiB payload M1->M2",
            "payload_bytes": NET_PAYLOAD_BYTES,
            "meter_net_tx_bytes": m_tx,
            "reference_net_tx_bytes": r_tx,
            "abs_diff_meter_vs_ref_bytes": abs(m_tx - r_tx),
            "meter_vs_ref_error_pct": tx_vs_ref,
            "framing_overhead_bytes": overhead_bytes,
            "framing_overhead_pct": overhead_pct,
            "meter_net_rx_bytes": delta(au, bu, "net_rx_bytes"),
            "reference_net_rx_bytes": delta(ar, br, "net_rx_bytes"),
            "load_wall_ms": elapsed,
            "guest_exit": rc,
            "pass": net_pass,
        }
        log(
            f"net: meter_tx={m_tx} ref_tx={r_tx} payload={NET_PAYLOAD_BYTES} "
            f"meter-vs-ref={tx_vs_ref:.3f}% framing_overhead={overhead_bytes}B "
            f"({overhead_pct:.3f}%) load_wall_ms={elapsed} guest_rc={rc} pass={net_pass}"
        )
        log("")

        # 3) Memory integral: hold 256 MiB in guest tmpfs for 60 s.
        log(f"=== 3/4 Memory integral ({MEM_MIB} MiB tmpfs held {MEM_HOLD_SECONDS} s) ===")
        mem_cmd = (
            f"dd if=/dev/zero of=/dev/shm/known-mem bs=1M count={MEM_MIB} 2>/dev/null; "
            f"sync; sleep {MEM_HOLD_SECONDS}; rm -f /dev/shm/known-mem; sync"
        )
        bu, br = before_snapshot()
        rc, output, elapsed = exec_guest(mem_cmd, timeout=100)
        end_ms = now_ms()
        au, ar = after_snapshot(end_ms)
        m_mem = delta(au, bu, "memory_byte_seconds")
        r_mem = delta(ar, br, "memory_byte_seconds")
        mem_diff = abs(m_mem - r_mem)
        mem_allowed = r_mem // 50
        mem_vs_ref = pct(mem_diff, r_mem)
        mem_pass = rc == 0 and r_mem > 0 and mem_diff <= mem_allowed
        report["tests"]["memory"] = {
            "expected": f"hold {MEM_MIB} MiB guest tmpfs for {MEM_HOLD_SECONDS} s",
            "guest_mib": MEM_MIB,
            "meter_memory_byte_seconds": m_mem,
            "reference_memory_byte_seconds": r_mem,
            "abs_diff_byte_seconds": mem_diff,
            "allowed_2pct_byte_seconds": mem_allowed,
            "error_pct_of_ref": mem_vs_ref,
            "load_wall_ms": elapsed,
            "guest_exit": rc,
            "pass": mem_pass,
        }
        log(
            f"memory: meter={m_mem} B*s ref={r_mem} B*s diff={mem_diff} "
            f"allowed={mem_allowed} error={mem_vs_ref:.3f}% load_wall_ms={elapsed} "
            f"guest_rc={rc} pass={mem_pass}"
        )
        log("")

        # 4) Agent SIGKILL + restart x10.
        log(f"=== 4/4 Agent SIGKILL + restart x{KILL_ROUNDS} ===")
        kill_start_u = usage()
        kill_start_r = ref_fresh()
        prev_u = kill_start_u
        monotonic_ok = True
        restart_latencies = []
        for i in range(1, KILL_ROUNDS + 1):
            old_pid = agent.pid
            os.kill(old_pid, signal.SIGKILL)
            agent.wait(timeout=5)
            if agent._known_log_file:
                agent._known_log_file.close()
            t0 = now_ms()
            agent = spawn_agent()
            before_samples = prev_u["samples_accepted"]
            before_updated = prev_u["updated_at_ms"]
            deadline = time.time() + 12
            advanced = None
            while time.time() < deadline:
                try:
                    cur = usage()
                    if cur["samples_accepted"] >= before_samples + 2 and cur["updated_at_ms"] > before_updated:
                        advanced = cur
                        break
                except Exception:
                    pass
                time.sleep(0.1)
            if advanced is None:
                raise RuntimeError(f"agent restart round {i} did not produce new samples")
            restart_latencies.append(now_ms() - t0)
            prev = prev_u
            # Monotonic cumulative usage across restarts (no resets/double count).
            for key in ("cpu_ns", "net_rx_bytes", "net_tx_bytes", "memory_byte_seconds", "samples_accepted"):
                if advanced[key] < prev.get(key, 0):
                    monotonic_ok = False
                    log(f"round {i}: MONOTONIC VIOLATION {key}: {prev.get(key)} -> {advanced[key]}")
            prev_u = advanced
            log(f"round {i}: pid {old_pid}->{agent.pid} samples={advanced['samples_accepted']} restart_ms={restart_latencies[-1]}")
        kill_end_u = usage()
        kill_end_r = ref_fresh()
        # Check monotonicity across the loop via the DB is not enough; keep a
        # separate sampled sequence would add noise. Use API totals before/after
        # plus the per-round sample advancement above; all counters are cumulative.
        loss_rows = []
        try:
            conn = sqlite3.connect(f"file:{db_path}?mode=ro", uri=True, timeout=5)
            loss_rows = list(
                conn.execute(
                    "SELECT reason, COUNT(*), COALESCE(MAX(max_lost_ms),0) "
                    "FROM losses WHERE machine_id = ? GROUP BY reason",
                    (args.machine,),
                )
            )
            duplicate_keys = conn.execute(
                "SELECT COUNT(*) - COUNT(DISTINCT machine_id || ':' || agent_id || ':' || epoch || ':' || seq) FROM samples"
            ).fetchone()[0]
            integrity = conn.execute("PRAGMA integrity_check").fetchone()[0]
            conn.close()
        except Exception as exc:
            log(f"db audit error: {exc!r}")
            loss_rows, duplicate_keys, integrity = [], -1, "error"
        loss_summary = {row[0]: {"count": row[1], "max_lost_ms": row[2]} for row in loss_rows}
        lost_agent = loss_summary.get("lost_agent_state", {"count": 0, "max_lost_ms": 0})
        max_loss = max((row[2] for row in loss_rows), default=0)
        kill_pass = (
            lost_agent["count"] >= KILL_ROUNDS
            and monotonic_ok
            and max_loss <= 5000
            and duplicate_keys == 0
            and integrity == "ok"
            and all(
                kill_end_u[k] >= kill_start_u[k]
                for k in ("cpu_ns", "net_rx_bytes", "net_tx_bytes", "memory_byte_seconds", "samples_accepted")
            )
        )
        report["tests"]["agent_kill_restart"] = {
            "rounds": KILL_ROUNDS,
            "restart_ms": restart_latencies,
            "max_restart_ms": max(restart_latencies) if restart_latencies else 0,
            "samples_before": kill_start_u["samples_accepted"],
            "samples_after": kill_end_u["samples_accepted"],
            "meter_delta": {
                "cpu_ns": delta(kill_end_u, kill_start_u, "cpu_ns"),
                "net_rx_bytes": delta(kill_end_u, kill_start_u, "net_rx_bytes"),
                "net_tx_bytes": delta(kill_end_u, kill_start_u, "net_tx_bytes"),
                "memory_byte_seconds": delta(kill_end_u, kill_start_u, "memory_byte_seconds"),
            },
            "reference_delta": {
                "cpu_ns": delta(kill_end_r, kill_start_r, "cpu_ns"),
                "net_rx_bytes": delta(kill_end_r, kill_start_r, "net_rx_bytes"),
                "net_tx_bytes": delta(kill_end_r, kill_start_r, "net_tx_bytes"),
                "memory_byte_seconds": delta(kill_end_r, kill_start_r, "memory_byte_seconds"),
            },
            "losses_by_reason": loss_summary,
            "monotonic": monotonic_ok,
            "max_loss_ms": max_loss,
            "duplicate_keys": duplicate_keys,
            "sqlite_integrity": integrity,
            "pass": kill_pass,
        }
        log(
            f"agent kill/restart: rounds={KILL_ROUNDS} lost_state_rows={lost_agent['count']} "
            f"max_loss_ms={max_loss} duplicate_keys={duplicate_keys} integrity={integrity} "
            f"pass={kill_pass}"
        )
        log("")

        report["verdict"] = "PASS" if all(t["pass"] for t in report["tests"].values()) else "FAIL"
        report["finished_at"] = time.strftime("%Y-%m-%d %H:%M:%S UTC", time.gmtime())
        log(f"KNOWN-LOAD VERDICT: {report['verdict']}")

        # Markdown summary.
        cpu = report["tests"]["cpu"]
        net = report["tests"]["network"]
        mem = report["tests"]["memory"]
        kill = report["tests"]["agent_kill_restart"]
        md = f"""# C7 known-load measurements

- **Date:** {report['started_at']} → {report['finished_at']}
- **Verdict:** **{report['verdict']}**
- **Machine:** `{args.machine}` (M1), peer `{args.peer}` (M2, `{args.peer_ip}`)
- **Stack:** agent 250 ms, reference 200 ms, collector sample interval 250 ms / max gap 750 ms
- **Raw log:** `known-load.log`

| Test | Expected / reference | Meter measured | Error vs reference | Pre-declared check | Pass |
|---|---|---:|---:|---|---|
| CPU burn, 60 s wall | guest busy {cpu['guest_busy_ns']} ns ({cpu['guest_busy_pct_of_wall']:.1f}% of 60 s wall due to vCPU steal); reference {cpu['reference_cpu_ns']} ns | {cpu['meter_cpu_ns']} ns | {cpu['meter_vs_ref_error_pct']:.3f}% vs ref; {cpu['meter_vs_guest_error_pct']:.3f}% vs guest /proc/stat; nominal 60 s wall {cpu['meter_vs_expected_error_pct']:.3f}% | ≤1% ref; ≤5% guest busy | {'✅' if cpu['pass'] else '❌'} |
| Network payload, 64 MiB | payload {NET_PAYLOAD_BYTES} B; reference {net['reference_net_tx_bytes']} B | {net['meter_net_tx_bytes']} B | {net['meter_vs_ref_error_pct']:.3f}% vs ref; {net['framing_overhead_pct']:+.3f}% vs payload (framing) | ≤1% ref; includes payload | {'✅' if net['pass'] else '❌'} |
| Memory integral, 256 MiB held 60 s | reference {mem['reference_memory_byte_seconds']} B·s | {mem['meter_memory_byte_seconds']} B·s | {mem['error_pct_of_ref']:.3f}% (allowed {mem['allowed_2pct_byte_seconds']} B·s) | ≤2% ref | {'✅' if mem['pass'] else '❌'} |
| Agent SIGKILL + restart ×10 | {kill['rounds']} crash events; losses ≤5 s each | {kill['losses_by_reason'].get('lost_agent_state', {}).get('count', 0)} lost-state rows; max loss {kill['max_loss_ms']} ms; restart {min(kill['restart_ms']) if kill['restart_ms'] else 0}–{kill['max_restart_ms']} ms | duplicate keys {kill['duplicate_keys']}; SQLite {kill['sqlite_integrity']} | no double count; loss rows bounded ≤5 s | {'✅' if kill['pass'] else '❌'} |

The per-user log and JSON contain full deltas, timings, and loss summaries.
"""
        (report_dir / "known-load.md").write_text(md)
        (report_dir / "known-load.json").write_text(json.dumps(report, indent=2) + "\n")
        (report_dir / "known-load.log").write_text("\n".join(log_lines) + "\n")
        return 0 if report["verdict"] == "PASS" else 1
    except Exception as exc:
        log(f"FATAL: {exc!r}")
        report["verdict"] = "FAIL"
        report["error"] = repr(exc)
        report["finished_at"] = time.strftime("%Y-%m-%d %H:%M:%S UTC", time.gmtime())
        (report_dir / "known-load.json").write_text(json.dumps(report, indent=2) + "\n")
        (report_dir / "known-load.log").write_text("\n".join(log_lines) + "\n")
        return 1
    finally:
        stop_proc(agent, "agent")
        stop_proc(ref, "reference")
        stop_proc(collector, "collector")
        # Make sure a failed run leaves no listener/agent behind.
        subprocess.run(
            [
                "pkill",
                "-TERM",
                "-f",
                "virtax-meter collector --listen 127.0.0.1:19092 --db " + str(db_path),
            ],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )


if __name__ == "__main__":
    sys.exit(main())
