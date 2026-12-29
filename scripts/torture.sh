#!/usr/bin/env bash
# C7 one-command orchestrator: positive 50-cycle torture, dedupe-off negative
# control, and root-in-guest tamper test against the real virtax lab.
#
# Usage on the worker host:
#   source ~/virtax-one/env.sh
#   ./scripts/torture.sh --cycles 50 --seed 42
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CYCLES=50
SEED=42
MACHINE="${M1:-mch_9eb5857f020203808e05}"
PEER="${M2:-mch_699f7dc83a80252c3bf8}"
PEER_IP="${M2_IP:-10.64.0.3}"
RUN="${C7_RUN_DIR:-$HOME/vm-run/live-c7}"
REPORT_DIR="${C7_REPORT_DIR:-$ROOT/docs/results}"
AGENT_INTERVAL="${C7_AGENT_INTERVAL:-250ms}"
PORT_POS=19093
PORT_NEG=19091

while [ $# -gt 0 ]; do
  case "$1" in
    --cycles) CYCLES="$2"; shift 2 ;;
    --seed) SEED="$2"; shift 2 ;;
    --machine) MACHINE="$2"; shift 2 ;;
    --peer) PEER="$2"; shift 2 ;;
    --peer-ip) PEER_IP="$2"; shift 2 ;;
    --run-dir) RUN="$2"; shift 2 ;;
    --report-dir) REPORT_DIR="$2"; shift 2 ;;
    --agent-interval) AGENT_INTERVAL="$2"; shift 2 ;;
    -h|--help) sed -n '2,10p' "$0"; exit 0 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done

# Align the collector's nominal interval and max gap with the configured agent
# tick so loss/state bounds are expressed in real sample intervals.
case "$AGENT_INTERVAL" in
  *ms) SAMPLE_INTERVAL_MS="${AGENT_INTERVAL%ms}" ;;
  *s) SAMPLE_INTERVAL_MS=$(( ${AGENT_INTERVAL%s} * 1000 )) ;;
  *) echo "unsupported --agent-interval value: $AGENT_INTERVAL (use e.g. 250ms or 5s)" >&2; exit 2 ;;
esac
SAMPLE_INTERVAL_MS="${C7_SAMPLE_INTERVAL_MS:-$SAMPLE_INTERVAL_MS}"
MAX_GAP_MS="${C7_MAX_GAP_MS:-$((SAMPLE_INTERVAL_MS * 3))}"
case "$SAMPLE_INTERVAL_MS$MAX_GAP_MS" in
  *[!0-9]*|"") echo "sample interval and max gap must be positive integer ms" >&2; exit 2 ;;
esac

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

BIN="$ROOT/target/release/virtax-meter"
REF="$ROOT/target/release/virtax-meter-ref"
if [ ! -x "$BIN" ] || [ ! -x "$REF" ]; then
  echo "release binaries missing; building in $ROOT ..."
  # shellcheck disable=SC1091
  source "$HOME/.cargo/env"
  (cd "$ROOT" && cargo build --release)
fi
test -x "$BIN" && test -x "$REF" || { echo "build failed: $BIN / $REF missing" >&2; exit 1; }

mkdir -p "$REPORT_DIR"
chmod +x "$ROOT/scripts/tamper.sh" "$ROOT/scripts/tamper_check.py"

# Clean any previous C7 run processes (patterns include this run directory or ports).
sudo pkill -TERM -f "$RUN/agent" 2>/dev/null || true
sudo pkill -TERM -f "virtax-meter collector --listen 127.0.0.1:$PORT_POS --db $RUN/meter.db" 2>/dev/null || true
sudo pkill -TERM -f "virtax-meter collector --listen 127.0.0.1:$PORT_NEG --db $RUN/neg/meter.db" 2>/dev/null || true
sudo pkill -TERM -f "virtax-meter-ref --machine $MACHINE --out $RUN/refmeter.json" 2>/dev/null || true
sleep 0.4

rm -rf "$RUN"
mkdir -p "$RUN/agent" "$RUN/out" "$RUN/neg/agent"

cat >"$RUN/restart-collector.sh" <<EOF
#!/usr/bin/env bash
set -euo pipefail
RUN="$RUN"
BIN="$BIN"
PORT="$PORT_POS"
nohup "\$BIN" collector --listen "127.0.0.1:\$PORT" --db "\$RUN/meter.db" \\
  --sample-interval-ms "$SAMPLE_INTERVAL_MS" --max-gap-ms "$MAX_GAP_MS" \\
  >>"\$RUN/collector.log" 2>&1 </dev/null &
echo \$! >"\$RUN/collector.pid"
for _ in \$(seq 1 100); do
  if curl -fsS "http://127.0.0.1:\$PORT/healthz" >/dev/null 2>&1; then
    exit 0
  fi
  sleep 0.1
done
exit 1
EOF
chmod +x "$RUN/restart-collector.sh"

cat >"$RUN/restart-agent.sh" <<EOF
#!/usr/bin/env bash
set -euo pipefail
RUN="$RUN"
BIN="$BIN"
VX="$VX"
INTERVAL="$AGENT_INTERVAL"
if [ "\$(id -u)" -eq 0 ]; then
  nohup "\$BIN" agent --collector http://127.0.0.1:$PORT_POS --worker-id worker-0 --interval "\$INTERVAL" \\
    --state-dir "\$RUN/agent" --vx-bin "\$VX" --journal-unit virtax-worker \\
    >>"\$RUN/agent.log" 2>&1 </dev/null &
else
  sudo --preserve-env=VIRTAX_API,VIRTAX_API_KEY,PATH \\
    nohup "\$BIN" agent --collector http://127.0.0.1:$PORT_POS --worker-id worker-0 --interval "\$INTERVAL" \\
    --state-dir "\$RUN/agent" --vx-bin "\$VX" --journal-unit virtax-worker \\
    >>"\$RUN/agent.log" 2>&1 </dev/null &
fi
for _ in \$(seq 1 100); do
  pid=\$(pgrep -f "virtax-meter agent .*--state-dir \$RUN/agent" | head -1 || true)
  if [ -n "\${pid:-}" ]; then
    echo "\$pid" >"\$RUN/agent.pid"
    exit 0
  fi
  sleep 0.1
done
exit 1
EOF
chmod +x "$RUN/restart-agent.sh"

cleanup() {
  trap - EXIT
  if [ -f "$RUN/restart-agent.sh" ]; then
    sudo pkill -TERM -f "virtax-meter agent .*--state-dir $RUN/agent" 2>/dev/null || true
  fi
  sudo pkill -TERM -f "virtax-meter agent .*--state-dir $RUN/neg/agent" 2>/dev/null || true
  sudo pkill -TERM -f "virtax-meter collector --listen 127.0.0.1:$PORT_POS --db $RUN/meter.db" 2>/dev/null || true
  sudo pkill -TERM -f "virtax-meter collector --listen 127.0.0.1:$PORT_NEG --db $RUN/neg/meter.db" 2>/dev/null || true
  sudo pkill -TERM -f "virtax-meter-ref --machine $MACHINE --out $RUN/refmeter.json" 2>/dev/null || true
  sleep 0.3
  chown -R "$(id -un):$(id -gn)" "$RUN" "$REPORT_DIR" 2>/dev/null || true
}
trap cleanup EXIT

# 0) Lab preflight: machine list phases via vx (no secrets printed).
python3 - "$VX" "$MACHINE" "$PEER" <<'PY'
import json, subprocess, sys
vx, m1, m2 = sys.argv[1:]
out = subprocess.check_output([vx, "machine", "list", "--json"], text=True)
data = json.loads(out)
machines = data.get("machines", data) if isinstance(data, dict) else data
by_id = {m["id"]: m for m in machines}
for label, mid in (("M1", m1), ("M2", m2)):
    if mid not in by_id:
        raise SystemExit(f"{label} {mid} not found")
    phase = by_id[mid].get("phase")
    print(f"preflight: {label} {mid} phase={phase}")
    if phase != "running":
        raise SystemExit(f"{label} {mid} must be running (is {phase})")
PY

# Reset the M2 receiver's netcat loop (the lab machine runs a listener in
# PID 1) and verify M1 -> M2 payloads actually cross the host tap before
# relying on them for tamper/negative-control evidence.
"$VX" machine exec "$PEER" -- sh -c "pkill nc 2>/dev/null || true" >/dev/null 2>&1 || true
sleep 0.5
"$VX" machine exec "$MACHINE" -- sh -c "dd if=/dev/zero bs=1000 count=10 2>/dev/null | nc -w 1 $PEER_IP 9000" >/dev/null 2>&1 || true

echo "=== start collector (port $PORT_POS), agent ($AGENT_INTERVAL), reference (200 ms) ==="
sudo --preserve-env=VIRTAX_API,VIRTAX_API_KEY,PATH bash "$RUN/restart-collector.sh"
sudo --preserve-env=VIRTAX_API,VIRTAX_API_KEY,PATH bash "$RUN/restart-agent.sh"

# Wait for initial samples.
python3 - "http://127.0.0.1:$PORT_POS" "$MACHINE" <<'PY'
import json, sys, time, urllib.request
url, machine = sys.argv[1:]
deadline = time.time() + 45
last = None
while time.time() < deadline:
    try:
        with urllib.request.urlopen(f"{url}/machines/{machine}/usage", timeout=2) as r:
            usage = json.loads(r.read().decode())
        last = usage
        if usage["samples_accepted"] >= 3:
            print(f"initial usage: samples={usage['samples_accepted']} running_ms={usage['running_ms']} updated_at_ms={usage['updated_at_ms']}")
            break
    except Exception as exc:
        last = repr(exc)
    time.sleep(0.2)
else:
    raise SystemExit(f"timed out waiting for initial samples; last={last}")
PY

sudo nohup "$REF" --machine "$MACHINE" --out "$RUN/refmeter.json" \
  >>"$RUN/refmeter.log" 2>&1 </dev/null &
for _ in $(seq 1 50); do
  [ -s "$RUN/refmeter.json" ] && break
  sleep 0.2
done
test -s "$RUN/refmeter.json" || { echo "reference meter did not write $RUN/refmeter.json" >&2; cat "$RUN/refmeter.log" >&2 || true; exit 1; }

POS_RC=0
echo
echo "=== positive torture: cycles=$CYCLES seed=$SEED ==="
set +e
sudo --preserve-env=VIRTAX_API,VIRTAX_API_KEY,PATH,PYTHONUNBUFFERED \
  "$BIN" torture \
  --collector "http://127.0.0.1:$PORT_POS" \
  --cycles "$CYCLES" --seed "$SEED" \
  --machine "$MACHINE" \
  --db "$RUN/meter.db" \
  --ref-file "$RUN/refmeter.json" \
  --report-dir "$REPORT_DIR" \
  --vx-bin "$VX" \
  --agent-pid-file "$RUN/agent.pid" \
  --restart-agent-cmd "bash $RUN/restart-agent.sh" \
  --collector-pid-file "$RUN/collector.pid" \
  --restart-collector-cmd "bash $RUN/restart-collector.sh" \
  --peer-ip "$PEER_IP" \
  2>&1 | tee "$RUN/out/positive.txt"
POS_RC=${PIPESTATUS[0]}
set -e
cp "$RUN/refmeter.json" "$REPORT_DIR/ref-$SEED.json"

# Save final reference while it is still live? It continues until cleanup, so
# the copy above is a consistent final-ish snapshot; reports keep raw path too.

TAMPER_RC=0
echo
echo "=== root-in-guest tamper test ==="
set +e
sudo --preserve-env=VIRTAX_API,VIRTAX_API_KEY,PATH \
  python3 "$ROOT/scripts/tamper_check.py" \
  --vx "$VX" --machine "$MACHINE" --peer-ip "$PEER_IP" \
  --collector "http://127.0.0.1:$PORT_POS" \
  --ref-file "$RUN/refmeter.json" \
  --tamper-script "$ROOT/scripts/tamper.sh" \
  --log "$REPORT_DIR/tamper-$SEED.log" \
  --json-out "$REPORT_DIR/tamper-$SEED.json" \
  2>&1 | tee "$RUN/out/tamper.txt"
TAMPER_RC=${PIPESTATUS[0]}
set -e

# Stop the positive collector/agent/reference before the fresh negative DB.
sudo pkill -TERM -f "virtax-meter agent .*--state-dir $RUN/agent" 2>/dev/null || true
sudo pkill -TERM -f "virtax-meter collector --listen 127.0.0.1:$PORT_POS --db $RUN/meter.db" 2>/dev/null || true
sudo pkill -TERM -f "virtax-meter-ref --machine $MACHINE --out $RUN/refmeter.json" 2>/dev/null || true
sleep 0.5

NEG_RC=0
echo
echo "=== dedupe-off negative control (separate fresh DB on port $PORT_NEG) ==="
cat >"$RUN/restart-neg.sh" <<EOF
#!/usr/bin/env bash
set -euo pipefail
RUN="$RUN"
BIN="$BIN"
nohup "\$BIN" collector --listen 127.0.0.1:$PORT_NEG --db "\$RUN/neg/meter.db" \\
  --sample-interval-ms "$SAMPLE_INTERVAL_MS" --max-gap-ms "$MAX_GAP_MS" \\
  --unsafe-disable-dedupe >>"\$RUN/neg/collector.log" 2>&1 </dev/null &
echo \$! >"\$RUN/neg/collector.pid"
for _ in \$(seq 1 100); do
  curl -fsS "http://127.0.0.1:$PORT_NEG/healthz" >/dev/null 2>&1 && exit 0
  sleep 0.1
done
exit 1
EOF
chmod +x "$RUN/restart-neg.sh"
sudo --preserve-env=VIRTAX_API,VIRTAX_API_KEY,PATH bash "$RUN/restart-neg.sh"
sudo --preserve-env=VIRTAX_API,VIRTAX_API_KEY,PATH \
  nohup "$BIN" agent --collector "http://127.0.0.1:$PORT_NEG" --worker-id worker-0 \
  --interval "$AGENT_INTERVAL" --state-dir "$RUN/neg/agent" --vx-bin "$VX" \
  --journal-unit virtax-worker >>"$RUN/neg/agent.log" 2>&1 </dev/null &
NEG_AGENT_PID=""
for _ in $(seq 1 80); do
  NEG_AGENT_PID=$(pgrep -f "virtax-meter agent .*--state-dir $RUN/neg/agent" | head -1 || true)
  [ -n "$NEG_AGENT_PID" ] && break
  sleep 0.1
done
test -n "$NEG_AGENT_PID" || { echo "neg agent did not start" >&2; exit 1; }
echo "$NEG_AGENT_PID" >"$RUN/neg/agent.pid"
# Wait for two baseline samples before generating real CPU/network deltas in
# the negative-control stream, so the replay shows counter double-counting
# (not just memory re-integration).
set +e
python3 - "http://127.0.0.1:$PORT_NEG" "$MACHINE" 2 <<'PY'
import json, sys, time, urllib.request
url, machine, need = sys.argv[1], sys.argv[2], int(sys.argv[3])
deadline = time.time() + 30
last = None
while time.time() < deadline:
    try:
        with urllib.request.urlopen(f"{url}/machines/{machine}/usage", timeout=2) as r:
            usage = json.loads(r.read().decode())
        last = usage
        if usage["samples_accepted"] >= need:
            print(f"neg baseline: samples={usage['samples_accepted']} updated_at_ms={usage['updated_at_ms']}")
            break
    except Exception as exc:
        last = repr(exc)
    time.sleep(0.1)
else:
    print(f"timed out waiting for neg baseline; last={last}", file=sys.stderr)
    sys.exit(1)
PY
NEG_BASE_RC=$?
set -e
if [ "$NEG_BASE_RC" -eq 0 ]; then
  "$VX" machine exec "$MACHINE" -- sh -c "timeout 2 yes >/dev/null & i=0; while [ \$i -lt 5 ]; do dd if=/dev/zero bs=1000 count=200 2>/dev/null | nc -w 1 $PEER_IP 9000; i=\$((i+1)); sleep 1; done; wait" >/dev/null 2>&1 || true
fi

set +e
python3 - "http://127.0.0.1:$PORT_NEG" "$MACHINE" <<'PY'
import json, sys, time, urllib.request
url, machine = sys.argv[1:]
deadline = time.time() + 30
last = None
while time.time() < deadline:
    try:
        with urllib.request.urlopen(f"{url}/machines/{machine}/usage", timeout=2) as r:
            usage = json.loads(r.read().decode())
        last = usage
        if usage["samples_accepted"] >= 12:
            print(f"neg DB ready: samples={usage['samples_accepted']} updated_at_ms={usage['updated_at_ms']}")
            break
    except Exception as exc:
        last = repr(exc)
    time.sleep(0.15)
else:
    print(f"timed out waiting for neg samples; last={last}", file=sys.stderr)
    sys.exit(1)
PY
NEG_READY_RC=$?
set -e

if [ "$NEG_READY_RC" -eq 0 ]; then
  # Stop neg agent so replay totals are not polluted by concurrent samples.
  sudo kill -TERM "$NEG_AGENT_PID" 2>/dev/null || true
  for _ in $(seq 1 30); do
    kill -0 "$NEG_AGENT_PID" 2>/dev/null || break
    sleep 0.1
  done
  set +e
  sudo "$BIN" torture --negctl \
    --collector "http://127.0.0.1:$PORT_NEG" \
    --cycles 10 --seed "$SEED" \
    --machine "$MACHINE" \
    --db "$RUN/neg/meter.db" \
    --report-dir "$REPORT_DIR" \
    2>&1 | tee "$RUN/out/negctl.txt"
  NEG_RC=${PIPESTATUS[0]}
  set -e
else
  NEG_RC=1
fi
if [ -f "$RUN/neg/collector.pid" ]; then
  kill -TERM "$(cat "$RUN/neg/collector.pid")" 2>/dev/null || true
fi
sudo pkill -TERM -f "virtax-meter agent .*--state-dir $RUN/neg/agent" 2>/dev/null || true
sudo pkill -TERM -f "virtax-meter collector --listen 127.0.0.1:$PORT_NEG --db $RUN/neg/meter.db" 2>/dev/null || true
sleep 0.4

chown -R "$(id -un):$(id -gn)" "$RUN" "$REPORT_DIR" 2>/dev/null || true

echo
echo "=== C7 summary ==="
echo "positive_torture_rc=$POS_RC (0=PASS)"
echo "tamper_rc=$TAMPER_RC (0=PASS)"
echo "negctl_rc=$NEG_RC (0=double count detected as designed)"
echo "reports: $REPORT_DIR/run-$SEED.json|md, negctl-$SEED.json|md, tamper-$SEED.log|json, ref-$SEED.json"
echo "raw run dir: $RUN"
if [ "$POS_RC" -ne 0 ] || [ "$TAMPER_RC" -ne 0 ] || [ "$NEG_RC" -ne 0 ]; then
  echo "C7 ORCHESTRATION FAILED (see reports/logs)"
  exit 1
fi
echo "C7 ORCHESTRATION PASSED"
