#!/usr/bin/env bash
# Wait until this host has CPU headroom for an Android emulator, instead of booting one on a starved box.
#
# Why (run 54994, 2026-12-21): both attempts ran on rw-man-06 (8 cores, load 18-20, four qemu guests). The
# API 34 emulator took 305-370 s to boot (94-138 s on rw-man-00a-kvm2, same commit), system_server answered
# uiautomator with empty trees, and every UI-driven check after that failed ("edge to edge", "USB server did
# not start", "root mode: switch not found", "root mode on: no tunnel", 12 in all). Root mode itself passed on
# API 36 in the same job and in the green rerun; the product did not change (the only commit between the last
# green run 1900 and the red 1904 was a .mailmap). Retrying a UI dump does not give the guest its CPU back;
# not booting until the host has the cores does.
#
# usage: wait-for-capacity.sh [need-cores]   (default 4: the emulator's 2 vCPUs + qemu/adb/desktop client)
# env:   CAPACITY_MAX_WAIT  seconds to wait before giving up (default 1500)
#        CAPACITY_STABLE    consecutive good samples required (default 3, 20 s apart)
#        CAPACITY_SKIP=1    do not wait (local runs)
# Pass = 1-minute AND 5-minute load average leave `need` cores free. Exit 1 with a clear "host starved"
# message if the headroom never comes (a starved host is reported as such, not as a product failure).
set -u
NEED=${1:-4}
MAX=${CAPACITY_MAX_WAIT:-1500}
STABLE=${CAPACITY_STABLE:-3}
[ "${CAPACITY_SKIP:-0}" = 1 ] && exit 0
CORES=$(nproc)
start=$(date +%s)
good=0
while :; do
  read -r l1 l5 _ </proc/loadavg
  # free cores = nproc - load, using the larger of the 1 and 5 minute averages (a 1-minute dip is not capacity)
  ok=$(awk -v c="$CORES" -v a="$l1" -v b="$l5" -v n="$NEED" 'BEGIN{m=(a>b)?a:b; print ((c-m)>=n)?1:0}')
  if [ "$ok" = 1 ]; then
    good=$((good + 1))
    [ "$good" -ge "$STABLE" ] && { echo "capacity: $CORES cores, load $l1/$l5, $NEED free: go (waited $(( $(date +%s) - start ))s)"; exit 0; }
  else
    good=0
  fi
  waited=$(( $(date +%s) - start ))
  if [ "$waited" -ge "$MAX" ]; then
    echo "capacity: host STARVED: $CORES cores, load $l1/$l5, needed $NEED free for ${MAX}s ($(hostname)); not booting an emulator on it"
    exit 1
  fi
  [ $((waited % 120)) -lt 20 ] && echo "capacity: waiting for $NEED free cores ($CORES cores, load $l1/$l5, ${waited}s)"
  sleep 20
done
