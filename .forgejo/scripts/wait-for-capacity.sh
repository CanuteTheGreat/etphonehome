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
# Pass = the 1-minute load average leaves `need` cores free for CAPACITY_STABLE samples in a row (about a
# minute), where need is capped at half the cores this container sees (run 55226: a 4-core container could
# never have "4 free"). The 5-minute average is not used: it still carries this job's own Gradle build. Exit 1 with a clear "host starved"
# message if the headroom never comes (a starved host is reported as such, not as a product failure).
set -u
NEED=${1:-4}
MAX=${CAPACITY_MAX_WAIT:-1500}
STABLE=${CAPACITY_STABLE:-3}
[ "${CAPACITY_SKIP:-0}" = 1 ] && exit 0
# /proc/loadavg is HOST-wide, but nproc is what this job container is pinned to. Run 1967 (2026-12-24): the
# container saw 4 cores on a 8-24 core runner host, so "load 4.7 on 4 cores" read as fully starved and all three
# API legs gave up after 1500 s although the host had cores to spare. Compare the load with the host's cores
# (/proc/cpuinfo lists them all); cap `need` by what the container itself can use.
CONT=$(nproc)
CORES=$(grep -c '^processor' /proc/cpuinfo 2>/dev/null || echo "$CONT")
[ "$CORES" -lt "$CONT" ] && CORES=$CONT
[ "$NEED" -gt $((CONT / 2)) ] && NEED=$((CONT / 2))
[ "$NEED" -lt 1 ] && NEED=1
start=$(date +%s)
good=0
while :; do
  read -r l1 l5 _ </proc/loadavg
  ok=$(awk -v c="$CORES" -v a="$l1" -v n="$NEED" 'BEGIN{print ((c-a)>=n)?1:0}')
  if [ "$ok" = 1 ]; then
    good=$((good + 1))
    [ "$good" -ge "$STABLE" ] && { echo "capacity: $CORES cores, load $l1/$l5, $NEED free: go (waited $(( $(date +%s) - start ))s)"; exit 0; }
  else
    good=0
  fi
  waited=$(( $(date +%s) - start ))
  if [ "$waited" -ge "$MAX" ]; then
    # Run 1925 (2026-12-23): load fell 15 -> 4.2 over the 1500 s and the gate gave up 0.2 cores short of 4.0,
    # after API 36 and 34 had passed on the same host. One core short of `need` is a busy host, not the
    # load-18-on-8-cores starvation this gate exists for (run 54994): go, loudly.
    near=$(awk -v c="$CORES" -v a="$l1" -v n="$NEED" 'BEGIN{print ((c-a)>=(n>1?n-1:n))?1:0}')
    if [ "$near" = 1 ]; then
      echo "capacity: $CORES cores, load $l1/$l5, within 1 core of the $NEED wanted after ${MAX}s ($(hostname)): going ahead on a busy host"
      exit 0
    fi
    echo "capacity: host STARVED: $CORES cores, load $l1/$l5, needed $NEED free for ${MAX}s ($(hostname)); not booting an emulator on it"
    exit 1
  fi
  [ $((waited % 120)) -lt 20 ] && echo "capacity: waiting for $NEED free cores ($CORES cores, load $l1/$l5, ${waited}s)"
  sleep 20
done
