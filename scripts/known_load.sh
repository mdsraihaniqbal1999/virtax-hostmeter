#!/usr/bin/env bash
# C7 known-load measurements (CPU, network, memory, 10x agent kill/restart).
# Run on the worker host after source ~/virtax-one/env.sh:
#   ./scripts/known_load.sh
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
MACHINE="${M1:-mch_9eb5857f020203808e05}"
PEER="${M2:-mch_699f7dc83a80252c3bf8}"
PEER_IP="${M2_IP:-10.64.0.3}"
RUN="${C7_KNOWN_RUN:-$HOME/vm-run/known-load}"
REPORT_DIR="${C7_REPORT_DIR:-$ROOT/docs/results}"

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
  # shellcheck disable=SC1091
  source "$HOME/.cargo/env"
  (cd "$ROOT" && cargo build --release)
fi
test -x "$BIN" && test -x "$REF" || { echo "release binaries missing" >&2; exit 1; }

mkdir -p "$REPORT_DIR"
sudo pkill -TERM -f "virtax-meter agent .*--state-dir $RUN/agent" 2>/dev/null || true
sudo pkill -TERM -f "virtax-meter collector --listen 127.0.0.1:19092 --db $RUN/meter.db" 2>/dev/null || true
sudo pkill -TERM -f "virtax-meter-ref --machine $MACHINE --out $RUN/refmeter.json" 2>/dev/null || true
sleep 0.3

set +e
sudo --preserve-env=VIRTAX_API,VIRTAX_API_KEY,PATH \
  python3 "$ROOT/scripts/known_load.py" \
  --vx "$VX" --binary "$BIN" --ref-binary "$REF" \
  --machine "$MACHINE" --peer "$PEER" --peer-ip "$PEER_IP" \
  --run-dir "$RUN" --report-dir "$REPORT_DIR"
RC=$?
set -e

sudo chown -R "$(id -un):$(id -gn)" "$RUN" "$REPORT_DIR" 2>/dev/null || true
exit "$RC"
