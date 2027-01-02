#!/usr/bin/env bash
# The REAL Android app (APK on an Android emulator, KVM) giving a desktop
# real internet. Everything the JVM stand-in can't prove: the app's UI and
# foreground service, its USB server behind a real `adb forward`, Bouncy
# Castle TLS on the Android runtime, the userspace relay on ART, and the
# phone keeping its own connectivity (no VPN, no tun0) while it relays.
#
# The desktop is the release `etphonehome` in a network namespace whose only
# way out is the tunnel (its loopback port 8888 is bridged to the adb
# forward through a unix socket). "The internet" for the phone is the
# emulator's own network; services on this host are reachable from the
# phone as 10.0.2.2 (bulk download/upload with digests, UDP).
#
#   USB         start from the UI, isolation check, HTTPS/DNS/bulk/upload/
#               UDP/parallel through the phone, phone's own HTTP during the
#               session, status + live stats in the UI
#   app killed  force-stop mid-transfer: desktop drops the tunnel, no
#               leftovers; relaunch + Start: desktop reconnects by itself
#   Stop        the UI Stop button ends the session and the service
#   Port        saved port setting: refuses 80/1023/70000/blank, survives a process kill, Start/auto-start/accessory all listen on it,
#               a desktop client with --port reaches it, the old 8888 is closed, a restart note while running
#   Root mode   switch on without root for the app: falls back to the userspace relay, the details' Path line says so, real internet works
#   WiFi TLS    (images with WiFi) token from the UI, TLS 1.3 on ART
#   Free/Pro    (APK built with -PbillingTestHooks=true; no Play Store on these images, so the
#               app is Free): Pro line, Wi-Fi refused with the Pro note + the Upgrade screen,
#               free stops sharing when the computer leaves, refuses a router and a second
#               computer, refuses auto-start; then the test hook makes it Pro: auto-start,
#               keeps waiting after a session (auto-reconnect), router + second computer
#               admitted, data usage per computer and kind of traffic
#   upgrade     (with a previous APK) install it, note the pairing token,
#               upgrade in place to this build: token kept, app works.
#               A previous release from before the app-id change
#               (com.etphonehome) instead: this build installs next to it,
#               the old-app notice shows, opens its App info page, and goes
#               away once the old app is uninstalled
#
# Usage: android-emulator-e2e.sh <api> <image tag> <apk> <etphonehome> [<previous apk>]
set -uo pipefail
API=$1
IMGTAG=$2
APK=$(readlink -f "$3")
BIN=$(readlink -f "$4")
PREV_APK=${5:+$(readlink -f "$5")}
HERE=$(cd "$(dirname "$0")" && pwd)
SDK=${ANDROID_HOME:-$HOME/android-sdk}
export PATH="$SDK/platform-tools:$SDK/emulator:$SDK/cmdline-tools/latest/bin:$PATH"
LOG=${EMU_LOG:-$PWD/emulator-results/api$API}
mkdir -p "$LOG"
# App id since 0.7.0 (Google Play "Errant Solutions ETPH"); the Kotlin classes keep the
# com.etphonehome package, so components are named in full. Releases up to 0.6.1 were
# LEGACY_PKG: a different app id, which Android installs next to the new one.
PKG=solutions.errant.etph
ACT=$PKG/com.etphonehome.MainActivity
LEGACY_PKG=com.etphonehome
NS=etphdesk$API
PASS=0
FAIL=0
FAILED=()
pass() { echo "PASS: [API $API] $*"; PASS=$((PASS + 1)); }
fail() { echo "FAIL: [API $API] $*"; FAIL=$((FAIL + 1)); FAILED+=("$*"); }
now_ms() { date +%s%3N; }
PIDS=()
cleanup() {
  ip netns pids "$NS" 2>/dev/null | xargs -r kill -9 2>/dev/null
  ip netns del "$NS" 2>/dev/null
  for p in "${PIDS[@]}"; do kill "$p" 2>/dev/null; done
  adb emu kill >/dev/null 2>&1
  sleep 2
  pkill -f "qemu-system.*etph$API" 2>/dev/null
  rm -f /tmp/etph-fwd-*.sock
  # give the disk back to the next API level's emulator
  [ -n "${AVD_DIR:-}" ] && rm -rf "$AVD_DIR"
}
trap cleanup EXIT

# --- emulator -----------------------------------------------------------------
# Do not boot a guest on a starved host (run 54994: rw-man-06 at load 18-20 on 8 cores, API 34 boot 305 s
# instead of ~95 s, empty UI trees, 12 failures). Waits for free cores; fails as "host starved" if none come.
"$HERE/wait-for-capacity.sh" 4
rc=$?
if [ "$rc" = 75 ]; then
  # No room on this host: the level did not run. Say so (marker file + exit 75); never count it as a pass.
  echo "NOT RUN: [API $API] no idle CPU for the emulator on $(hostname); none of this level's checks ran"
  echo "NOT RUN $(hostname)" >"$LOG/NOT-RUN"
  exit 75
fi
[ "$rc" = 0 ] || { echo "FAIL: [API $API] capacity check broke (exit $rc)"; exit 1; }
IMG="system-images;android-$API;$IMGTAG;x86_64"
yes | sdkmanager --sdk_root="$SDK" --licenses >/dev/null 2>&1 || true
sdkmanager --sdk_root="$SDK" "emulator" "platform-tools" "$IMG" >/dev/null || { echo "sdkmanager failed"; exit 1; }
# A phone-sized screen (the default AVD is 320x640, where system dialogs
# cover the app).
echo no | avdmanager create avd -n "etph$API" -k "$IMG" -d pixel_5 --force >/dev/null
# pixel_5 asks for a 6 GB userdata partition (7.4 GB free needed at boot); the third emulator of a
# run died on "Not enough space to create userdata partition. Available 4327 MB" (run 1278, API 26).
# The tests need a fraction of that.
AVD_DIR="${ANDROID_AVD_HOME:-$HOME/.android/avd}/etph$API.avd"
if [ -f "$AVD_DIR/config.ini" ]; then
  # Whitespace-tolerant: a 'disk.dataPartition.size = 6G' line (any spacing) must go too, or the
  # emulator still asks for 6 GB x1.2 (run 31991, API 26: "need 7372.80 MB, available 7249").
  sed -i -E '/^[[:space:]]*disk\.dataPartition\.size[[:space:]]*=/d' "$AVD_DIR/config.ini"
  echo "disk.dataPartition.size=2G" >>"$AVD_DIR/config.ini"
  grep -n 'dataPartition' "$AVD_DIR/config.ini" | sed "s/^/avd config: /"
else
  echo "FAIL: [API $API] no AVD config.ini at $AVD_DIR (avdmanager put it elsewhere): the data partition size cannot be capped"
  ls -la "${ANDROID_AVD_HOME:-$HOME/.android/avd}" 2>&1 | head
fi
ls -l /dev/kvm
boot_emulator() { # one emulator boot, 0 = booted
  adb emu kill >/dev/null 2>&1
  pkill -f "qemu-system.*etph$API" 2>/dev/null
  sleep 2
  # From the second boot on, hand the emulator public resolvers instead of the host's: API 34 boots
  # whose every DNS lookup failed (runs 769, 2026-11-11 and 2026-11-06) all came from the host
  # resolver path, and API 26/36 on the same host were fine.
  local dns=()
  [ "${BOOT_ATTEMPT:-1}" -gt 1 ] && dns=(-dns-server 1.1.1.1,9.9.9.9)
  emulator -avd "etph$API" -no-window -no-audio -no-boot-anim -no-snapshot -no-metrics \
    -writable-system -gpu swiftshader_indirect -accel on -memory 3072 -cores 2 -port 5554 "${dns[@]}" >"$LOG/emulator.log" 2>&1 &
  PIDS+=($!)
  export ANDROID_SERIAL=emulator-5554
  adb start-server >/dev/null
  T0=$(now_ms)
  local booted=0
  for _ in $(seq 1 180); do
    [ "$(adb shell getprop sys.boot_completed 2>/dev/null | tr -d '\r')" = 1 ] && { booted=1; break; }
    sleep 2
  done
  if [ $booted != 1 ]; then
    tail -40 "$LOG/emulator.log"
    return 1
  fi
  echo "emulator API $API booted in $(( ($(now_ms) - T0) / 1000 ))s"
  adb shell settings put global window_animation_scale 0
  adb shell settings put global transition_animation_scale 0
  adb shell settings put global animator_duration_scale 0
  adb shell svc power stayon true
  adb shell wm dismiss-keyguard >/dev/null 2>&1
  adb shell input keyevent 82
}
# sys.boot_completed does not mean the emulated network is up: a boot can come up with a Wi-Fi/DNS
# path that never works (2026-11-06, API 34: every DNS lookup and every connection from the phone,
# its own included, failed for the whole run). Gate on the phone resolving and reaching a public
# host itself, before the app is involved; a boot without it is thrown away and redone. If no boot
# in ATTEMPTS has network the run fails here, naming the cause, rather than as 18 app failures.
phone_has_network() { # waits up to $1 seconds
  local r _
  for _ in $(seq 1 $(($1 / 5))); do
    r=$(adb shell '(printf "GET / HTTP/1.0\r\nHost: example.com\r\n\r\n"; sleep 3) | toybox nc -w 8 example.com 80 | head -1' 2>/dev/null | tr -d '\r')
    case "$r" in *" 200"*) return 0 ;; esac
    sleep 2
  done
  return 1
}

settle() {
  for _ in $(seq 1 20); do
    adb shell am broadcast -a android.intent.action.CLOSE_SYSTEM_DIALOGS >/dev/null 2>&1
    F=$(adb shell dumpsys window 2>/dev/null | grep -m1 mCurrentFocus | tr -d '\r')
    case "$F" in
      *"Not Responding"* | *"Application Error"*) adb shell input keyevent KEYCODE_ENTER; sleep 2 ;;
      *null* | "") sleep 2 ;;
      *) return 0 ;;
    esac
  done
}

EMU_ATTEMPTS=5
for attempt in $(seq 1 $EMU_ATTEMPTS); do
  BOOT_ATTEMPT=$attempt
  if ! boot_emulator; then
    echo "emulator API $API attempt $attempt/$EMU_ATTEMPTS: did not boot"
    [ "$attempt" = "$EMU_ATTEMPTS" ] && { echo "FAIL: [API $API] emulator did not boot"; exit 1; }
    continue
  fi
  settle
  if phone_has_network 60; then
    [ "$attempt" -gt 1 ] && echo "emulator API $API: network came up on boot attempt $attempt"
    break
  fi
  echo "emulator API $API attempt $attempt/$EMU_ATTEMPTS: booted but the phone has no network (DNS/HTTP to example.com)"
  adb shell ip addr 2>&1 | grep -E "inet |^[0-9]+:" | head -10
  adb shell ip route 2>&1 | head -5
  adb shell getprop net.dns1
  {
    echo "== guest interfaces and why (a boot with no eth0/wlan0 at all is the guest NIC, not DNS)"
    adb shell 'ls /sys/class/net; dmesg 2>/dev/null | grep -iE "eth0|virt_wifi|hwsim|virtio_net|e1000" | tail -15; logcat -d -b all 2>/dev/null | grep -iE "wificond|netd.*eth0|ConnectivityService.*(eth|wlan)|virt_wifi" | tail -15'
    echo "== emulator process netsim/slirp lines"; grep -iE "netsim|slirp|network|eth0|dns" "$LOG/emulator.log" | tail -15
    echo "== attempt $attempt: by IP (egress) vs by name (DNS)"
    adb shell 'ping -c1 -W3 1.1.1.1; ping -c1 -W3 example.com; getprop | grep -i -E "dns|net\.|wifi"; dumpsys connectivity | grep -i -E "dns|validated|NetworkAgentInfo" | head -20'
    echo "== host resolv.conf"; cat /etc/resolv.conf; getent hosts example.com
  } >"$LOG/network-diag-attempt$attempt.log" 2>&1
  cp "$LOG/emulator.log" "$LOG/emulator-attempt$attempt.log" 2>/dev/null
  if [ "$attempt" = "$EMU_ATTEMPTS" ]; then
    echo "FAIL: [API $API] the emulator never got working network in $EMU_ATTEMPTS boots (host DNS/egress or emulator networking, not the app)"
    exit 1
  fi
done

# --- UI helpers -----------------------------------------------------------------
# Swipes scaled to the emulator's real screen: the fixed 1080x2400 coordinates were off screen on API 26's small display.
swipe_down() { local sz w h; sz=$(adb shell wm size 2>/dev/null | tr -d '\r' | grep -o '[0-9]*x[0-9]*' | tail -1); w=${sz%x*}; h=${sz#*x}; : "${w:=1080}" "${h:=2400}"; adb shell input swipe $((w / 2)) $((h / 2)) $((w / 2)) $((h / 5)) 200; }
swipe_up() { local sz w h; sz=$(adb shell wm size 2>/dev/null | tr -d '\r' | grep -o '[0-9]*x[0-9]*' | tail -1); w=${sz%x*}; h=${sz#*x}; : "${w:=1080}" "${h:=2400}"; adb shell input swipe $((w / 2)) $((h / 5)) $((w / 2)) $((h / 2)) 200; }
dump() {
  local i err
  for i in 1 2 3 4 5; do
    err=$(adb exec-out uiautomator dump /dev/tty 2>&1 >"$LOG/ui.raw"; true)
    sed 's/UI hierchary dumped to.*//' "$LOG/ui.raw" >"$LOG/ui.xml"
    # A system dialog over the app ("isn't responding", etc.): clear it.
    if grep -q "package=\"$PKG\"" "$LOG/ui.xml"; then return 0; fi
    # Empty dump (run 1904, API 34: ~25 min of empty dumps on a loaded host, same code was green
    # in run 1900): a stale uiautomator holding the accessibility connection or a busy
    # system_server. Say why, kill any stale instance, back off, relaunch.
    echo "dump: no app tree (attempt $i): $(head -c 160 "$LOG/ui.raw" | tr '\n' ' ')${err:+ | $err}"
    adb shell 'pkill -f uiautomator 2>/dev/null; killall uiautomator 2>/dev/null' >/dev/null 2>&1 || true
    settle
    adb shell am start -n "$ACT" >/dev/null 2>&1
    sleep $((i * 3))
  done
}
ui() { # id -> "x y|text"
  # Matched on the app's package + the ":id/<name>" suffix: the resource-id prefix is the
  # resource package, which need not equal the app id.
  python3 - "$LOG/ui.xml" "$PKG" "$1" <<'PY'
import re, sys, xml.etree.ElementTree as ET
try:
    root = ET.parse(sys.argv[1]).getroot()
except ET.ParseError:
    sys.exit(1)
for n in root.iter("node"):
    if n.get("package") == sys.argv[2] and (n.get("resource-id") or "").endswith(":id/" + sys.argv[3]):
        a, b, c, d = map(int, re.findall(r"\d+", n.get("bounds")))
        print(f"{(a+c)//2} {(b+d)//2}|{n.get('text')}")
        sys.exit(0)
sys.exit(1)
PY
}
tap() { # id
  local r
  for _ in 1 2 3 4 5; do
    dump
    r=$(ui "$1") && { adb shell input tap ${r%%|*}; return 0; }
    # scrolled off screen? scroll down a bit and retry
    swipe_down
    sleep 1
  done
  # ...or above the current scroll position (the Pro cards made the screen longer than one page).
  for _ in 1 2 3 4 5 6; do
    swipe_up
    sleep 1
    dump
    r=$(ui "$1") && { adb shell input tap ${r%%|*}; return 0; }
  done
  return 1
}
text_of() { # id -> text; scrolls down when the view is off screen (WiFi mode's panel pushes it down)
  local r
  for _ in 1 2 3; do
    dump
    r=$(ui "$1") && { printf '%s\n' "${r#*|}"; return 0; }
    swipe_down
    sleep 1
  done
  # Not below the current scroll position: it may be above (a longer Pro screen leaves the view scrolled past it).
  for _ in 1 2 3 4 5 6; do
    swipe_up
    sleep 1
    dump
    r=$(ui "$1") && { printf '%s\n' "${r#*|}"; return 0; }
  done
  return 1
}
# A switch is set to a wanted state by READING it, never by a blind tap: a tap that did not register (a slow
# emulator) or a state left over from the phase before turned "on" into "off" and the kernel NAT phase then ran
# with Root mode off (run 64707, API 34: no Path line at all).
switch_state() { # id -> on|off (scrolls like text_of), non-zero when not found
  local i st
  for i in 0 1 2 3 4 5; do
    dump
    st=$(python3 - "$LOG/ui.xml" "$PKG" "$1" <<'PY'
import sys, xml.etree.ElementTree as ET
try:
    root = ET.parse(sys.argv[1]).getroot()
except ET.ParseError:
    sys.exit(1)
for n in root.iter("node"):
    if n.get("package") == sys.argv[2] and (n.get("resource-id") or "").endswith(":id/" + sys.argv[3]):
        print("on" if n.get("checked") == "true" else "off"); sys.exit(0)
sys.exit(1)
PY
) && { echo "$st"; return 0; }
    if [ "$i" -lt 2 ]; then swipe_down; else swipe_up; fi
    sleep 1
  done
  return 1
}
set_switch() { # id on|off
  local st _
  for _ in 1 2 3; do
    st=$(switch_state "$1") || return 1
    [ "$st" = "$2" ] && return 0
    tap "$1" || return 1
    sleep 2
  done
  [ "$(switch_state "$1")" = "$2" ]
}
# The Wi-Fi panel fills in after the radio tap (run 64707, API 36: both the token and the "Pro required" note were
# empty one second after the tap, so the upgrade check read '' as "token lost"). Wait for the token OR the Pro note.
wifi_token_wait() {
  local t _
  for _ in $(seq 1 10); do
    t=$(text_of wifiIpText | grep -o 'Auth Token: [^ ]*' | head -1 | cut -d' ' -f3)
    [ -n "$t" ] && { echo "$t"; return 0; }
    [ -n "$(text_of proRequiredText)" ] && return 0
    sleep 3
  done
  return 0
}
launch() { adb shell am start -W -n "$ACT" >/dev/null; sleep 2; }
# Test builds only (-PbillingTestHooks=true): force Pro (true), Free (false) or ask Play (clear).
pro_hook() { adb shell am broadcast -n "$PKG/com.etphonehome.billing.TestHookReceiver" --es pro "$1" >/dev/null 2>&1; sleep 2; }
wait_log() { # pattern seconds
  local n=$(($2 * 2))
  for _ in $(seq 1 $n); do adb logcat -d -s ETPhoneHome:* 2>/dev/null | grep -q "$1" && return 0; sleep 0.5; done
  return 1
}
start_mode() { # radio id
  launch
  tap "$1" || return 1
  sleep 1
  tap startButton || return 1
  # Android 13+: notification permission prompt on first Start.
  sleep 2
  dump
  if grep -q 'permission_allow_button' "$LOG/ui.xml"; then
    python3 - "$LOG/ui.xml" <<'PY' | { read -r x y && adb shell input tap "$x" "$y"; }
import re, sys, xml.etree.ElementTree as ET
for n in ET.parse(sys.argv[1]).getroot().iter("node"):
    if n.get("resource-id", "").endswith("permission_allow_button"):
        a, b, c, d = map(int, re.findall(r"\d+", n.get("bounds"))); print((a+c)//2, (b+d)//2); break
PY
  fi
  return 0
}
# Record headers look like "* ServiceRecord{1a2b u0 solutions.errant.etph/com.etphonehome.service.TetherService}".
service_count() { adb shell dumpsys activity services $PKG 2>/dev/null | grep -c "ServiceRecord{.* $PKG/"; }
no_service_within() { # seconds: the service record is gone (it lingers briefly after a stop)
  for _ in $(seq 1 $(($1 * 2))); do [ "$(service_count)" = 0 ] && return 0; sleep 0.5; done
  echo "--- dumpsys activity services $PKG (still listed):"
  adb shell dumpsys activity services $PKG 2>/dev/null | grep -A12 "ServiceRecord{" | head -40
  return 1
}

# --- host services the phone reaches as 10.0.2.2 ----------------------------------
SRV=$(mktemp -d)
head -c 52428800 /dev/urandom >"$SRV/big.bin"
sha256sum "$SRV/big.bin" | cut -d' ' -f1 >"$SRV/big.sha256"
for i in $(seq -w 0 29); do head -c 262144 /dev/urandom >"$SRV/p$i"; done
(cd "$SRV" && sha256sum p* >par.sha256)
(cd "$SRV" && exec python3 -m http.server 8080 --bind 127.0.0.1 >"$LOG/http.log" 2>&1) &
PIDS+=($!)
DNS_BIND=127.0.0.1 DNS_ANSWER=10.0.2.2 python3 "$HERE/e2e-target-services.py" >"$LOG/services.log" 2>&1 &
PIDS+=($!)
HOST_FROM_PHONE=10.0.2.2

# --- desktop namespace ----------------------------------------------------------
ip netns del "$NS" 2>/dev/null
ip netns add "$NS"
ip -n "$NS" link set lo up
mkdir -p "/etc/netns/$NS" /tmp/etph-shim
echo "nameserver 8.8.8.8" >"/etc/netns/$NS/resolv.conf"
# adb inside the namespace: the real forward is made outside by this script.
cat >/tmp/etph-shim/adb <<'EOF'
#!/bin/sh
echo "$*" >> /tmp/etph-shim/adb-calls.log
case "$*" in devices*) printf 'List of devices attached\nemulator-5554\tdevice\n' ;; esac
exit 0
EOF
printf '#!/bin/sh\necho "$*" >> /tmp/etph-shim/resolvectl.log\n' >/tmp/etph-shim/resolvectl
chmod +x /tmp/etph-shim/adb /tmp/etph-shim/resolvectl
bridge_port() { # desktop-ns port -> this host's 127.0.0.1:port (the adb forward)
  rm -f "/tmp/etph-fwd-$1.sock"
  socat "UNIX-LISTEN:/tmp/etph-fwd-$1.sock,fork" "TCP:127.0.0.1:$1" &
  PIDS+=($!)
  ip netns exec "$NS" socat "TCP-LISTEN:$1,bind=127.0.0.1,fork,reuseaddr" "UNIX-CONNECT:/tmp/etph-fwd-$1.sock" &
  PIDS+=($!)
}
D() { ip netns exec "$NS" bash -c "$1"; }
client() { # name args...
  local name=$1
  shift
  ip netns exec "$NS" env PATH="/tmp/etph-shim:$PATH" RUST_LOG=info "$BIN" "$@" >"$LOG/$name.log" 2>&1 &
  CLIENT=$!
}
client_stop() { kill -INT "$CLIENT" 2>/dev/null; for _ in $(seq 1 100); do kill -0 "$CLIENT" 2>/dev/null || return 0; sleep 0.1; done; kill -9 "$CLIENT" 2>/dev/null; return 1; }
iface_up() { D 'ip -4 addr show etph0 2>/dev/null | grep -q 10.0.0.1'; }
wait_iface() { local n=$(($1 * 10)); for _ in $(seq 1 $n); do iface_up && return 0; sleep 0.1; done; return 1; }
wait_iface_gone() { local n=$(($1 * 10)); for _ in $(seq 1 $n); do D 'ip link show etph0 >/dev/null 2>&1' || return 0; sleep 0.1; done; return 1; }
BASE_ROUTES=$(D 'ip -4 route show | sort')
no_leftovers() {
  if iface_up || [ "$(D 'ip -4 route show | sort')" != "$BASE_ROUTES" ]; then fail "$1: TUN/route left behind"; else pass "$1: no TUN device or route left behind"; fi
}
traffic() { # label: the full real-internet check through the phone
  local code want got
  code=$(D "curl -sS -m 30 -o /dev/null -w '%{http_code}' https://example.com/")
  [ "$code" = 200 ] && pass "$1: public HTTPS https://example.com -> 200 through the phone" || fail "$1: HTTPS ($code)"
  D 'getent ahostsv4 example.org >/dev/null' && pass "$1: DNS through the phone" || fail "$1: DNS"
  want=$(cat "$SRV/big.sha256")
  got=$(D "curl -sS -m 180 http://$HOST_FROM_PHONE:8080/big.bin | sha256sum | cut -d' ' -f1")
  [ "$want" = "$got" ] && pass "$1: 50 MiB download through the phone, sha256 intact" || fail "$1: 50 MiB download (got $got)"
}
phone_own_http() { # the phone's own traffic works while it relays
  local r
  # toybox nc quits as soon as its stdin ends, before the reply arrives:
  # keep stdin open for a few seconds.
  r=$(adb shell '(printf "GET / HTTP/1.0\r\nHost: example.com\r\n\r\n"; sleep 5) | toybox nc -w 10 example.com 80 | head -1' 2>/dev/null | tr -d '\r')
  echo "$r" | grep -q " 200" && pass "$1: the phone's own HTTP works during the session ($r)" || fail "$1: phone's own connectivity ($r)"
  if adb shell ip link 2>/dev/null | grep -q "tun0"; then fail "$1: a tun0 (VPN) exists on the phone"; else pass "$1: no VPN/tun0 on the phone"; fi
}

if D "curl -sS -m 5 -o /dev/null https://example.com/" 2>/dev/null; then
  echo "FAIL: desktop namespace reaches the internet without the tunnel: test would prove nothing"; exit 1
fi
pass "isolation: the desktop namespace has no way out before tethering"

# --- upgrade: previous APK -> this build -----------------------------------------
HAS_WIFI=0
adb shell ip -4 addr show wlan0 2>/dev/null | grep -q "inet " && HAS_WIFI=1
if [ -n "$PREV_APK" ]; then
  adb uninstall "$PKG" >/dev/null 2>&1
  adb uninstall "$LEGACY_PKG" >/dev/null 2>&1
  adb install "$PREV_APK" >"$LOG/install-prev.log" 2>&1 || { cat "$LOG/install-prev.log"; fail "previous APK did not install"; }
  PREV_PKGS=$(adb shell pm list packages 2>/dev/null | tr -d '\r')
  if grep -qx "package:$PKG" <<<"$PREV_PKGS"; then
    OLDV=$(adb shell dumpsys package $PKG | grep -m1 versionName | tr -d ' \r')
    # A previous build that has the test hook (built with -PbillingTestHooks=true) is made Pro first, so it has a
    # pairing token to compare; a plain release ignores the broadcast and stays Free (see OLDPRO below).
    pro_hook true
    launch; tap radioWifi; sleep 1
    TOK1=$(wifi_token_wait)
    # Since 0.9.0 the Wi-Fi token panel is Pro-only, and a release APK has no test hook to
    # make it Pro: a free previous release shows the Pro panel and never creates a token.
    OLDPRO=
    [ -z "$TOK1" ] && OLDPRO=$(text_of proRequiredText)
    if adb install -r "$APK" >"$LOG/install-up.log" 2>&1; then
      NEWV=$(adb shell dumpsys package $PKG | grep -m1 versionName | tr -d ' \r')
      # Wi-Fi (and its token panel) is Pro since 0.9.0: look at the token as a Pro user would.
      pro_hook true
      launch; tap radioWifi; sleep 1
      TOK2=$(wifi_token_wait)
      pro_hook clear
      pass "upgrade in place: $OLDV -> $NEWV installed over the previous release (adb install -r)"
      if [ "$HAS_WIFI" = 1 ] && [ -n "$OLDPRO" ]; then
        echo "SKIP: [API $API] upgrade token check: previous release $OLDV is Free here (Wi-Fi token is Pro-only, releases have no test hook), so it has no token to keep"
        [ -n "$TOK2" ] && pass "upgraded app (Pro) shows a pairing token" || fail "upgraded app (Pro) shows no pairing token"
      elif [ "$HAS_WIFI" = 1 ]; then
        [ -n "$TOK1" ] && [ "$TOK1" = "$TOK2" ] && pass "upgrade kept the pairing token (saved desktops keep working)" \
          || fail "upgrade changed/lost the pairing token ('$TOK1' -> '$TOK2')"
      fi
    else
      cat "$LOG/install-up.log"
      fail "this build does not install over the previous release (users could not upgrade)"
      # Test THIS build from here on, not the previous one left installed.
      adb uninstall "$PKG" >/dev/null 2>&1
      adb install "$APK" >/dev/null 2>&1
    fi
  elif grep -qx "package:$LEGACY_PKG" <<<"$PREV_PKGS"; then
    # The previous release predates the app-id change (com.etphonehome -> solutions.errant.etph):
    # Android installs this build NEXT TO it. Prove both stay installed and the new app tells the
    # user about the old one (banner + its App info page, where Uninstall is) instead of leaving
    # it behind silently, and that the banner goes away once the old app is gone.
    OLDV=$(adb shell dumpsys package $LEGACY_PKG | grep -m1 versionName | tr -d ' \r')
    adb install -r "$APK" >"$LOG/install-up.log" 2>&1 || { cat "$LOG/install-up.log"; echo "FAIL: install"; exit 1; }
    BOTH=$(adb shell pm list packages 2>/dev/null | tr -d '\r')
    if grep -qx "package:$PKG" <<<"$BOTH" && grep -qx "package:$LEGACY_PKG" <<<"$BOTH"; then
      pass "new app id installs next to the old release ($LEGACY_PKG $OLDV kept, not replaced)"
    else
      fail "after installing $PKG next to $LEGACY_PKG: $(grep -E "$PKG|$LEGACY_PKG" <<<"$BOTH" | tr '\n' ' ')"
    fi
    launch
    LT=$(text_of legacyAppText)
    if grep -q "old ET Phone Home app is still installed" <<<"$LT"; then
      pass "new app shows the old-app notice while $LEGACY_PKG is installed"
    else
      fail "no old-app notice with $LEGACY_PKG installed (got '$LT')"
    fi
    if tap legacyAppButton; then
      sleep 3
      adb exec-out uiautomator dump /dev/tty 2>/dev/null | sed 's/UI hierchary dumped to.*//' >"$LOG/legacy-settings.xml"
      if grep -q 'package="com.android.settings"' "$LOG/legacy-settings.xml" && grep -q 'ET Phone Home' "$LOG/legacy-settings.xml"; then
        pass "old-app button opens the old app's App info page (Uninstall)"
      else
        fail "old-app button did not open the old app's App info page (see legacy-settings.xml)"
      fi
      # What a user does: uninstall on that page, then come back to this app (onResume re-checks).
      adb uninstall "$LEGACY_PKG" >/dev/null 2>&1
      adb shell input keyevent KEYCODE_BACK
      sleep 2
    else
      fail "old-app button not found"
      adb uninstall "$LEGACY_PKG" >/dev/null 2>&1
      launch
    fi
    dump
    if ui legacyAppText >/dev/null; then
      fail "old-app notice still shown after $LEGACY_PKG was uninstalled"
    else
      pass "old-app notice gone once $LEGACY_PKG is uninstalled"
    fi
  else
    fail "previous APK installed as neither $PKG nor $LEGACY_PKG"
    adb install -r "$APK" >/dev/null 2>&1
  fi
else
  adb install -r "$APK" >"$LOG/install.log" 2>&1 || { cat "$LOG/install.log"; echo "FAIL: install"; exit 1; }
  pass "fresh install: $(adb shell dumpsys package $PKG | grep -m1 versionName | tr -d ' \r') installed on a clean emulator"
fi
# UPGRADE_ONLY=1 (play-upgrade-proof.yml): the install / in-place upgrade part only.
if [ "${UPGRADE_ONLY:-0}" = 1 ]; then
  echo
  echo "emulator API $API upgrade-only summary: $PASS passed, $FAIL failed"
  for f in "${FAILED[@]}"; do echo "  failed: $f"; done
  [ "$FAIL" -eq 0 ]
  exit
fi
[ "$API" -ge 33 ] && adb shell pm grant $PKG android.permission.POST_NOTIFICATIONS 2>/dev/null
adb logcat -c

# --- Edge to edge (targetSdk 35+ forces it): content must start below the status bar ----------
# The app draws behind the system bars on every version and pads its scroll content by the
# insets; without that padding the first child of mainScroll starts at y=0, under the status bar.
launch
DENS=$(adb shell wm density 2>/dev/null | tr -d '\r' | grep -o '[0-9]*$' | tail -1)
# `uiautomator dump` sometimes returns nothing on a freshly launched app (API 34, "could not get
# idle state"): that is a tooling miss, not a layout result, so re-dump until the tree parses.
TOP=
for _ in 1 2 3 4 5 6; do
  dump
  TOP=$(python3 - "$LOG/ui.xml" "$PKG" <<'PY' 2>/dev/null
import re, sys, xml.etree.ElementTree as ET
try:
    root = ET.parse(sys.argv[1]).getroot()
except ET.ParseError:
    sys.exit(0)
for n in root.iter("node"):
    if n.get("package") == sys.argv[2] and (n.get("resource-id") or "").endswith(":id/mainScroll"):
        kids = list(n.findall("node"))
        if kids:
            print(int(re.findall(r"\d+", kids[0].get("bounds"))[1]))
        break
PY
)
  [ -n "$TOP" ] && break
  sleep 3
  launch
done
MIN=$(( ${DENS:-160} * 20 / 160 ))
if [ -n "$TOP" ] && [ "$TOP" -ge "$MIN" ]; then
  pass "edge to edge: content starts below the status bar (top ${TOP}px >= ${MIN}px = 20dp)"
else
  fail "edge to edge: content starts at '${TOP}'px, under the status bar (want >= ${MIN}px)"
fi

# --- USB, started from the UI ----------------------------------------------------
start_mode radioUsb
if wait_log "USB server listening" 20; then
  pass "USB mode started from the UI (foreground service listening on loopback)"
else
  adb logcat -d | tail -40
  fail "USB server did not start"
fi
adb forward tcp:8888 tcp:8888 >/dev/null
bridge_port 8888
sleep 1
client usb usb --interface etph0 --reconnect --max-retries 0
if wait_iface 30; then
  pass "desktop tunnel up over the real app (USB via adb forward)"
  traffic "USB"
  D "cd /tmp && rm -rf par && mkdir par && cd par && for i in \$(seq -w 0 29); do curl -sS -m 120 -o p\$i http://$HOST_FROM_PHONE:8080/p\$i & done; wait; cp $SRV/par.sha256 . && sha256sum -c par.sha256 >/tmp/par.check 2>&1"
  [ "$(grep -c ': OK$' /tmp/par.check)" = 30 ] && pass "USB: 30 parallel downloads, all intact" || fail "USB parallel ($(grep -c ': OK$' /tmp/par.check)/30)"
  # The real-phone QA step that lost 2 of 20 (v0.9.2): parallel downloads each
  # by their own name, so 40 DNS queries (A + AAAA) cross the real app's
  # sockets at once. The stub DNS server (e2e-target-services.py :53) is on the
  # host, which the phone reaches as 10.0.2.2.
  echo "nameserver $HOST_FROM_PHONE" >"/etc/netns/$NS/resolv.conf"
  for ROUND in 1 2 3; do
    D "cd /tmp && rm -rf dpar && mkdir dpar && cd dpar && for i in \$(seq -w 0 19); do (curl -sS -m 120 -o p\$i http://r${ROUND}n\$i.etph.test:8080/p\$i 2>e\$i; echo \$? >rc\$i) & done; wait; for i in \$(seq -w 0 19); do cmp -s p\$i $SRV/p\$i && echo OK \$i || echo \"BAD \$i rc=\$(cat rc\$i) \$(cat e\$i)\"; done" >/tmp/dpar.check 2>&1
    DPOK=$(grep -c '^OK' /tmp/dpar.check)
    [ "$DPOK" = 20 ] && pass "USB: 20 parallel downloads by name (round $ROUND), every name resolved through the app, all intact" \
      || { grep -v '^OK' /tmp/dpar.check | head; fail "USB parallel downloads by name round $ROUND ($DPOK/20)"; }
  done
  echo "nameserver 8.8.8.8" >"/etc/netns/$NS/resolv.conf"
  head -c 16777216 /dev/urandom >/tmp/up.bin
  UP=$(D "socat -t 60 -T 60 - TCP:$HOST_FROM_PHONE:7002,shut-down </tmp/up.bin")
  [ "$UP" = "$(sha256sum </tmp/up.bin | cut -d' ' -f1)" ] && pass "USB: 16 MiB upload through the phone, sha256 intact at the far end" || fail "USB upload ($UP)"
  U=$(D "echo udp-through-the-app | socat -t 3 - UDP:$HOST_FROM_PHONE:7001")
  [ "$U" = udp-through-the-app ] && pass "USB: UDP relayed by the app" || fail "USB: UDP ($U)"
  phone_own_http "USB"
  ST=$(text_of statusText)
  echo "$ST" | grep -q "Desktop connected (USB" && pass "UI status: '$ST'" || fail "UI status ('$ST')"
  SX=$(text_of statsText)
  echo "$SX" | grep -Eq "[0-9.]+ ?(MB|GB)" && pass "UI live stats show the relayed traffic: $(echo "$SX" | tr '\n' ' ' | cut -c1-120)" || fail "UI stats ('$SX')"

  # --- the app is killed mid-transfer, then relaunched ---------------------------
  ip netns exec "$NS" curl -sS -m 300 -o /dev/null "http://$HOST_FROM_PHONE:8080/big.bin" 2>/dev/null &
  sleep 1
  T0=$(now_ms)
  adb shell am force-stop $PKG
  wait_iface_gone 15 && pass "app killed: desktop removed the tunnel in $(( ($(now_ms) - T0) / 1000 ))s" || fail "app killed: tunnel still up"
  no_leftovers "app killed"
  no_service_within 10 && pass "app killed: no service left running on the phone" || fail "app killed: service still running"
  sleep 3
  kill -0 "$CLIENT" 2>/dev/null && pass "app killed: desktop keeps retrying" || fail "app killed: desktop client exited"
  adb logcat -c
  start_mode radioUsb
  wait_log "USB server listening" 20
  adb forward tcp:8888 tcp:8888 >/dev/null
  T0=$(now_ms)
  if wait_iface 60; then
    pass "app relaunched + Start: desktop reconnected by itself in $(( ($(now_ms) - T0) / 1000 ))s"
    CODE=$(D "curl -sS -m 30 -o /dev/null -w '%{http_code}' https://example.com/")
    [ "$CODE" = 200 ] && pass "after relaunch: public HTTPS 200" || fail "after relaunch: HTTPS ($CODE)"
  else
    tail -20 "$LOG/usb.log"
    fail "no reconnect after the app was relaunched"
  fi

  # --- Stop button ------------------------------------------------------------------
  launch
  T0=$(now_ms)
  tap stopButton
  # (Log.i: the release APK this runs has debug logging off.)
  wait_log "Stopping tethering" 15 && pass "Stop button: the service stopped tethering" || fail "Stop button: tethering not stopped"
  wait_iface_gone 15 && pass "Stop button: desktop tunnel ended in $(( ($(now_ms) - T0) / 1000 ))s" || fail "Stop: desktop tunnel still up"
  no_leftovers "Stop button"
  no_service_within 10 && pass "Stop button: no service left" || fail "Stop: service still running"
else
  tail -30 "$LOG/usb.log"
  adb logcat -d -s ETPhoneHome:* | tail -30
  fail "no tunnel over the real app (USB)"
fi
client_stop

# --- Custom listening port (one saved setting for every start path) --------------------------
# set_port types into the app's port field and presses the keyboard's Done key.
# reveal_port: bring the port field on screen by moving keyboard focus (TAB scrolls the focused view into view). Swipes did not
# reach it on API 26 (run 74328: the dump ended at the Stop button, the field below it was never listed).
reveal_port() {
  local _
  for _ in $(seq 1 25); do
    dump
    ui portInput >/dev/null 2>&1 && return 0
    adb shell input keyevent KEYCODE_TAB
    sleep 0.5
  done
  return 1
}
port_text() { reveal_port; text_of "$1"; }
# port_state: "x y|focused|text" of the port field in the last dump (fails when it is not in the tree).
port_state() {
  python3 - "$LOG/ui.xml" "$PKG" <<'PY'
import re, sys, xml.etree.ElementTree as ET
try:
    root = ET.parse(sys.argv[1]).getroot()
except ET.ParseError:
    sys.exit(1)
for n in root.iter("node"):
    if n.get("package") == sys.argv[2] and (n.get("resource-id") or "").endswith(":id/portInput"):
        a, b, c, d = map(int, re.findall(r"\d+", n.get("bounds")))
        print(f"{(a+c)//2} {(b+d)//2}|{n.get('focused')}|{n.get('text')}")
        sys.exit(0)
sys.exit(1)
PY
}
# The layout is still moving for a moment after the keyboard comes or goes (adjustResize): on API 26 a tap at the
# field's position from a dump taken mid-move missed it (run 75719: ~100 px off), the typing went nowhere, the field
# kept 8888 and the test's own Start then started the service. So: wait until two dumps agree on where the field is,
# tap, require that it has focus, type, and require that it SHOWS what was typed before Enter.
set_port() { # text ("" = clear the field)
  local attempt prev cur st
  launch
  for attempt in 1 2 3 4 5; do
    reveal_port || true
    prev=""
    for _ in $(seq 1 10); do
      dump; cur=$(port_state 2>/dev/null | cut -d'|' -f1)
      [ -n "$cur" ] && [ "$cur" = "$prev" ] && break
      prev=$cur; sleep 1
    done
    cp "$LOG/ui.xml" "$LOG/port-ui-$(date +%s).xml" 2>/dev/null  # what the screen looked like before the tap (diagnosis if the field is not found)
    st=$(port_state 2>/dev/null) || { echo "set_port attempt $attempt: port field not in the tree"; continue; }
    adb shell input tap ${st%%|*}
    sleep 1
    dump; st=$(port_state 2>/dev/null) || continue
    if [ "$(cut -d'|' -f2 <<<"$st")" != true ]; then echo "set_port attempt $attempt: tap did not focus the port field (layout moved?), retrying"; continue; fi
    adb shell input keyevent KEYCODE_MOVE_END
    for _ in $(seq 1 8); do adb shell input keyevent KEYCODE_DEL; done
    [ -n "$1" ] && adb shell input text "$1"
    sleep 0.5
    dump; st=$(port_state 2>/dev/null) || continue
    cur=${st#*|*|}
    # an empty field shows its hint as text in the dump: anything that is not the typed digits is "empty" only when "" was asked
    if [ "$cur" = "$1" ] || { [ -z "$1" ] && ! grep -Eq '^[0-9]+$' <<<"$cur"; }; then
      adb shell input keyevent KEYCODE_ENTER
      sleep 1
      return 0
    fi
    echo "set_port attempt $attempt: field shows '$cur', wanted '$1', retrying"
  done
  adb exec-out screencap -p >"$LOG/port-missing-$(date +%s).png" 2>/dev/null
  adb shell dumpsys input_method 2>/dev/null | grep -E "mInputShown|mImeWindowVis" | head -3
  echo "port field could not be set to '$1'; ids on screen:"; grep -o 'resource-id="[^"]*etph:id/[^"]*"[^>]*bounds="[^"]*"' "$LOG/ui.xml" | sed 's/resource-id=.*id\///; s/"[^>]*bounds=/ /' | head -30
  return 1
}
# listening(port): the phone itself says a TCP socket is in LISTEN state on that port (/proc/net/tcp{,6}).
listening() {
  local hex
  hex=$(printf '%04X' "$1")
  adb shell cat /proc/net/tcp /proc/net/tcp6 2>/dev/null | tr -d '\r' | grep -Eq "^ *[0-9]+: [0-9A-F]+:$hex [0-9A-F]+:[0-9A-F]+ 0A "
}
wait_listening() { for _ in $(seq 1 40); do listening "$1" && return 0; sleep 0.5; done; return 1; }
PORT_FIELD_ERR="Use a port number from 1024 to 65535."
set_port 8888
[ "$(port_text portInput)" = 8888 ] && pass "port: the field shows the default 8888 on a fresh install" || fail "port: default is not 8888 ('$(port_text portInput)')"
for BAD in 80 1023 70000 100000 ""; do
  adb logcat -c
  set_port "$BAD"
  ERR=$(port_text textinput_error)
  for _ in 1 2 3; do [ "$ERR" = "$PORT_FIELD_ERR" ] && break; sleep 2; ERR=$(port_text textinput_error); done
  [ "$ERR" = "$PORT_FIELD_ERR" ] && pass "port: '$BAD' is refused with: $ERR" || fail "port: '$BAD' was not refused ('$ERR')"
  tap startButton
  sleep 3
  no_service_within 5 && ! adb logcat -d | grep -q "USB server listening" \
    && pass "port: Start with '$BAD' in the field starts nothing" || fail "port: Start with '$BAD' started the service"
done
set_port 9876
ERR=$(port_text textinput_error 2>/dev/null)
[ -z "$ERR" ] && pass "port: 9876 is accepted without an error" || fail "port: 9876 refused ('$ERR')"
# process recreation: the saved value must come back from disk
adb shell am force-stop $PKG
launch
[ "$(port_text portInput)" = 9876 ] && pass "port: 9876 is still saved after the app process was killed and recreated" || fail "port: saved port lost ('$(port_text portInput)')"
adb logcat -c
start_mode radioUsb
if wait_log "USB server listening on loopback port 9876" 20; then
  pass "port: the Start button listens on the saved port 9876"
  wait_listening 9876 && pass "port: the phone has a LISTEN socket on 9876" || fail "port: no LISTEN socket on 9876"
  listening 8888 && fail "port: the old port 8888 is still listening" || pass "port: the old port 8888 is not listening on the phone"
  adb forward --remove tcp:8888 >/dev/null 2>&1
  adb forward tcp:9876 tcp:9876 >/dev/null
  bridge_port 9876
  sleep 1
  client portold usb --port 8888 --interface etph0 --reconnect=false
  for _ in $(seq 1 40); do kill -0 "$CLIENT" 2>/dev/null || break; sleep 0.5; done
  if kill -0 "$CLIENT" 2>/dev/null; then client_stop; fi
  iface_up && fail "port: a desktop client on the old port 8888 got a tunnel" || pass "port: a desktop client on the old port 8888 gets no tunnel"
  client portnew usb --port 9876 --interface etph0 --reconnect --max-retries 0
  if wait_iface 30; then
    pass "port: desktop client with --port 9876 reaches the custom listener (tunnel up)"
    CODE=$(D "curl -sS -m 30 -o /dev/null -w '%{http_code}' https://example.com/")
    [ "$CODE" = 200 ] && pass "port: public HTTPS 200 through the phone on port 9876" || fail "port: HTTPS on 9876 ($CODE)"
    # a new saved port while running: the note says a restart is needed, the running port does not change
    set_port 9999
    NOTE=$(port_text portNote)
    grep -q "9999" <<<"$NOTE" && grep -q "still listens on 9876" <<<"$NOTE" \
      && pass "port: while running, the app says a restart is needed: '$NOTE'" || fail "port: no restart note ('$NOTE')"
    wait_listening 9876 && ! listening 9999 && pass "port: the running listener stayed on 9876 until a restart" || fail "port: the listener moved without a restart"
    set_port 9876
  else
    tail -20 "$LOG/portnew.log"
    fail "port: no tunnel on the custom port 9876"
  fi
  client_stop
else
  adb logcat -d -s ETPhoneHome:* | tail -30
  fail "port: the service did not listen on 9876"
fi
launch
tap stopButton
wait_log "Stopping tethering" 15
no_service_within 10
wait_iface_gone 15
# The saved port persists: every later phase uses 8888, so put the default back now.
set_port 8888
[ "$(port_text portInput)" = 8888 ] && pass "port: back on the default 8888 after the custom-port phase" || fail "port: reset to 8888 failed"

# --- Root mode switch on a phone without root for the app -------------------------------
# These images are not rooted for the app uid (`su` refuses it, or is absent), so switching Root
# mode on must fall back to the userspace relay, say so in the Connected details (the "Path:"
# line: a silent fallback would look like kernel NAT), and still give the desktop real internet.
# Kernel NAT itself needs a rooted device; if an image does grant su, the line says kernel NAT.
launch
set_switch rootModeSwitch on || fail "root mode: switch not found"
adb logcat -c
start_mode radioUsb
wait_log "USB server listening" 20
adb forward tcp:8888 tcp:8888 >/dev/null
client rootmode usb --interface etph0 --reconnect --max-retries 0
if wait_iface 30; then
  sleep 2
  ST=$(text_of statsText)
  grep -Eq "Path: (kernel NAT \(root mode\)|userspace relay \(root mode unavailable)" <<<"$ST" \
    && pass "root mode on: the details name the path in use ($(grep -m1 '^Path:' <<<"$ST"))" \
    || fail "root mode on: no Path line in the details ('$ST')"
  CODE=$(D "curl -sS -m 30 -o /dev/null -w '%{http_code}' https://example.com/")
  [ "$CODE" = 200 ] && pass "root mode on: public HTTPS 200 through the phone (fallback or kernel NAT)" || fail "root mode on: HTTPS ($CODE)"
else
  tail -20 "$LOG/rootmode.log"
  fail "root mode on: no tunnel"
fi
launch
tap stopButton
wait_iface_gone 15 || fail "root mode: tunnel still up after Stop"
client_stop
launch
set_switch rootModeSwitch off || fail "root mode: switch not found to turn it off"
no_service_within 10 || fail "root mode: service still running after Stop"

# --- Kernel NAT for real: give the app uid a working `su` ---------------------------------
# google_apis images grant root to the adb shell only. Bridge it: `tun-pipe su-serve` runs as
# root (adb root, SELinux permissive) and /system/xbin/su becomes a shim that forwards
# `su -c <cmd>` (stdio + exit code) to it. The app then really creates the tun, turns on
# ip_forward, adds MASQUERADE and runs the root helper. Recent images need
# a reboot to activate overlayfs before the second remount can write.
prepare_system() {
  adb root >/dev/null 2>&1
  adb wait-for-device || return 1
  [ "$(adb shell id -u | tr -d '\r')" = 0 ] || return 1
  adb remount >"$LOG/remount.log" 2>&1
  if grep -qi 'reboot' "$LOG/remount.log"; then
    adb reboot || return 1
    adb wait-for-device || return 1
    until [ "$(adb shell getprop sys.boot_completed | tr -d '\r')" = 1 ]; do sleep 2; done
    adb root >/dev/null 2>&1
    adb wait-for-device || return 1
    adb remount >>"$LOG/remount.log" 2>&1 || return 1
    adb shell wm dismiss-keyguard
    phone_has_network 60 || return 1
  fi
  adb shell 'mkdir -p /system/xbin && touch /system/xbin/.rw'
}
# The app finds `su` through PATH (/system/xbin) as its own uid. API 26 images have /system/xbin 0755; API 34
# and 36 userdebug images ship it 0750 root:shell, so an app uid could not even look inside and "su" was
# "missing" for the app although the bridge answered uid=0 for the adb shell (run 63220). A real rooted
# phone (Magisk, KernelSU) puts su where every app uid can reach it; make the emulator do the same.
open_su_path() {
  adb shell 'chmod 755 /system/xbin /system/xbin/su; ls -ld /system/xbin' 2>&1 | tr -d '\r' | grep -q '^drwxr-xr-x' \
    || fail "kernel NAT phase: /system/xbin is not world-searchable, an app uid cannot reach su ($(adb shell ls -ld /system/xbin | tr -d '\r'))"
}
ABI=$(adb shell getprop ro.product.cpu.abi | tr -d '\r')
SUOK=0
if unzip -p "$APK" "lib/$ABI/libtun_pipe.so" >"$LOG/tp" 2>/dev/null && [ -s "$LOG/tp" ]; then
  if prepare_system; then
    adb shell rm -f /system/xbin/.rw
    adb push "$LOG/tp" /data/local/tmp/tp >/dev/null && adb shell chmod 755 /data/local/tmp/tp
    adb shell 'cp /system/xbin/su /data/local/tmp/su.orig 2>/dev/null; true'
    printf '#!/system/bin/sh\nexec /data/local/tmp/tp su-client /data/local/tmp/su.sock "$@"\n' >"$LOG/su"
    adb push "$LOG/su" /system/xbin/su >/dev/null && adb shell chmod 755 /system/xbin/su
    open_su_path
    adb shell setenforce 0
    adb shell 'nohup /data/local/tmp/tp su-serve /data/local/tmp/su.sock >/data/local/tmp/su-serve.log 2>&1 &'
    sleep 2
    # The shim and the bridge must round-trip a command and answer uid=0 (the app's own use is asserted below).
    SUID=$(adb shell "/system/xbin/su -c id" 2>&1 | tr -d '\r')
    if grep -q "uid=0" <<<"$SUID"; then SUOK=1; pass "kernel NAT: the su bridge answers uid=0 ($SUID)"; else
      fail "su bridge self-check: $SUID"; adb shell cat /data/local/tmp/su-serve.log; fi
  else
    fail "kernel NAT phase: no writable /system on this image ($(tr '\n' ' ' <"$LOG/remount.log"))"
  fi
else
  fail "kernel NAT phase: no lib/$ABI/libtun_pipe.so in the APK"
fi
if [ "$SUOK" = 1 ]; then
  launch
  set_switch rootModeSwitch on || fail "kernel NAT: switch not found"
  adb logcat -c
  start_mode radioUsb
  wait_log "USB server listening" 20
  adb forward tcp:8888 tcp:8888 >/dev/null
  client kernelnat usb --interface etph0 --reconnect --max-retries 0
  if wait_iface 30; then
    # The details refresh on the app's stats tick: a slow emulator (API 26, run 32593) had no Path line yet
    # 3 s after the tunnel came up although the kernel NAT worked. Poll for it instead of one early read.
    ST=""
    for _ in $(seq 1 15); do
      sleep 2
      ST=$(text_of statsText)
      grep -q '^Path:' <<<"$ST" && break
    done
    grep -q "Path: kernel NAT (root mode)" <<<"$ST" \
      && pass "kernel NAT: the details say kernel NAT (root mode)" \
      || { adb logcat -d -s ETPhoneHome:* | tail -30; fail "kernel NAT: not on the kernel path ('$(grep -m1 '^Path:' <<<"$ST")')"; }
    CODE=$(D "curl -sS -m 30 -o /dev/null -w '%{http_code}' https://example.com/")
    if [ "$CODE" = 200 ]; then
      pass "kernel NAT: public HTTPS 200 through the phone's kernel NAT"
    else
      # Split DNS from forwarding: a TCP connection to an address needs no resolver. If this works
      # while the name lookup failed, the kernel path forwards fine and only UDP/53 to the
      # handshake's DNS server (8.8.8.8) does not get out of this emulator.
      RAW=$(D "curl -sS -k -m 20 -o /dev/null -w '%{http_code}' https://1.1.1.1/" 2>&1 | tail -1)
      echo "kernel NAT diag: raw HTTPS to 1.1.1.1 -> $RAW"
      echo "kernel NAT diag: desktop resolver: $(D 'cat /etc/resolv.conf; resolvectl dns etph0 2>&1' | tr '\n' ' ')"
      echo "kernel NAT diag: DNS query via 8.8.8.8: $(D 'getent hosts example.com 2>&1; dig +time=3 +tries=1 @8.8.8.8 example.com 2>&1 | tail -3' | tr '\n' ' ')"
      adb shell "iptables -t nat -L -v -n; iptables -L ETPH_FWD -v -n; ip rule; ip route get 8.8.8.8 from 10.0.0.1 iif etph0; cat /proc/sys/net/ipv4/ip_forward" 2>&1 | head -50
      fail "kernel NAT: HTTPS ($CODE; raw IP $RAW)"
    fi
  else
    tail -20 "$LOG/kernelnat.log"
    adb logcat -d -s ETPhoneHome:* | tail -30
    fail "kernel NAT: no tunnel"
  fi
  launch
  tap stopButton
  wait_iface_gone 15 || fail "kernel NAT: tunnel still up after Stop"
  client_stop
  launch
  set_switch rootModeSwitch off || fail "kernel NAT: switch not found to turn it off"
  no_service_within 10 || fail "kernel NAT: service still running after Stop"
  # Teardown must leave no rule behind: ip_forward restored and no MASQUERADE left from the session.
  LEFT=$(adb shell "iptables -t nat -S POSTROUTING 2>/dev/null | grep -c MASQUERADE" | tr -d '\r')
  [ "${LEFT:-0}" = 0 ] && pass "kernel NAT: teardown left no MASQUERADE rule" || fail "kernel NAT: $LEFT MASQUERADE rule(s) left after Stop"
fi
if [ "$ABI" != "" ] && [ -n "$(adb shell 'ls /data/local/tmp/tp 2>/dev/null' | tr -d '\r')" ]; then
  adb shell 'pkill -f "[t]p su-serve"; rm -f /data/local/tmp/su.sock /data/local/tmp/tp'
  adb shell 'if [ -f /data/local/tmp/su.orig ]; then cp /data/local/tmp/su.orig /system/xbin/su; else rm -f /system/xbin/su; fi'
  adb unroot >/dev/null 2>&1; sleep 3; adb wait-for-device
fi


# --- Free vs Pro (the phone enforces the split) ------------------------------------
# These images have no Play Store, so Google Play billing is unavailable and the app is Free;
# the APK is built with -PbillingTestHooks=true so TestHookReceiver can make it Pro later.
launch
PS=$(text_of proStatusText)
[ "$PS" = "Free: USB to one computer" ] && pass "free: the app says 'Free: USB to one computer' (no Play Store, no purchase)" || fail "free: Pro status line ('$PS')"
# Free: the computer leaves -> sharing stops (manual start/stop; Pro keeps waiting).
adb logcat -c
start_mode radioUsb
wait_log "USB server listening" 20
adb forward tcp:8888 tcp:8888 >/dev/null
client freeleave usb --interface etph0
if wait_iface 30; then
  client_stop
  wait_log "free version: sharing stopped" 15 && no_service_within 10 \
    && pass "free: when the computer disconnects, sharing stops (manual start/stop; auto-reconnect is Pro)" \
    || fail "free: service still running after the computer left"
  ST=$(text_of statusText)
  grep -q "Tap Start to share again" <<<"$ST" && pass "free: the phone says 'Tap Start to share again' ($ST)" || fail "free: stopped status ('$ST')"
else
  tail -20 "$LOG/freeleave.log"; fail "free: USB session for the leave check"
  client_stop
fi
# Free: a router (--router) and a second computer are refused with Pro required on the phone.
adb logcat -c
start_mode radioUsb
wait_log "USB server listening" 20
adb forward tcp:8888 tcp:8888 >/dev/null
if ip netns exec "$NS" env PATH="/tmp/etph-shim:$PATH" ETPH_CLIENT_ID=e2e-router timeout 40 "$BIN" --router usb --interface etph0 >"$LOG/free-router.log" 2>&1; then
  fail "free: a router got a session"
else
  grep -q "Pro required on the phone: routers are part of ETPH Pro" "$LOG/free-router.log" && ! iface_up \
    && pass "free: router refused, the router client says 'Pro required on the phone: routers are part of ETPH Pro'" \
    || { tail -5 "$LOG/free-router.log"; fail "free: router refusal"; }
fi
if ip netns exec "$NS" env PATH="/tmp/etph-shim:$PATH" ETPH_CLIENT_ID=e2e-second-computer ETPH_CLIENT_NAME=second timeout 40 "$BIN" usb --interface etph0 >"$LOG/free-second.log" 2>&1; then
  fail "free: a second computer got a session"
else
  grep -q "Pro required on the phone: the free version works with one computer" "$LOG/free-second.log" \
    && pass "free: a second computer is refused ('the free version works with one computer')" \
    || { tail -5 "$LOG/free-second.log"; fail "free: second computer refusal"; }
fi
SX=$(text_of statsText)
grep -q "Refused \"second\"" <<<"$SX" && pass "free: the phone shows who it refused and why" || fail "free: refusal not shown on the phone ('$SX')"
launch
tap stopButton
wait_log "Stopping tethering" 15
no_service_within 10
# Free: Wi-Fi shows the Pro note; Start opens the Upgrade screen (with no Play Store it says so).
launch
tap radioWifi
sleep 1
PR=$(text_of proRequiredText)
grep -q "Wi-Fi sharing is part of ETPH Pro" <<<"$PR" && pass "free: Wi-Fi shows 'Wi-Fi sharing is part of ETPH Pro' instead of a token" || fail "free: Wi-Fi Pro note ('$PR')"
tap startButton
sleep 3
dump
if ui upgradeTitle >/dev/null && grep -q "Routers: Use the phone as the internet uplink" "$LOG/ui.xml"; then
  pass "free: Start in Wi-Fi mode opens the Upgrade to Pro screen listing the Pro features"
else
  fail "free: Upgrade screen not shown (see ui.xml)"
fi
UST=$(text_of upgradeStatus)
# adb installs have no installer, so this copy is DIRECT: Play Billing is never called and the
# Upgrade screen says why (docs/pro.md "Where Pro is bought").
grep -q "Buy ETPH Pro on errant.solutions" <<<"$UST" && pass "free: an adb-installed copy offers the direct purchase ($UST)" || fail "free: Upgrade status ('$UST')"
# Direct purchase (docs/PRO-DIRECT.md): Buy (browser), Enter license key, Lost key; never Play's Restore.
BT=$(text_of buyButton)
grep -q "Buy ETPH Pro (US\$15" <<<"$BT" && pass "free: DIRECT Buy button '$BT'" || fail "free: DIRECT Buy button ('$BT')"
ui licenseButton >/dev/null && pass "free: DIRECT shows Enter license key" || fail "free: no Enter license key button"
ui restoreButton >/dev/null && fail "free: DIRECT shows Play's Restore purchase" || pass "free: DIRECT hides Play's Restore purchase"
# A bad key is refused on the phone, offline, with a reason; nothing is unlocked.
tap licenseButton
sleep 1
tap licenseInput
adb shell input text "ETPH1.not-a-real-key.AAAA"
dump
tap button1
sleep 2
dump
grep -q "Not activated" "$LOG/ui.xml" && pass "free: a forged license key is refused ('Not activated: ...')" || fail "free: forged key not refused (see ui.xml)"
adb shell input keyevent KEYCODE_BACK
# The key page's link (etph://activate?key=...) opens the confirm dialog, prefilled, never a silent activation.
adb shell am start -a android.intent.action.VIEW -d "etph://activate?key=ETPH1.e2e.link" "$PKG" >/dev/null
sleep 2
dump
grep -q "Activate this license key?" "$LOG/ui.xml" && pass "free: etph://activate link opens the confirm dialog" || fail "free: activation link dialog (see ui.xml)"
adb shell input keyevent KEYCODE_BACK
adb shell input keyevent KEYCODE_BACK
adb shell am force-stop $PKG
adb logcat -c
launch
wait_log "ETPH Pro channel: DIRECT (installer none)" 10 && pass "free: Pro channel is DIRECT for an adb install" || fail "free: Pro channel log"
sleep 2
! adb logcat -d | grep -q "BillingClient" && pass "free: a DIRECT copy never starts Google Play Billing" || fail "free: a DIRECT copy talked to Google Play Billing"
no_service_within 3 && pass "free: Wi-Fi sharing was not started" || fail "free: Wi-Fi sharing started"
adb shell input keyevent KEYCODE_BACK
launch
tap radioUsb
# Free: the computer's auto-start request is refused on the phone.
adb logcat -c
adb shell am start -n "$PKG/com.etphonehome.AutoStartActivity" >/dev/null
wait_log "Auto-start refused: Auto-start is part of ETPH Pro" 15 && no_service_within 3 \
  && pass "free: auto-start request from the computer refused ('Auto-start is part of ETPH Pro')" \
  || fail "free: auto-start not refused"

# --- Pro (test hook) ----------------------------------------------------------------
adb logcat -c
pro_hook true
wait_log "ETPH Pro: TEST_PRO" 15 && pass "pro: test hook switched the app to Pro" || fail "pro: test hook"
launch
PS=$(text_of proStatusText)
grep -q "ETPH Pro" <<<"$PS" && pass "pro: the app says '$PS'" || fail "pro: status line ('$PS')"
adb shell am force-stop $PKG
adb logcat -c
adb shell am start -n "$PKG/com.etphonehome.AutoStartActivity" >/dev/null
if wait_log "USB server listening" 20; then
  pass "pro: auto-start: 'am start AutoStartActivity' (what the computer runs) started USB sharing with the app closed"
else
  fail "pro: auto-start did not start USB sharing"
fi
adb forward tcp:8888 tcp:8888 >/dev/null
client proleave usb --interface etph0
if wait_iface 30; then
  client_stop
  wait_log "Session ended, waiting for the next desktop connection" 15 && [ "$(service_count)" != 0 ] \
    && pass "pro: after the computer disconnects the phone keeps waiting for it (auto-reconnect)" \
    || fail "pro: sharing stopped after the session"
else
  tail -20 "$LOG/proleave.log"; fail "pro: USB session after auto-start"
fi
export ETPH_CLIENT_ID=e2e-second-computer ETPH_CLIENT_NAME=second
client prosecond usb --interface etph0
if wait_iface 30; then
  CODE=$(D "curl -sS -m 30 -o /dev/null -w '%{http_code}' https://example.com/")
  pass "pro: a second computer is admitted (HTTPS $CODE through the phone)"
else
  tail -5 "$LOG/prosecond.log"; fail "pro: second computer refused"
fi
client_stop
unset ETPH_CLIENT_ID ETPH_CLIENT_NAME
launch
PH=$(text_of pairedHint)
grep -q "All of these can use this phone" <<<"$PH" && pass "pro: paired computers list ('$PH')" || fail "pro: paired list hint ('$PH')"
UT=$(text_of usageText)
grep -q "this month" <<<"$UT" && grep -q "Web (HTTPS/HTTP)" <<<"$UT" \
  && pass "pro: data usage per computer and by kind of traffic: $(tr '\n' ' ' <<<"$UT" | cut -c1-140)" \
  || fail "pro: data usage ('$UT')"
launch
tap stopButton
wait_log "Stopping tethering" 15
no_service_within 10

# --- Custom port: the auto-start and accessory start paths use the saved port too -----------
# (still Pro here). AccessoryActivity is started by name: the same code path as the system's
# USB_ACCESSORY_ATTACHED broadcast, with no accessory attached.
for PATHNAME in AutoStartActivity AccessoryActivity; do
  set_port 9876
  adb shell am force-stop $PKG
  adb logcat -c
  adb shell am start -n "$PKG/com.etphonehome.$PATHNAME" >/dev/null
  if wait_log "USB server listening on loopback port 9876" 20; then
    pass "port: $PATHNAME starts USB sharing on the saved port 9876"
    wait_listening 9876 && ! listening 8888 && pass "port: $PATHNAME: LISTEN on 9876, nothing on 8888" || fail "port: $PATHNAME: wrong listening ports"
  else
    adb logcat -d -s ETPhoneHome:* | tail -20
    fail "port: $PATHNAME did not start on 9876"
  fi
  launch
  tap stopButton
  wait_log "Stopping tethering" 15
  no_service_within 10
done
# back to the default for the phases below (they use 8888)
set_port 8888
[ "$(port_text portInput)" = 8888 ] && pass "port: back on the default 8888" || fail "port: reset to 8888 failed"
adb logcat -c
adb shell am start -n "$PKG/com.etphonehome.AutoStartActivity" >/dev/null
wait_log "USB server listening on loopback port 8888" 20 && wait_listening 8888 && ! listening 9876 \
  && pass "port: AutoStartActivity on the default listens on 8888 only" || fail "port: default start path not on 8888"
launch
tap stopButton
wait_log "Stopping tethering" 15
no_service_within 10

# --- Router USB path: the built-in ADB host (no adb tool, no adb server) -----------
# What an OpenWrt router runs (`etphonehome usb --native`): the client itself
# speaks the ADB protocol to the phone's adbd -- CNXN, RSA AUTH with the
# device's adb key, OPEN tcp:8888, WRTE/OKAY flow control. Here adbd is reached
# over the emulator's TCP port (5555) instead of usbfs; the protocol is the same.
# The app is started in Wi-Fi mode (when the image has Wi-Fi): USB connections must be accepted in
# every mode (a router owner who tapped Start in Wi-Fi mode got "the phone refused tcp:8888").
adb logcat -c
if [ "$HAS_WIFI" = 1 ]; then
  start_mode radioWifi
  wait_log "WiFi server listening" 20
  RT_MODE=WiFi
else
  start_mode radioUsb
  wait_log "USB server listening" 20
  RT_MODE=USB
fi
bridge_port 5555
sleep 1
client usbnative --router usb --adb-tcp 127.0.0.1:5555 --interface etph0 --reconnect --max-retries 0
if wait_iface 60; then
  pass "router USB path: tunnel up through the built-in ADB host (real adbd, no adb tool)"
  grep -q "adb stream to tcp:8888 open" "$LOG/usbnative.log" && pass "router USB path: ADB stream opened by the client itself" || fail "router USB path: no ADB stream log"
  CODE=$(D "curl -sS -m 30 -o /dev/null -w '%{http_code}' https://example.com/")
  [ "$CODE" = 200 ] && pass "router USB path: public HTTPS 200 through the phone" || fail "router USB path: HTTPS ($CODE)"
  want=$(sha256sum <"$SRV/big.bin" | cut -d' ' -f1)
  got=$(D "curl -sS -m 300 http://$HOST_FROM_PHONE:8080/big.bin | sha256sum | cut -d' ' -f1")
  [ "$want" = "$got" ] && pass "router USB path: 50 MiB download through the ADB stream, sha256 intact" || fail "router USB path: download ($got)"
  grep -q "Phone: ETPH Pro" "$LOG/usbnative.log" && pass "router USB path (Pro phone): the router (--router) was admitted and logs 'Phone: ETPH Pro'" || fail "router USB path: Pro not reported"
  grep -q "Phone: " "$LOG/usbnative.log" && pass "router USB path: phone named in the session ($(grep -o 'Phone: .*' "$LOG/usbnative.log" | head -1))" || fail "router USB path: phone name"
  [ "$RT_MODE" = WiFi ] && pass "router USB path: accepted while the app is in Wi-Fi mode (USB works in every mode)"
  ST=$(text_of statusText); SX=$(text_of statsText)
  echo "$ST" | grep -q "Router connected (USB" && pass "phone UI names a router: '$ST'" || fail "phone UI status for a router ('$ST')"
  echo "$SX" | grep -q "Router: .*(OpenWrt router\|, OpenWrt)" && echo "$SX" | grep -q "USB cable" \
    && pass "phone UI shows the router's name and kind: $(echo "$SX" | head -1)" || fail "phone UI router line ('$(echo "$SX" | head -2 | tr '\n' ' ')')"
else
  tail -30 "$LOG/usbnative.log"
  fail "router USB path: no tunnel through the built-in ADB host"
fi
client_stop
# Leave the app stopped, as the WiFi part expects (mode can't change while it runs).
launch
tap stopButton
wait_log "Stopping tethering" 15
no_service_within 10 || fail "router USB path: app still tethering after Stop"

# --- WiFi + TLS (Bouncy Castle on ART) --------------------------------------------
if [ "$HAS_WIFI" = 1 ]; then
  adb logcat -c
  launch
  tap radioWifi
  sleep 1
  wifi_token() { text_of wifiIpText | grep -o 'Auth Token: [^ ]*' | head -1 | cut -d' ' -f3; }
  # The Wi-Fi panel can still be settling right after the previous part's Stop (run 1557: the read
  # came back empty while the panel showed the token a moment later), so retry the read, and read
  # it again once the mode has started (the token is persistent, Start doesn't change it).
  TOKEN=""
  for _ in 1 2 3; do TOKEN=$(wifi_token); [ -n "$TOKEN" ] && break; sleep 2; done
  start_mode radioWifi
  for _ in 1 2 3; do [ -n "$TOKEN" ] && break; sleep 2; TOKEN=$(wifi_token); done
  if [ -n "$TOKEN" ] && wait_log "WiFi server listening" 20; then
    # Not a plain `adb forward` to 8888: that arrives on the phone's loopback, which Wi-Fi mode
    # treats as USB (plain, no token) since USB works in every mode. A relay on the phone dials
    # the app at the phone's own Wi-Fi address instead, so the app sees a Wi-Fi peer (TLS + token).
    WIFI_IP=$(text_of wifiIpText | grep -o 'WiFi IP: [0-9.]*' | head -1 | cut -d' ' -f3)
    [ -n "$WIFI_IP" ] || echo "warning: no WiFi IP on the app's WiFi panel"
    adb shell "toybox nc -L -p 18889 toybox nc $WIFI_IP 8888" >/dev/null 2>&1 &
    PIDS+=($!)
    sleep 1
    adb forward tcp:18888 tcp:18889 >/dev/null
    bridge_port 18888
    sleep 1
    client wifi wifi --host 127.0.0.1 --port 18888 --token "$TOKEN" --interface etph0
    if wait_iface 30; then
      wait_log "TLS handshake complete: TLSv1.3" 5 && pass "WiFi: TLS 1.3 session with the app (logcat: $(adb logcat -d -s ETPhoneHome:* | grep -o 'TLS handshake complete: [^ ]* [^ ]*' | tail -1))" \
        || fail "WiFi: no TLS 1.3 on the phone"
      # The desktop prints ENCRYPTED when its own handshake ends, which can trail the phone's logcat line on a slow
      # emulator (run 64861, API 26: read right after the phone's line, still absent). Wait for it.
      for _ in $(seq 1 20); do grep -q "ENCRYPTED" "$LOG/wifi.log" && break; sleep 1; done
      grep -q "ENCRYPTED" "$LOG/wifi.log" && pass "WiFi: desktop reports ENCRYPTED" || fail "WiFi: desktop not encrypted"
      traffic "WiFi+TLS"
      phone_own_http "WiFi+TLS"
      ST=$(text_of statusText)
      echo "$ST" | grep -q "encrypted" && pass "UI status: '$ST'" || fail "UI WiFi status ('$ST')"
    else
      tail -20 "$LOG/wifi.log"
      fail "no WiFi+TLS tunnel to the real app"
    fi
    client_stop
    wait_iface_gone 10
    no_leftovers "WiFi Ctrl-C"
    wait_log "Desktop requested disconnect" 10 && pass "WiFi Ctrl-C: the app was told (Disconnect)" || fail "WiFi Ctrl-C: no Disconnect seen by the app"
    # A wrong token never gets a tunnel.
    if ip netns exec "$NS" env PATH="/tmp/etph-shim:$PATH" timeout 30 "$BIN" wifi --host 127.0.0.1 --port 18888 --token WrongToken0 --interface etph0 >"$LOG/wifi-bad.log" 2>&1; then
      fail "WiFi: wrong token connected"
    else
      grep -q "TLS handshake failed" "$LOG/wifi-bad.log" && ! iface_up && pass "WiFi: wrong token fails closed (TLS pin mismatch), no TUN" || { tail -5 "$LOG/wifi-bad.log"; fail "WiFi wrong token message"; }
    fi
    adb shell "pkill -f 'nc -L -p 1888[9]'" >/dev/null 2>&1 || true
  else
    dump
    echo "diagnostic: visible texts in the app now:"; python3 - "$LOG/ui.xml" <<'PY' | head -40
import sys, xml.etree.ElementTree as ET
for n in ET.parse(sys.argv[1]).getroot().iter('node'):
    t = n.get('text')
    if t: print('  ', n.get('resource-id', '').split('/')[-1], '|', t[:100])
PY
    fail "WiFi mode did not start (token='$TOKEN')"
  fi
else
  echo "info: [API $API] this image has no emulated WiFi: WiFi checks run on the image that has it"
fi

# --- Dark/light: the app follows the DEVICE's mode, live (owner rule 2026-10-30) ---------------
# `cmd uimode night` is the same switch as Settings > Display > Dark theme (API 29+). The activity
# must come up light, dark, light again, each time without touching the app's own settings;
# a pixel of the plain screen background (left edge, mid-height) proves what was really drawn.
if [ "$API" -ge 29 ]; then
  NIGHT0=$(adb shell cmd uimode night 2>/dev/null | tr -d '\r' | grep -o 'yes\|no\|auto' | tail -1)
  adb shell am force-stop $PKG; launch
  night_luma() { # yes|no -> luminance of the screen background
    adb shell cmd uimode night "$1" >/dev/null 2>&1; sleep 4
    adb exec-out screencap -p >"$LOG/night-$1.png"
    python3 "$(dirname "$0")/png-luma.py" "$LOG/night-$1.png" 0.02 0.5
  }
  L_NO=$(night_luma no); L_YES=$(night_luma yes); L_NO2=$(night_luma no)
  python3 -c "import sys; sys.exit(0 if float('$L_NO') > 0.6 else 1)" && pass "theme: light mode draws a light screen (luma $L_NO)" || fail "theme: light mode background not light (luma $L_NO)"
  python3 -c "import sys; sys.exit(0 if float('$L_YES') < 0.1 else 1)" && pass "theme: switching the device to dark mode while the app is open makes it dark (luma $L_YES)" || fail "theme: dark mode background not dark (luma $L_YES)"
  python3 -c "import sys; sys.exit(0 if float('$L_NO2') > 0.6 else 1)" && pass "theme: switching back to light restores the light theme (luma $L_NO2)" || fail "theme: back to light failed (luma $L_NO2)"
  adb shell cmd uimode night "${NIGHT0:-auto}" >/dev/null 2>&1
else
  echo "info: [API $API] cmd uimode night needs API 29+: theme check runs on the newer images"
fi

adb logcat -d >"$LOG/logcat.txt" 2>&1
echo
echo "emulator API $API summary: $PASS passed, $FAIL failed"
echo "RAN passed=$PASS failed=$FAIL" >"$LOG/RESULT"
for f in "${FAILED[@]}"; do echo "  failed: $f"; done
[ "$FAIL" -eq 0 ]
