#!/usr/bin/env bash
# Read-only host probe for day-one discovery.
# Usage on the virtax worker: sudo bash scripts/probe.sh
# Changes nothing; prints the mapping evidence and counters.
set -uo pipefail

if [ "$(id -u)" -ne 0 ]; then
  echo "warning: run as root so /proc/<pid>/smaps_rollup and fdinfo are readable" >&2
fi

echo "== date =="
date -u
echo "== host =="
hostname
uname -a
echo "CLK_TCK=$(getconf CLK_TCK 2>/dev/null || echo unknown)"

echo "== virtax-vmm processes =="
for p in $(pgrep -x virtax-vmm 2>/dev/null || true); do
  echo "--- pid=$p"
  echo -n "cmdline: "
  tr '\0' ' ' < "/proc/$p/cmdline" 2>/dev/null || true
  echo
  awk '{print "utime="$14" stime="$15" threads="$20" starttime="$22}' "/proc/$p/stat" 2>/dev/null || true
  echo -n "cgroup: "
  tr '\n' ' ' < "/proc/$p/cgroup" 2>/dev/null || true
  echo
  echo -n "exe: "
  readlink "/proc/$p/exe" 2>/dev/null || true
  echo "tun fd(s):"
  for fd in /proc/"$p"/fd/*; do
    target=$(readlink "$fd" 2>/dev/null || true)
    if [ "$target" = "/dev/net/tun" ]; then
      n=${fd##*/}
      echo -n "  fd $n -> $target "
      grep '^iff:' "/proc/$p/fdinfo/$n" 2>/dev/null || echo "(no iff)"
    fi
  done
  echo "smaps_rollup (selected):"
  grep -E '^(Rss|Pss|Pss_Anon|Pss_File|Pss_Shmem|Shared_Clean|Shared_Dirty|Private_Clean|Private_Dirty):' \
    "/proc/$p/smaps_rollup" 2>/dev/null || true
done

echo "== worker tap -> machine journal lines =="
# Day-one finding: the tap carries its net / tap is gone lines are emitted in
# the virtax.machine span and therefore contain both virtax.machine.id= and tap=.
journalctl -u virtax-worker -o cat --no-pager 2>/dev/null \
  | grep -E 'the tap carries its net|the tap is gone' | tail -60 || true

echo "== links =="
ip -o -d link show 2>/dev/null || true

echo "== net counters =="
for d in /sys/class/net/*; do
  [ -e "$d" ] || continue
  echo "$(basename "$d") ifindex=$(cat "$d/ifindex" 2>/dev/null) rx=$(cat "$d/statistics/rx_bytes" 2>/dev/null) tx=$(cat "$d/statistics/tx_bytes" 2>/dev/null)"
done

echo "== addresses/routes =="
ip -br -4 addr 2>/dev/null || true
ip route show 2>/dev/null || true

echo "== tc ingress filters on taps =="
for d in /sys/class/net/virtax-x*; do
  [ -e "$d" ] || continue
  n=$(basename "$d")
  echo "-- $n"
  tc filter show dev "$n" ingress 2>/dev/null | head -20 || true
done

echo "== bpf pinned tree =="
ls -la /sys/fs/bpf/virtax-net 2>&1 || true
echo "(sysfs tap counters were sufficient on day one; bpftool fallback not needed)"

echo "== modules =="
lsmod | grep -E 'virtax|kvm|tun' || true
