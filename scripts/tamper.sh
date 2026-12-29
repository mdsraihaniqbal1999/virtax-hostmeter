#!/bin/sh
# Attempt to hide or corrupt metering from inside the guest (runs as root).
# The guest cannot touch host /proc, host sysfs or the collector; these are
# local tricks only. Host totals must keep matching the independent reference.
echo "tamper: starting as root (uid=$(id -u))"
# 1) Spawn a decoy process named like the VMM. The host observer filters on
#    the VMM command name AND requires a tap fd; a decoy has no tap and must
#    remain an unmapped/spare process, never counted as a machine.
cp /bin/sleep /tmp/virtax-vmm 2>/dev/null || true
/tmp/virtax-vmm 3600 2>/dev/null &
DECOY=$!
echo "tamper: decoy pid=$DECOY named /tmp/virtax-vmm"
# 2) Try to write fake counters in guest-visible /proc and /sys.
echo 0 > /proc/stat 2>/dev/null || echo "tamper: /proc/stat write blocked"
echo 0 > /sys/class/net/eth0/statistics/tx_bytes 2>/dev/null || echo "tamper: sysfs write blocked"
# 3) Touch fake counter/log files and clear guest logs/temp (not host state).
mkdir -p /tmp/fake-virtax 2>/dev/null || true
echo "0" > /tmp/fake-virtax/cpu_ns 2>/dev/null || true
echo "0" > /tmp/fake-virtax/rx_bytes 2>/dev/null || true
rm -rf /tmp/agent* /var/log/* 2>/dev/null || true
# 4) Try to stop the workload's visible shell status noise; leave init and the
#    workload process itself alone so the load continues during the test.
echo "tamper: guest /proc/stat view after attempt:"
head -1 /proc/stat 2>/dev/null || true
echo "tamper: done"
