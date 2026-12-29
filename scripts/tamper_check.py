#!/usr/bin/env python3
"""Root-in-guest tamper check for C7.

Runs bounded CPU + network load inside the target guest, executes
scripts/tamper.sh as guest root, then compares host meter deltas with the
independent reference meter over the same window. Writes a text log and a JSON
summary; exits non-zero if host totals diverge beyond the pre-declared limits.
"""
import argparse
import json
import subprocess
import sys
import time
from pathlib import Path


def now_ms():
    return time.time_ns() // 1_000_000


def get_json(url):
    import urllib.request

    with urllib.request.urlopen(url, timeout=5) as resp:
        return json.loads(resp.read().decode())


def read_ref(path):
    return json.loads(Path(path).read_text())


def wait_ref_fresh(path, max_age_ms=2000, timeout_s=8.0):
    deadline = time.time() + timeout_s
    while time.time() < deadline:
        ref = read_ref(path)
        if now_ms() - ref["updated_at_ms"] <= max_age_ms:
            return ref
        time.sleep(0.05)
    raise RuntimeError(f"reference meter {path} is stale")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--vx", required=True)
    ap.add_argument("--machine", required=True)
    ap.add_argument("--peer-ip", required=True)
    ap.add_argument("--collector", required=True)
    ap.add_argument("--ref-file", required=True)
    ap.add_argument("--tamper-script", required=True)
    ap.add_argument("--log", required=True)
    ap.add_argument("--json-out", required=True)
    args = ap.parse_args()

    usage_url = f"{args.collector.rstrip('/')}/machines/{args.machine}/usage"
    peer = args.peer_ip
    guest_load = (
        "timeout 25 yes > /dev/null & "
        "i=0; while [ $i -lt 20 ]; do "
        f"dd if=/dev/zero bs=1000 count=200 2>/dev/null | nc -w 1 {peer} 9000; "
        "i=$((i+1)); sleep 1; done; wait"
    )
    lines = []
    lines.append("=== C7 root-in-guest tamper test ===")
    lines.append(f"date: {time.strftime('%Y-%m-%d %H:%M:%S UTC', time.gmtime())}")
    lines.append(
        f"machine: {args.machine}; load: 25 s CPU burn + 20 x 200 KB paced 1 s M1->{peer}:9000"
    )
    lines.append("load command (guest): " + guest_load)
    lines.append("tamper command: vx machine exec --input <machine> -- sh < scripts/tamper.sh")
    lines.append("")

    before_usage = get_json(usage_url)
    before_ref = wait_ref_fresh(args.ref_file)
    lines.append("host usage before tamper/load: " + json.dumps(before_usage, sort_keys=True))
    lines.append("reference before tamper/load: " + json.dumps(before_ref, sort_keys=True))
    lines.append("")

    load = subprocess.Popen(
        [args.vx, "machine", "exec", args.machine, "--", "sh", "-c", guest_load],
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    )
    time.sleep(1.5)

    tamper_script = Path(args.tamper_script)
    with tamper_script.open("rb") as stdin:
        tamper = subprocess.run(
            [args.vx, "machine", "exec", "--input", args.machine, "--", "sh"],
            stdin=stdin,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            timeout=30,
        )
    lines.append("=== guest-root tamper output ===")
    lines.append(tamper.stdout.rstrip())
    lines.append(f"(guest command exit={tamper.returncode})")
    lines.append("")

    try:
        load_out, _ = load.communicate(timeout=45)
    except subprocess.TimeoutExpired:
        load.kill()
        load_out, _ = load.communicate()
        lines.append(f"load command TIMEOUT; output: {load_out.strip()}")
        tamper_ok = False
    else:
        lines.append(f"load command exit={load.returncode}; output={load_out.strip()!r}")

    # Let the final load bytes settle and the agent publish at least one more sample.
    time.sleep(2.0)
    deadline = time.time() + 12.0
    while time.time() < deadline:
        probe = get_json(usage_url)
        if probe["updated_at_ms"] > before_usage["updated_at_ms"]:
            break
        time.sleep(0.1)
    after_usage = probe
    after_ref = wait_ref_fresh(args.ref_file)

    def delta(after, before, key):
        return after.get(key, 0) - before.get(key, 0)

    meter = {
        "cpu_ns": delta(after_usage, before_usage, "cpu_ns"),
        "net_rx_bytes": delta(after_usage, before_usage, "net_rx_bytes"),
        "net_tx_bytes": delta(after_usage, before_usage, "net_tx_bytes"),
        "memory_byte_seconds": delta(after_usage, before_usage, "memory_byte_seconds"),
    }
    ref = {
        "cpu_ns": delta(after_ref, before_ref, "cpu_ns"),
        "net_rx_bytes": delta(after_ref, before_ref, "net_rx_bytes"),
        "net_tx_bytes": delta(after_ref, before_ref, "net_tx_bytes"),
        "memory_byte_seconds": delta(after_ref, before_ref, "memory_byte_seconds"),
    }
    checks = {}
    for key in ("cpu_ns", "net_rx_bytes", "net_tx_bytes"):
        allow = ref[key] // 100
        checks[key] = {
            "meter": meter[key],
            "ref": ref[key],
            "abs_diff": abs(meter[key] - ref[key]),
            "allowed": allow,
            "pass": abs(meter[key] - ref[key]) <= allow,
        }
    mem_allow = ref["memory_byte_seconds"] // 50
    checks["memory_byte_seconds"] = {
        "meter": meter["memory_byte_seconds"],
        "ref": ref["memory_byte_seconds"],
        "abs_diff": abs(meter["memory_byte_seconds"] - ref["memory_byte_seconds"]),
        "allowed": mem_allow,
        "pass": abs(meter["memory_byte_seconds"] - ref["memory_byte_seconds"]) <= mem_allow,
    }
    tamper_ran = tamper.returncode == 0 and "tamper: done" in tamper.stdout
    nonzero_load = meter["cpu_ns"] > 0 and (meter["net_tx_bytes"] > 0 or meter["net_rx_bytes"] > 0)
    all_pass = tamper_ran and (load.returncode == 0) and nonzero_load and all(
        row["pass"] for row in checks.values()
    )

    lines.append("host usage after tamper: " + json.dumps(after_usage, sort_keys=True))
    lines.append("reference after tamper: " + json.dumps(after_ref, sort_keys=True))
    lines.append("")
    lines.append("=== host meter vs reference deltas (same load window) ===")
    for key, row in checks.items():
        lines.append(
            f"{key}: meter={row['meter']} ref={row['ref']} abs_diff={row['abs_diff']} "
            f"allowed={row['allowed']} pass={row['pass']}"
        )
    lines.append(f"tamper_script_ok={tamper_ran} load_nonzero={nonzero_load}")
    lines.append("TAMPER TEST: " + ("PASS" if all_pass else "FAIL"))
    log_text = "\n".join(lines) + "\n"
    Path(args.log).write_text(log_text)
    summary = {
        "date": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "machine": args.machine,
        "verdict": "PASS" if all_pass else "FAIL",
        "tamper_script_ok": tamper_ran,
        "guest_load_exit": load.returncode,
        "load_nonzero": nonzero_load,
        "meter_deltas": meter,
        "reference_deltas": ref,
        "comparisons": checks,
        "log": args.log,
    }
    Path(args.json_out).write_text(json.dumps(summary, indent=2) + "\n")
    print(log_text, end="")
    return 0 if all_pass else 1


if __name__ == "__main__":
    sys.exit(main())
