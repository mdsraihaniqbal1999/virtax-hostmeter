#!/usr/bin/env bash
# One-command clean replay for virtax-meter.
#
# Creates a disposable virtax network, two Alpine machines (load + peer),
# a fresh collector DB, the host-side agent and a short known CPU/network load.
# Prints two `virtax-meter usage <machine> --json` snapshots showing totals rise,
# then cleans all disposable resources up.
#
# Usage on the worker host (source ~/virtax-one/env.sh first):
#   ./scripts/quickstart.sh
#   ./scripts/quickstart.sh --torture    # also run C7 torture/negctl/tamper
#
# Optional environment:
#   QUICKSTART_PORT=19094       collector port
#   QUICKSTART_RUN_DIR=~/vm-run/quickstart
#   QUICKSTART_KEEP=1           keep resources on exit for debugging
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
RUN="${QUICKSTART_RUN_DIR:-$HOME/vm-run/quickstart}"
PORT="${QUICKSTART_PORT:-19094}"
BASE="http://127.0.0.1:$PORT"
KEEP="${QUICKSTART_KEEP:-0}"
WITH_TORTURE=0

while [ $# -gt 0 ]; do
  case "$1" in
    --torture) WITH_TORTURE=1; shift ;;
    --keep) KEEP=1; shift ;;
    --port) PORT="$2"; BASE="http://127.0.0.1:$PORT"; shift 2 ;;
    --run-dir) RUN="$2"; shift 2 ;;
    -h|--help) sed -n '2,18p' "$0"; exit 0 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done

if [ -f "$HOME/virtax-one/env.sh" ]; then
  # shellcheck disable=SC1091
  source "$HOME/virtax-one/env.sh"
fi
if [ -z "${VIRTAX_API:-}" ] || [ -z "${VIRTAX_API_KEY:-}" ]; then
  echo "VIRTAX_API / VIRTAX_API_KEY are not set; source ~/virtax-one/env.sh first" >&2
  exit 1
fi
VX="${VX:-$(command -v vx || true)}"
if [ -z "$VX" ] && [ -x "$HOME/.local/bin/vx" ]; then
  VX="$HOME/.local/bin/vx"
fi
test -n "$VX" && test -x "$VX" || { echo "vx CLI not found" >&2; exit 1; }

json_get() {
  python3 -c '
import json, sys
data = json.load(sys.stdin)
for part in sys.argv[1].split("."):
    data = data[int(part)] if part.isdigit() else data[part]
print(data)
' "$1"
}

machine_eth0_ip() {
  python3 -c '
import json, sys
data = json.load(sys.stdin)
for dev in data.get("shape", {}).get("devices", []):
    if dev.get("kind") == "net" and dev.get("name") == "eth0":
        print(dev.get("address", ""))
        raise SystemExit(0)
for dev in data.get("shape", {}).get("devices", []):
    if dev.get("kind") == "net" and dev.get("address"):
        print(dev.get("address"))
        raise SystemExit(0)
raise SystemExit("no net device address in vx machine get output")
'
}

BIN="$ROOT/target/release/virtax-meter"
REF="$ROOT/target/release/virtax-meter-ref"
if [ ! -x "$BIN" ] || [ ! -x "$REF" ]; then
  echo "== building release binaries in $ROOT =="
  # shellcheck disable=SC1091
  [ -f "$HOME/.cargo/env" ] && source "$HOME/.cargo/env"
  (cd "$ROOT" && cargo build --release)
fi
test -x "$BIN" && test -x "$REF" || { echo "release binaries missing" >&2; exit 1; }

mkdir -p "$(dirname "$RUN")"
if [ -e "$RUN" ]; then
  rm -rf "$RUN" 2>/dev/null || sudo rm -rf "$RUN"
fi
mkdir -p "$RUN/agent"

STAMP="$(date -u +%Y%m%d%H%M%S)-$$"
NET=""
BOOT1=""
BOOT2=""
M1=""
M2=""
IP2=""
COLLECTOR_PID=""
AGENT_STARTED=0
CLEANED=0

stop_processes() {
  if [ "$AGENT_STARTED" -eq 1 ]; then
    sudo pkill -TERM -f "virtax-meter agent .*--state-dir $RUN/agent" 2>/dev/null || true
    AGENT_STARTED=0
  fi
  if [ -n "$COLLECTOR_PID" ]; then
    kill -TERM "$COLLECTOR_PID" 2>/dev/null || true
    COLLECTOR_PID=""
  fi
}

cleanup() {
  local rc=$?
  trap - EXIT INT TERM
  if [ "$CLEANED" -eq 0 ]; then
    stop_processes
    if [ "$KEEP" = "1" ]; then
      echo "keeping quickstart resources: M1=$M1 M2=$M2 NET=$NET RUN=$RUN"
    else
      for m in "$M1" "$M2"; do
        [ -n "$m" ] || continue
        "$VX" machine stop "$m" --force --wait >/dev/null 2>&1 || true
        "$VX" machine remove "$m" --disks boot >/dev/null 2>&1 || true
      done
      for d in "$BOOT1" "$BOOT2"; do
        [ -n "$d" ] || continue
        "$VX" disk remove "$d" >/dev/null 2>&1 || true
      done
      if [ -n "$NET" ]; then
        "$VX" network remove "$NET" >/dev/null 2>&1 || true
      fi
    fi
    CLEANED=1
  fi
  exit "$rc"
}
trap cleanup EXIT INT TERM

echo "== virtax-meter quickstart =="
echo "date: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
echo "repo: $ROOT"
echo "run dir: $RUN"
echo

echo "== preflight: vx machine list =="
"$VX" machine list >/dev/null

echo "== creating disposable lab resources =="
NET=$("$VX" network create --name "meter-quick-$STAMP" --json | json_get id)
echo "network: $NET"
BOOT1=$("$VX" disk from-image docker.io/library/alpine:3.20 --name "meter-quick1-$STAMP" --json | json_get id)
BOOT2=$("$VX" disk from-image docker.io/library/alpine:3.20 --name "meter-quick2-$STAMP" --json | json_get id)
echo "disks: $BOOT1 $BOOT2"
"$VX" disk wait "$BOOT1" >/dev/null
"$VX" disk wait "$BOOT2" >/dev/null
M1=$("$VX" machine create "$BOOT1" --name "meter-quick-m1-$STAMP" --net "eth0=$NET" \
  --wait --json -- sh -c 'while :; do sleep 3600; done' | json_get id)
M2=$("$VX" machine create "$BOOT2" --name "meter-quick-m2-$STAMP" --net "eth0=$NET" \
  --wait --json -- sh -c 'while true; do nc -l -p 9000 > /dev/null; done' | json_get id)
IP2=$("$VX" machine get "$M2" --json | machine_eth0_ip)
echo "M1 (load):   $M1"
echo "M2 (peer):   $M2  eth0=$IP2"
echo

echo "== starting collector + host-side agent (5 s default tick) =="
"$BIN" collector --db "$RUN/meter.db" --listen "127.0.0.1:$PORT" \
  >"$RUN/collector.log" 2>&1 &
COLLECTOR_PID=$!
for _ in $(seq 1 100); do
  if curl -fsS "$BASE/healthz" >/dev/null 2>&1; then
    break
  fi
  sleep 0.1
done
curl -fsS "$BASE/healthz" >/dev/null

if [ "$(id -u)" -eq 0 ]; then
  "$BIN" agent --collector "$BASE" --worker-id worker-0 --interval 5s \
    --state-dir "$RUN/agent" --vx-bin "$VX" --journal-unit virtax-worker \
    >"$RUN/agent.log" 2>&1 &
else
  sudo --preserve-env=VIRTAX_API,VIRTAX_API_KEY,PATH \
    "$BIN" agent --collector "$BASE" --worker-id worker-0 --interval 5s \
    --state-dir "$RUN/agent" --vx-bin "$VX" --journal-unit virtax-worker \
    >"$RUN/agent.log" 2>&1 &
fi
AGENT_STARTED=1

python3 - "$BASE" "$M1" <<'PY'
import json, sys, time, urllib.request
base, machine = sys.argv[1], sys.argv[2]
deadline = time.time() + 60
last = None
while time.time() < deadline:
    try:
        with urllib.request.urlopen(f"{base}/machines/{machine}/usage", timeout=2) as r:
            usage = json.loads(r.read().decode())
        last = usage
        if usage.get("samples_accepted", 0) >= 3:
            print(f"initial samples accepted: {usage['samples_accepted']} (running_ms={usage['running_ms']})")
            break
    except Exception as exc:
        last = repr(exc)
    time.sleep(0.25)
else:
    raise SystemExit(f"timed out waiting for initial agent samples; last={last}")
PY

# Refresh the peer receiver loop, then make sure the path works before baseline.
"$VX" machine exec "$M2" -- sh -c 'pkill nc 2>/dev/null || true' >/dev/null 2>&1 || true
sleep 0.7
"$VX" machine exec "$M1" -- sh -c "dd if=/dev/zero bs=1000 count=10 2>/dev/null | nc -w 1 $IP2 9000" >/dev/null 2>&1 || true

echo
echo "== usage BEFORE load (JSON) =="
"$BIN" usage "$M1" --json --collector "$BASE" | tee "$RUN/usage-before.json"
echo

echo "== running short known CPU + network load inside M1 =="
"$VX" machine exec --timeout 30s "$M1" -- sh -c \
  "(timeout 4 yes > /dev/null 2>&1 || true) & dd if=/dev/zero bs=1M count=8 2>/dev/null | nc -w 5 $IP2 9000; wait" \
  >/dev/null 2>&1 || true
echo "load complete: 4 s CPU busy loop + 8 MiB M1 -> M2"

python3 - "$BASE" "$M1" "$RUN/usage-before.json" <<'PY'
import json, sys, time, urllib.request
base, machine, before_path = sys.argv[1], sys.argv[2], sys.argv[3]
before = json.load(open(before_path))
deadline = time.time() + 45
last = None
while time.time() < deadline:
    try:
        with urllib.request.urlopen(f"{base}/machines/{machine}/usage", timeout=2) as r:
            cur = json.loads(r.read().decode())
        last = cur
        if (
            cur["samples_accepted"] >= before["samples_accepted"] + 3
            and cur["cpu_ns"] > before["cpu_ns"]
            and cur["net_tx_bytes"] > before["net_tx_bytes"]
        ):
            break
    except Exception as exc:
        last = repr(exc)
    time.sleep(0.3)
else:
    raise SystemExit(f"timed out waiting for rising totals; last={last}")
PY

echo
echo "== usage AFTER load (JSON) =="
"$BIN" usage "$M1" --json --collector "$BASE" | tee "$RUN/usage-after.json"
echo

python3 - "$RUN/usage-before.json" "$RUN/usage-after.json" <<'PY'
import json, sys
before = json.load(open(sys.argv[1]))
after = json.load(open(sys.argv[2]))
assert after["cpu_ns"] > before["cpu_ns"], "CPU total did not rise"
assert after["net_tx_bytes"] > before["net_tx_bytes"], "TX total did not rise"
assert after["samples_accepted"] > before["samples_accepted"], "sample count did not rise"
print("QUICKSTART PASS: totals rose")
print(f"  cpu_ns:   {before['cpu_ns']} -> {after['cpu_ns']} (+{after['cpu_ns'] - before['cpu_ns']})")
print(f"  net_tx:   {before['net_tx_bytes']} -> {after['net_tx_bytes']} (+{after['net_tx_bytes'] - before['net_tx_bytes']})")
print(f"  running:  {before['running_ms']} ms -> {after['running_ms']} ms")
print(f"  samples:  {before['samples_accepted']} -> {after['samples_accepted']}")
PY

if [ "$WITH_TORTURE" = "1" ]; then
  echo
  echo "== stopping quickstart collector/agent before C7 proof =="
  stop_processes
  echo "== running C7 torture + dedupe-off negative control + tamper =="
  mkdir -p "$RUN/reports"
  C7_RUN_DIR="$RUN/torture" C7_REPORT_DIR="$RUN/reports" \
    "$ROOT/scripts/torture.sh" --cycles 50 --seed 42 \
      --machine "$M1" --peer "$M2" --peer-ip "$IP2" \
      --report-dir "$RUN/reports"
  echo "torture reports: $RUN/reports"
fi

echo
echo "== quickstart cleanup =="
if [ "$KEEP" = "1" ]; then
  echo "QUICKSTART DONE (resources kept; set QUICKSTART_KEEP=0 to clean up next time)"
else
  echo "QUICKSTART DONE"
fi
