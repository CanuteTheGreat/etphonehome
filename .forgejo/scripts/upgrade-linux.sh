#!/usr/bin/env bash
# Upgrade QA, Linux desktop client: what a user with an OLDER PUBLISHED release does to get the newest one.
#
# For each starting release (the one before the newest = "previous", and the oldest published release that
# still ships a Linux tarball = "oldest", skipping every version between):
#   1. install that release's real tarball as /usr/local/bin/etphonehome (a real release asset, never built here)
#   2. real saved state: ~/.config/etphonehome/config.toml (profiles with pairing token, [default]/[gui]/[advanced]
#      settings), the adb key pair ~/.android/adbkey(.pub) the phone has been told to trust, its fingerprint
#   3. the tunnel up with that release against the phone core (standin), real traffic
#   4. update the way a user does: scripts/etph-update-linux.sh, downloading the NEWEST published release from
#      the real download site THROUGH the running tunnel (checksum + signature checked)
#   5. state kept byte for byte (config, adb key, fingerprint, profile list), old client stopped, new client
#      started from the saved profile, tunnel reconnects, real traffic
# Then rollback of a failed update, against a local release mirror made from the real newest release:
#   corrupt download, truncated download, missing/unlisted checksum, bad signature, new binary that does not run,
#   new binary that reports another version, installed copy that fails after the swap: in every case the old
#   client is byte-identical, still runs, still connects.
#
# Usage: upgrade-linux.sh <standin dir> <etph-update-linux.sh> <release-signing.asc>
# Env: UPGRADE_FROM="prev oldest" (or explicit tags), UPGRADE_REPO_API (releases API)
set -uo pipefail
STANDIN_DIR=$1
UPDATER=$(readlink -f "$2")
SIGKEY=$(readlink -f "$3")
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
API=${UPGRADE_REPO_API:-https://git.canutethegreat.com/api/v1/repos/CanuteTheGreat/etphonehome}
WORK=$(mktemp -d "${TMPDIR:-/tmp}/etph-upgrade.XXXXXX")
OUT=${UPGRADE_OUT:-$ROOT/upgrade-results}
E2E_ID="etph-upg-${GITHUB_RUN_ID:-local}-$$"
E2E_DESKTOP_MEM=1g
E2E_TARGET_MEM=512m
# shellcheck source=e2e-lib.sh
. "$HERE/e2e-lib.sh"
cleanup() { e2e_cleanup; rm -rf "$WORK"; }
trap cleanup EXIT
mkdir -p "$OUT"
PASS=0; FAIL=0; FAILED=()
pass() { echo "PASS: $*"; PASS=$((PASS + 1)); }
fail() { echo "FAIL: $*"; FAIL=$((FAIL + 1)); FAILED+=("$*"); }
section() { echo; echo "=============== $* ==============="; }

# --- which releases ----------------------------------------------------------
curl -fsS --retry 3 "$API/releases?limit=50" -o "$WORK/releases.json" || { echo "cannot list releases"; exit 1; }
read -r LATEST PREV OLDEST < <(python3 - "$WORK/releases.json" <<'PY'
import json, sys
rels = [r for r in json.load(open(sys.argv[1])) if not r["draft"] and not r["prerelease"]]
def linux(r):
    return any(a["name"] == "etphonehome-linux-%s.tar.gz" % r["tag_name"] for a in r["assets"])
rels = [r for r in rels if linux(r)]
rels.sort(key=lambda r: r["published_at"])
print(rels[-1]["tag_name"], rels[-2]["tag_name"], rels[0]["tag_name"])
PY
)
echo "newest published release: $LATEST; previous: $PREV; oldest with a Linux client: $OLDEST"
FROMS=${UPGRADE_FROM:-"prev oldest"}
FROMS=${FROMS//prev/$PREV}; FROMS=${FROMS//oldest/$OLDEST}
if [ "$PREV" = "$OLDEST" ]; then FROMS=$PREV; fi
rel_url() { echo "https://git.canutethegreat.com/CanuteTheGreat/etphonehome/releases/download/$1/$2"; }
fetch_release() { # tag -> $WORK/rel/<tag>/{etphonehome-linux-<tag>.tar.gz, etphonehome}
  local t=$1 d=$WORK/rel/$1
  mkdir -p "$d/x"
  curl -fsSL --retry 3 -o "$d/etphonehome-linux-$t.tar.gz" "$(rel_url "$t" "etphonehome-linux-$t.tar.gz")" || return 1
  tar -C "$d/x" -xzf "$d/etphonehome-linux-$t.tar.gz" && cp "$d/x/etphonehome" "$d/etphonehome"
}

# --- topology: phone core on the internal net, target on the bridge ------------
e2e_net_up
e2e_up_target 'true'
e2e_up_phone "$STANDIN_DIR"
start_peer tls --listen 0.0.0.0:9102 --token UpgTok --require-tls --stats-log --quiet
start_peer usb --listen 0.0.0.0:8891 --stats-log --quiet
wait_peers "${E2E_PEERS[@]}"
mkdir "$WORK/tools"; cp "$UPDATER" "$SIGKEY" "$WORK/tools/"
e2e_up_desktop "$WORK/tools"
docker exec "$DESKTOP" sh -c 'echo "nameserver 8.8.8.8" > /etc/resolv.conf'
D() { docker exec "$DESKTOP" bash -c "$1"; }
P() { docker exec "$PHONE" bash -c "$1"; }
ENVSET='export PATH=/e2e/shim:/e2e/bin:/usr/local/bin:$PATH RUST_LOG=info;'
client() { # name args...: start `etphonehome args` in the background, log to /e2e/logs/name.log
  local name=$1; shift
  docker exec -d "$DESKTOP" bash -c "$ENVSET exec /usr/local/bin/etphonehome $* >/e2e/logs/$name.log 2>&1"
}
client_stop() {
  D "pkill -INT -x etphonehome; true" >/dev/null 2>&1
  for _ in $(seq 1 100); do D 'pgrep -x etphonehome >/dev/null' || return 0; sleep 0.1; done
  D "pkill -KILL -x etphonehome; true" >/dev/null 2>&1; return 1
}
iface_up() { D 'ip -4 addr show etph0 2>/dev/null | grep -q 10.0.0.1'; }
wait_iface() { local n=$((${1:-15} * 10)); for _ in $(seq 1 "$n"); do iface_up && return 0; sleep 0.1; done; return 1; }
wait_iface_gone() { local n=$((${1:-15} * 10)); for _ in $(seq 1 "$n"); do D 'ip link show etph0 >/dev/null 2>&1' || return 0; sleep 0.1; done; return 1; }
clog() { echo "----- client log $1 -----"; D "tail -n ${2:-40} /e2e/logs/$1.log" || true; }
traffic() { # label: 5 MiB digest from the target + public HTTPS, both through the tunnel
  local want got code
  want=$(D "curl -sS -m 20 http://$TARGET_IP:8080/blob.sha256")
  got=$(D "curl -sS -m 60 http://$TARGET_IP:8080/blob.bin | sha256sum | cut -d' ' -f1")
  code=$(D "curl -sS -m 30 -o /dev/null -w '%{http_code}' https://example.com/" 2>/dev/null)
  if [ -n "$want" ] && [ "$want" = "$got" ] && [ "$code" = 200 ]; then pass "$1: 5 MiB sha256 intact + public HTTPS 200 through the tunnel"
  else fail "$1: traffic (sha ok=$([ "$want" = "$got" ] && echo y || echo n), https=$code)"; fi
}
connect_ok() { # label profile
  local n; n=$(echo "$1" | tr -c 'A-Za-z0-9.\n' _)
  client "$n" connect "$2"
  if wait_iface 25; then traffic "$1"; else clog "$n"; fail "$1: no tunnel from saved profile $2"; fi
  client_stop; wait_iface_gone 10
}
bin_sha() { D 'sha256sum /usr/local/bin/etphonehome | cut -d" " -f1'; }
ver() { D '/usr/local/bin/etphonehome --version'; }
state_sum() { D 'cd /root && sha256sum .config/etphonehome/config.toml $(ls .android/adbkey .android/adbkey.pub 2>/dev/null)'; }

# --- upgrade from each old release -------------------------------------------------
for FROM in $FROMS; do
  section "upgrade $FROM -> $LATEST"
  if ! fetch_release "$FROM"; then fail "cannot download the $FROM Linux tarball"; continue; fi
  D 'pkill -x etphonehome; rm -rf /root/.config/etphonehome /root/.android /usr/local/bin/etphonehome* ; true' >/dev/null 2>&1
  # 1. install as a user does: the tarball's binary into /usr/local/bin
  docker cp "$WORK/rel/$FROM/etphonehome" "$DESKTOP:/usr/local/bin/etphonehome"
  D 'chmod 755 /usr/local/bin/etphonehome'
  [ "$(ver)" = "etphonehome ${FROM#v}" ] && pass "$FROM installed from its release tarball ($(ver))" || fail "$FROM tarball reports '$(ver)'"
  # 2. real saved state
  D "$ENVSET etphonehome save-profile up-wifi -t wifi --host $PHONE_IP --port 9102 -d 'my phone on home wifi' &&
     etphonehome save-profile up-usb -t usb --port 8891 -d 'cable' &&
     etphonehome save-profile up-bt -t bluetooth -a AA:BB:CC:DD:EE:FF -d 'paired in 2026'" >/tmp/etph-save.log 2>&1 || { cat /tmp/etph-save.log; fail "$FROM: save-profile failed"; }
  D "sed -i -e 's/^wifi_token = .*/wifi_token = \"UpgTok\"/' /root/.config/etphonehome/config.toml"
  D "sed -i -e 's/^dark_mode = false/dark_mode = true/' -e 's/^timeout = 30/timeout = 45/' -e 's/^buffer_size = 100/buffer_size = 250/' /root/.config/etphonehome/config.toml"
  if D "$ENVSET etphonehome --help" | grep -q adb-keygen; then
    D "$ENVSET etphonehome adb-keygen" >"$WORK/fp-before.txt" 2>&1 || { cat "$WORK/fp-before.txt"; fail "$FROM: adb-keygen failed"; }
    FP1=$(D "$ENVSET etphonehome adb-fingerprint 2>&1"); HAVEKEY=1
  else
    echo "$FROM has no built-in adb key (it used the system adb): key checks skipped for it"; FP1=none; HAVEKEY=0
  fi
  LIST1=$(D "$ENVSET etphonehome list-profiles 2>&1")
  S1=$(state_sum)
  SET1=$(D "grep -E '^(dark_mode|timeout|buffer_size|wifi_token|auto_reconnect|interface) ' /root/.config/etphonehome/config.toml")
  echo "saved state:"; echo "$S1"; echo "adb fingerprint: $FP1"
  echo "$LIST1" | grep -q up-wifi && echo "$LIST1" | grep -q up-bt && pass "$FROM: 3 profiles saved ($(echo "$LIST1" | grep -c .) lines listed)" || { echo "$LIST1"; fail "$FROM: profiles not saved/listed"; }
  # 3. tunnel with the old release
  client old-wifi connect up-wifi
  if wait_iface 25; then
    traffic "$FROM client <-> current phone core (saved profile, WiFi TLS)"
    # 4. update through the running tunnel, the way a user does
    T0=$(date +%s)
    if D "$ENVSET ETPH_SIGNING_KEY=/e2e/bin/release-signing.asc sh /e2e/bin/etph-update-linux.sh 2>&1" >"$WORK/update-$FROM.log"; then
      cat "$WORK/update-$FROM.log"
      pass "update ran from $FROM through the tunnel ($(( $(date +%s) - T0 ))s)"
    else
      cat "$WORK/update-$FROM.log"; fail "etph-update-linux.sh failed from $FROM"
    fi
    grep -q "signature ok" "$WORK/update-$FROM.log" && pass "release signature verified (gpg, keys/release-signing.asc)" || fail "release signature was not verified"
  else
    clog old-wifi; fail "$FROM client has no tunnel to the current phone core (cannot update through it)"
    docker network connect bridge "$DESKTOP" 2>/dev/null
    D "$ENVSET ETPH_SIGNING_KEY=/e2e/bin/release-signing.asc sh /e2e/bin/etph-update-linux.sh 2>&1" >"$WORK/update-$FROM.log" && pass "update ran from $FROM over the bridge" || { cat "$WORK/update-$FROM.log"; fail "update failed from $FROM"; }
    docker network disconnect bridge "$DESKTOP" 2>/dev/null; D 'ip route del default 2>/dev/null; true'
  fi
  client_stop; wait_iface_gone 10
  [ "$(ver)" = "etphonehome ${LATEST#v}" ] && pass "now $(ver) (was $FROM)" || fail "version after update is '$(ver)', wanted ${LATEST#v}"
  D 'test -x /usr/local/bin/etphonehome.previous && /usr/local/bin/etphonehome.previous --version' | grep -q "${FROM#v}" && pass "old client kept as etphonehome.previous" || fail "no .previous copy of $FROM"
  # 5. data and settings kept, tunnel reconnects
  S2=$(state_sum)
  [ "$S1" = "$S2" ] && pass "config.toml, adbkey and adbkey.pub unchanged byte for byte" || { echo "$S1"; echo "$S2"; fail "saved state changed by the update"; }
  if [ "$HAVEKEY" = 1 ]; then
    FP2=$(D "$ENVSET etphonehome adb-fingerprint 2>&1")
    [ "$FP1" = "$FP2" ] && pass "adb key fingerprint kept ($FP2)" || fail "adb fingerprint changed: '$FP1' -> '$FP2'"
  fi
  LIST2=$(D "$ENVSET etphonehome list-profiles 2>&1")
  [ "$LIST1" = "$LIST2" ] && pass "profile list identical under $LATEST" || { diff <(echo "$LIST1") <(echo "$LIST2"); fail "profile list differs after update"; }
  SET2=$(D "grep -E '^(dark_mode|timeout|buffer_size|wifi_token|auto_reconnect|interface) ' /root/.config/etphonehome/config.toml")
  [ -n "$SET1" ] && [ "$SET1" = "$SET2" ] && pass "settings kept: $(echo "$SET1" | tr '\n' ';')" || { echo "$SET1"; echo "$SET2"; fail "settings lost or changed"; }
  connect_ok "$LATEST reconnects the saved WiFi profile" up-wifi
  client new-usb connect up-usb
  if wait_iface 25; then traffic "$LATEST reconnects the saved USB profile"; else clog new-usb; fail "$LATEST: saved USB profile does not connect"; fi
  client_stop; wait_iface_gone 10
done

# --- rollback of a failed update ------------------------------------------------------------
section "failed updates keep the working client ($LATEST installed)"
# a local release mirror inside the desktop container, made from the real newest release
mkdir -p "$WORK/mirror/real"
for f in "etphonehome-linux-$LATEST.tar.gz" SHA256SUMS SHA256SUMS.asc; do
  curl -fsSL --retry 3 -o "$WORK/mirror/real/$f" "$(rel_url "$LATEST" "$f")" || { fail "cannot download $f of $LATEST"; }
done
docker cp "$WORK/mirror" "$DESKTOP:/mirror"
D 'cd /mirror && mkdir -p v9.9.9 && (python3 -m http.server 8099 --bind 127.0.0.1 >/tmp/mirror.log 2>&1 &) ; sleep 1; curl -fsS http://127.0.0.1:8099/real/SHA256SUMS >/dev/null' && pass "local release mirror up" || fail "local mirror did not start"
F=etphonehome-linux-v9.9.9.tar.gz
mk() { # mk <name of case dir> : fresh v9.9.9 dir from the real release, caller then breaks it
  D "rm -rf /mirror/v9.9.9 && mkdir -p /mirror/v9.9.9 && cp /mirror/real/etphonehome-linux-$LATEST.tar.gz /mirror/v9.9.9/$F"
}
sums() { D "cd /mirror/v9.9.9 && sha256sum $F > SHA256SUMS"; }
mkbin() { # mkbin <shell script body>: a v9.9.9 tarball whose etphonehome is that script, with matching SHA256SUMS
  D "rm -rf /mirror/v9.9.9 /tmp/mk && mkdir -p /mirror/v9.9.9 /tmp/mk && printf '%s\n' '#!/bin/sh' '$1' > /tmp/mk/etphonehome && chmod 755 /tmp/mk/etphonehome && tar -C /tmp/mk -czf /mirror/v9.9.9/$F etphonehome && cd /mirror/v9.9.9 && sha256sum $F > SHA256SUMS"
}
BEFORE=$(bin_sha)
expect_kept() { # label: the update must have failed and left the installed client untouched and working
  local rc=$1 label=$2
  if [ "$rc" != 0 ]; then pass "$label: update refused (exit $rc)"; else fail "$label: update claimed success"; fi
  [ "$(bin_sha)" = "$BEFORE" ] && pass "$label: installed client byte-identical" || fail "$label: installed client changed"
  [ "$(ver)" = "etphonehome ${LATEST#v}" ] && pass "$label: old client still runs ($(ver))" || fail "$label: installed client broken ('$(ver)')"
  D 'ls /usr/local/bin/ | grep -q "^\.etph-update"' && fail "$label: temp files left in /usr/local/bin"
  return 0
}
runup() { D "$ENVSET ETPH_DOWNLOAD_BASE=http://127.0.0.1:8099 sh /e2e/bin/etph-update-linux.sh v9.9.9 $* >/tmp/up.log 2>&1"; local rc=$?; D 'tail -3 /tmp/up.log' | sed 's/^/    /'; return $rc; }
# gives each case a good SHA256SUMS of the REAL tarball first, then breaks the file
mk; D "cd /mirror/v9.9.9 && sha256sum $F > SHA256SUMS && printf 'x' | dd of=$F bs=1 seek=100000 conv=notrunc 2>/dev/null"
runup; expect_kept $? "corrupt download (one byte flipped, checksum from the real release)"
mk; D "cd /mirror/v9.9.9 && sha256sum $F > SHA256SUMS && truncate -s 700000 $F"
runup; expect_kept $? "truncated download"
mk; D "cd /mirror/v9.9.9 && echo 'this is not a release' > $F && sha256sum $F > SHA256SUMS"
runup; expect_kept $? "download that is not a tarball but has a matching checksum"
mk; D "cd /mirror/v9.9.9 && rm -f SHA256SUMS"
runup; expect_kept $? "no SHA256SUMS published"
mk; D "cd /mirror/v9.9.9 && echo '0000000000000000000000000000000000000000000000000000000000000000  other.tar.gz' > SHA256SUMS"
runup; expect_kept $? "tarball not listed in SHA256SUMS"
mkbin 'exit 1'
runup; expect_kept $? "new binary that does not run (checksum matches)"
mkbin 'echo etphonehome 1.2.3'
runup; expect_kept $? "new binary that reports another version"
# installed copy that fails only once it is in place (the temp copy passes the smoke run): must be put back
mkbin 'case "$0" in */.etph-update.*) echo "etphonehome 9.9.9" ;; *) echo broken >&2; exit 3 ;; esac'
runup; RC=$?
[ "$RC" != 0 ] && pass "failing installed copy: update reported failure (exit $RC)" || fail "failing installed copy: update claimed success"
[ "$(bin_sha)" = "$BEFORE" ] && pass "failing installed copy: previous client put back, byte-identical" || fail "failing installed copy: previous client NOT restored"
[ "$(ver)" = "etphonehome ${LATEST#v}" ] && pass "failing installed copy: client runs again" || fail "client broken after the restore"
# a tampered SHA256SUMS with the real signature
mk; D "cd /mirror/v9.9.9 && cp /mirror/real/SHA256SUMS . && cp /mirror/real/SHA256SUMS.asc . && sed -i '1s/^./0/' SHA256SUMS && sed -i \"s/etphonehome-linux-$LATEST/etphonehome-linux-v9.9.9/\" SHA256SUMS"
D "cd /mirror/v9.9.9 && grep -c . SHA256SUMS >/dev/null"
RC=0; D "$ENVSET ETPH_SIGNING_KEY=/e2e/bin/release-signing.asc ETPH_DOWNLOAD_BASE=http://127.0.0.1:8099 sh /e2e/bin/etph-update-linux.sh v9.9.9 >/tmp/up.log 2>&1" || RC=$?
D 'tail -3 /tmp/up.log' | sed 's/^/    /'
expect_kept $RC "tampered SHA256SUMS under the release signature"
# after all of it the user's client still connects
connect_ok "after the failed updates ($LATEST kept)" up-wifi
S3=$(state_sum)
[ "$S3" = "$S2" ] && pass "saved state untouched by the failed updates" || fail "saved state changed by failed updates"

echo
echo "upgrade suite summary: $PASS passed, $FAIL failed"
for f in "${FAILED[@]}"; do echo "  failed: $f"; done
docker cp "$DESKTOP:/e2e/logs" "$OUT/desktop-logs" >/dev/null 2>&1 || true
cp "$WORK"/update-*.log "$OUT/" 2>/dev/null || true
[ "$FAIL" -eq 0 ]
