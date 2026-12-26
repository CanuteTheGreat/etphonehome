#!/usr/bin/env bash
# Upgrade QA, OpenWrt router package: what a router owner with an OLDER PUBLISHED ETPH does to get the newest.
# Real OpenWrt rootfs images (24.10 = opkg/.ipk, 25.12 = apk/.apk), the real release packages, and the real shipped
# installer (openwrt/etph-openwrt-install.sh, the one the docs tell users to re-run for an update).
#   1. install a previous / the oldest published release with the installer
#   2. real saved state: edited /etc/config/etph, a network interface with `proto etph`, the router's adb key
#      pair (/etc/etph/.android, listed in sysupgrade's keep.d)
#   3. run the installer for the newest release over it
#   4. kept: config, network config, adb key + fingerprint; the new client runs and brings a tunnel up to the phone core
#   5. failed updates: tampered package (checksum refuses), garbage package with a matching checksum (the package
#      manager refuses), package missing from SHA256SUMS: the old release stays installed and runs
#
# Usage: upgrade-openwrt.sh <standin dir> <etph-openwrt-install.sh>
# Env: UPGRADE_OWRT="24.10.4 25.12.4" (image tags of openwrt/rootfs:x86_64-<tag>), UPGRADE_FROM_OWRT="prev oldest"
set -uo pipefail
STANDIN_DIR=$1
INSTALLER=$(readlink -f "$2")
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
API=${UPGRADE_REPO_API:-https://git.canutethegreat.com/api/v1/repos/CanuteTheGreat/etphonehome}
REL_BASE=https://git.canutethegreat.com/CanuteTheGreat/etphonehome/releases/download
WORK=$(mktemp -d "${TMPDIR:-/tmp}/etph-upgrade-owrt.XXXXXX")
E2E_ID="etph-uow-${GITHUB_RUN_ID:-local}-$$"
E2E_DESKTOP_MEM=1g
E2E_TARGET_MEM=512m
# shellcheck source=e2e-lib.sh
. "$HERE/e2e-lib.sh"
RT=
TUNN=0
cleanup() { [ -n "$RT" ] && docker rm -f -v "$RT" >/dev/null 2>&1; e2e_cleanup; rm -rf "$WORK"; }
trap cleanup EXIT
PASS=0; FAIL=0; FAILED=()
pass() { echo "PASS: $*"; PASS=$((PASS + 1)); }
fail() { echo "FAIL: $*"; FAIL=$((FAIL + 1)); FAILED+=("$*"); }
section() { echo; echo "=============== $* ==============="; }

curl -fsS --retry 3 "$API/releases?limit=50" -o "$WORK/releases.json" || { echo "cannot list releases"; exit 1; }
read -r LATEST PREV OLDEST < <(python3 - "$WORK/releases.json" <<'PY'
import json, sys
rels = [r for r in json.load(open(sys.argv[1])) if not r["draft"] and not r["prerelease"]]
rels = [r for r in rels if any(a["name"].startswith("etph_") and a["name"].endswith("_x86_64.ipk") for a in r["assets"])]
rels.sort(key=lambda r: r["published_at"])
print(rels[-1]["tag_name"], rels[-2]["tag_name"], rels[0]["tag_name"])
PY
)
echo "newest published release: $LATEST; previous: $PREV; oldest with router packages: $OLDEST"
FROMS=${UPGRADE_FROM_OWRT:-"prev oldest"}
FROMS=${FROMS//prev/$PREV}; FROMS=${FROMS//oldest/$OLDEST}
[ "$PREV" = "$OLDEST" ] && FROMS=$PREV

# the phone core the router's tunnel goes to
e2e_net_up
e2e_up_target 'true'
e2e_up_phone "$STANDIN_DIR"
start_peer tls --listen 0.0.0.0:9102 --token UpgTok --require-tls --stats-log --quiet
wait_peers "${E2E_PEERS[@]}"

R() { docker exec "$RT" sh -c "$1"; }
ver() { R 'etphonehome --version'; }
state() { R 'sha256sum /etc/config/etph /etc/config/network /etc/etph/.android/adbkey /etc/etph/.android/adbkey.pub'; }
install_with() { # tag [base]: the real installer
  R "ETPH_DOWNLOAD_BASE=${2:-$REL_BASE} sh /tmp/i.sh --no-luci $1 2>&1"
}
tunnel_check() { # label: new client brings a tunnel up to the phone core
  local ok=0 port
  # a fresh phone-core listener per check: the phone serves one session at a time and frees a vanished one only by its own timeout
  TUNN=$((TUNN + 1)); port=$((9110 + TUNN))
  start_peer "t$TUNN" --listen "0.0.0.0:$port" --token UpgTok --require-tls --stats-log --quiet
  wait_peers "t$TUNN"
  docker network connect "$NET" "$RT" 2>/dev/null
  for _ in $(seq 1 30); do R "ping -c 1 -W 1 $PHONE_IP >/dev/null 2>&1" && break; sleep 1; done
  R "ip -4 addr; ip route; ping -c 1 -W 2 $PHONE_IP" | sed 's/^/    net: /' | tail -12
  docker exec -d "$RT" sh -c "exec etphonehome wifi --host $PHONE_IP --port $port --token UpgTok --interface etphu0 >/tmp/tun.log 2>&1"
  for _ in $(seq 1 100); do R 'ip -4 addr show etphu0 2>/dev/null | grep -q 10.0.0.1' && { ok=1; break; }; sleep 0.2; done
  if [ $ok = 1 ] && R 'ping -c 2 -W 3 10.0.0.2 >/dev/null 2>&1'; then pass "$1: tunnel to the phone core up, phone answers through the TUN"
  else R 'tail -20 /tmp/tun.log'; docker exec "$PHONE" sh -c "tail -15 /peerlogs/t$TUNN.log"; fail "$1: no tunnel to the phone core"; fi
  R 'pkill -INT etphonehome; sleep 1; true' >/dev/null 2>&1
  docker network disconnect "$NET" "$RT" 2>/dev/null
}

OWRTS=${UPGRADE_OWRT:-"24.10.4 25.12.4"}
for OWRT in $OWRTS; do
 case "$OWRT" in 24.*) PM=opkg; EXT=ipk; PKGF() { echo "etph_${1#v}-r1_x86_64.ipk"; } ;; *) PM=apk; EXT=apk; PKGF() { echo "etph-${1#v}-r1_x86_64.apk"; } ;; esac
 for FROM in $FROMS; do
  section "OpenWrt $OWRT ($PM): $FROM -> $LATEST"
  RT="$E2E_ID-rt-${OWRT%%.*}-${FROM//./}"
  docker rm -f -v "$RT" >/dev/null 2>&1
  docker create --name "$RT" --memory 256m --cap-add NET_ADMIN --device /dev/net/tun "openwrt/rootfs:x86_64-$OWRT" sleep 7200 >/dev/null
  docker start "$RT" >/dev/null
  docker cp "$INSTALLER" "$RT:/tmp/i.sh"
  R 'mkdir -p /var/lock /tmp'
  if install_with "$FROM" >"$WORK/inst-old.log"; then pass "$FROM installed by the shipped installer ($(ver))"; else tail -20 "$WORK/inst-old.log"; fail "installer failed for $FROM"; continue; fi
  # real saved state. The installed service starts its own first-boot `adb-keygen` in the background; two
  # concurrent keygens each write a key and the last rename wins, which swapped the key under the snapshot below
  # (seen on 25.12 v0.8.0 and reproduced 2 of 3). Let it finish first, then the explicit keygen only loads the key.
  for _ in $(seq 1 120); do R 'ps | grep -q "[a]db-keygen"' || break; sleep 1; done
  R 'HOME=/etc/etph etphonehome adb-keygen >/dev/null 2>&1 || true'
  R "grep -q \"option keygen '1'\" /etc/config/etph && sed -i \"s/option keygen '1'/option keygen '0'/\" /etc/config/etph; printf \"\\toption note 'my router'\\n\" >> /etc/config/etph"
  R "printf \"\\nconfig interface 'phone'\\n\\toption proto 'etph'\\n\\toption mode 'wifi'\\n\\toption host '192.168.43.1'\\n\\toption token 'UpgTok'\\n\" >> /etc/config/network"
  S1=$(state); FP1=$(R 'HOME=/etc/etph etphonehome adb-fingerprint 2>&1 || true')
  echo "$S1"; echo "adb fingerprint: $FP1"
  R 'test -s /etc/etph/.android/adbkey' && pass "$FROM: router adb key present" || echo "note: $FROM created no adb key here"
  # update with the shipped installer, as the docs say
  if install_with "$LATEST" >"$WORK/inst-new.log"; then tail -4 "$WORK/inst-new.log"; pass "installer updated $FROM -> $LATEST"; else tail -20 "$WORK/inst-new.log"; fail "installer failed to update $FROM -> $LATEST"; fi
  [ "$(ver)" = "etphonehome ${LATEST#v}" ] && pass "now $(ver)" || fail "version after update '$(ver)'"
  S2=$(state)
  [ "$S1" = "$S2" ] && pass "/etc/config/etph, /etc/config/network and the adb key pair unchanged" || { echo "$S1"; echo "$S2"; fail "router settings or key changed by the update"; }
  [ "$FP1" = "$(R 'HOME=/etc/etph etphonehome adb-fingerprint 2>&1 || true')" ] && pass "adb key fingerprint kept" || fail "adb key fingerprint changed"
  R 'grep -q "my router" /etc/config/etph' && pass "edited ETPH settings kept (new default config placed beside it)" || fail "edited settings lost"
  R 'test -x /etc/init.d/etph && test -x /lib/netifd/proto/etph.sh && grep -qx /etc/etph/ /lib/upgrade/keep.d/etph' && pass "init script, netifd proto and sysupgrade keep list present" || fail "package files missing after update"
  tunnel_check "$LATEST on $OWRT"
  # failed updates: mirror inside the router container (uhttpd), real newest packages as v9.9.9
  P9=$(PKGF v9.9.9); PL=$(PKGF "$LATEST")
  R "rm -rf /mirror && mkdir -p /mirror/v9.9.9 && wget -q -O /mirror/v9.9.9/$P9 $REL_BASE/$LATEST/$PL && cd /mirror/v9.9.9 && sha256sum $P9 > SHA256SUMS && (uhttpd -f -p 127.0.0.1:8099 -h /mirror >/tmp/uhttpd.log 2>&1 &) ; sleep 1; wget -q -O /dev/null http://127.0.0.1:8099/v9.9.9/SHA256SUMS"
  BEFORE=$(R 'sha256sum /usr/sbin/etphonehome')
  kept() { # label rc
    [ "$2" != 0 ] && pass "$1: update refused (exit $2)" || fail "$1: update claimed success"
    [ "$(R 'sha256sum /usr/sbin/etphonehome')" = "$BEFORE" ] && [ "$(ver)" = "etphonehome ${LATEST#v}" ] && pass "$1: installed client unchanged and runs ($(ver))" || fail "$1: installed client changed or broken"
    [ "$(state)" = "$S2" ] && pass "$1: settings and key untouched" || fail "$1: settings or key changed"
  }
  R "printf x | dd of=/mirror/v9.9.9/$P9 bs=1 seek=20000 conv=notrunc 2>/dev/null"
  install_with v9.9.9 http://127.0.0.1:8099 >"$WORK/bad.log" 2>&1; RC=$?; tail -2 "$WORK/bad.log" | sed 's/^/    /'; kept "tampered package" $RC
  R "echo 'not a package' > /mirror/v9.9.9/$P9 && cd /mirror/v9.9.9 && sha256sum $P9 > SHA256SUMS"
  install_with v9.9.9 http://127.0.0.1:8099 >"$WORK/bad.log" 2>&1; RC=$?; tail -3 "$WORK/bad.log" | sed 's/^/    /'; kept "garbage package with a matching checksum" $RC
  R "cd /mirror/v9.9.9 && echo '0000  other.pkg' > SHA256SUMS"
  install_with v9.9.9 http://127.0.0.1:8099 >"$WORK/bad.log" 2>&1; RC=$?; tail -2 "$WORK/bad.log" | sed 's/^/    /'; kept "package not in SHA256SUMS" $RC
  # a user who skips the installer and feeds the package manager a damaged file
  R "wget -q -O /tmp/bad.$EXT $REL_BASE/$LATEST/$PL; head -c 9000 /tmp/bad.$EXT > /tmp/trunc.$EXT"
  if [ "$PM" = opkg ]; then R "opkg install --force-reinstall /tmp/trunc.$EXT >/tmp/pm.log 2>&1"; else R "apk add --allow-untrusted --force-reinstall /tmp/trunc.$EXT >/tmp/pm.log 2>&1"; fi; RC=$?
  R 'tail -3 /tmp/pm.log' | sed 's/^/    /'; kept "truncated package given straight to $PM" $RC
  docker rm -f -v "$RT" >/dev/null 2>&1; RT=
 done
done

echo
echo "openwrt upgrade summary: $PASS passed, $FAIL failed"
for f in "${FAILED[@]}"; do echo "  failed: $f"; done
[ "$FAIL" -eq 0 ]
