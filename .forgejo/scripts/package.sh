#!/usr/bin/env bash
# Package a built artifact into dist/ exactly as a tagged release ships it.
#
# Used by release.yml (tags) AND by the per-push CI build jobs, so the
# packaging steps are exercised on every push instead of only when someone
# tags a release. (They had silently broken: release.yml stripped/tarred
# `etphonehome-linux` / `etphonehome-windows.exe`, but the binaries are named
# `etphonehome` / `etphonehome.exe`, and it expected `app-release-unsigned.apk`
# although release builds are signed.)
#
# Usage: package.sh <linux|linux-aarch64|windows|gui|android|freebsd> <version>
set -euo pipefail
# Never pipe a listing into `grep -q`: grep exits at the first match, the
# lister gets SIGPIPE, and with pipefail the step fails with exit 141
# (happened on the Android job for 5de116b). has() reads the whole input.
has() { grep "$@" >/dev/null; }
KIND=$1
VER=$2
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
DIST="$ROOT/dist"
mkdir -p "$DIST"
STAGE=$(mktemp -d)
trap 'rm -rf "$STAGE"' EXIT

# Shell completions (bash, zsh, fish) and the manual page, written by the program itself
# (`etphonehome completions SHELL`, `etphonehome man`; clap_complete / clap_mangen), so they
# always match the commands of this build. gen_docs <etphonehome that runs here> <out dir>
gen_docs() {
  mkdir -p "$2/completions"
  "$1" completions bash > "$2/completions/etphonehome.bash"
  "$1" completions zsh > "$2/completions/_etphonehome"
  "$1" completions fish > "$2/completions/etphonehome.fish"
  "$1" man > "$2/etphonehome.1"
  [ -s "$2/etphonehome.1" ] && [ -s "$2/completions/etphonehome.bash" ]
}

case "$KIND" in
  linux)
    BIN="$ROOT/desktop/target/release/etphonehome"
    strip -o "$STAGE/etphonehome" "$BIN"
    gen_docs "$STAGE/etphonehome" "$STAGE"
    tar -C "$STAGE" -czf "$DIST/etphonehome-linux-$VER.tar.gz" etphonehome etphonehome.1 completions
    # Smoke-test the packaged binary itself.
    mkdir "$STAGE/x" && tar -C "$STAGE/x" -xzf "$DIST/etphonehome-linux-$VER.tar.gz"
    tar -tzf "$DIST/etphonehome-linux-$VER.tar.gz" | has -x etphonehome.1
    tar -tzf "$DIST/etphonehome-linux-$VER.tar.gz" | has -x completions/etphonehome.bash
    "$STAGE/x/etphonehome" --version
    "$STAGE/x/etphonehome" --help >/dev/null
    ;;
  linux-aarch64)
    # Native arm64 desktop client (same glibc 2.31 baseline, static libdbus), built on
    # the arm64 runners; used by the real-phone QA on crystalcave (an aarch64 Jetson).
    [ "$(uname -m)" = aarch64 ] || { echo "linux-aarch64 packages must be built on an aarch64 host" >&2; exit 1; }
    BIN="$ROOT/desktop/target/release/etphonehome"
    strip -o "$STAGE/etphonehome" "$BIN"
    gen_docs "$STAGE/etphonehome" "$STAGE"
    tar -C "$STAGE" -czf "$DIST/etphonehome-linux-aarch64-$VER.tar.gz" etphonehome etphonehome.1 completions
    mkdir "$STAGE/x" && tar -C "$STAGE/x" -xzf "$DIST/etphonehome-linux-aarch64-$VER.tar.gz"
    file "$STAGE/x/etphonehome" | has 'ARM aarch64'
    "$STAGE/x/etphonehome" --version
    "$STAGE/x/etphonehome" --help >/dev/null
    ;;
  windows)
    # MSI (service, tray app, Wintun, PATH) + the portable zip with the
    # same files; wintun.dll is what makes the TUN adapter work at all.
    REL="$ROOT/desktop/target/x86_64-pc-windows-gnu/release"
    bash "$ROOT/desktop/packaging/windows/build-msi.sh" "$REL" "$VER" "$DIST"
    for f in etphonehome.exe etph-tray.exe etphonehome-gui.exe wintun.dll; do
      unzip -l "$DIST/etphonehome-windows-$VER.zip" | has "$f"
    done
    [ -s "$DIST/etph-windows-$VER.msi" ]
    ;;
  gui)
    strip -o "$STAGE/etphonehome-gui" "$ROOT/desktop/target/release/etphonehome-gui"
    tar -C "$STAGE" -czf "$DIST/etphonehome-gui-$VER.tar.gz" etphonehome-gui
    tar -tzf "$DIST/etphonehome-gui-$VER.tar.gz" | has -x etphonehome-gui
    ;;
  android)
    APK=$(ls "$ROOT"/android/app/build/outputs/apk/release/app-release*.apk | head -1)
    cp "$APK" "$DIST/etphonehome-$VER.apk"
    # An APK is a zip with a manifest and dex code.
    unzip -l "$DIST/etphonehome-$VER.apk" | has AndroidManifest.xml
    unzip -l "$DIST/etphonehome-$VER.apk" | has 'classes.*\.dex'
    ;;
  freebsd)
    # FreeBSD pkg (also pfSense CE / OPNsense: `pkg add`) + plain tarball,
    # amd64 and aarch64; built by .forgejo/scripts/freebsd-cross-env.sh.
    # The FreeBSD binaries cannot run here: the completions and the manual page come from the
    # Linux build of the same commit (same command tree, nothing platform-specific in them).
    DOCS="$STAGE/docs"
    if [ -x "$ROOT/desktop/target/release/etphonehome" ]; then
      gen_docs "$ROOT/desktop/target/release/etphonehome" "$DOCS"
      export ETPH_DOCS_DIR="$DOCS"
    else
      echo "freebsd: no native etphonehome to write completions and the manual page; packages without them" >&2
    fi
    for a in amd64:x86_64-unknown-freebsd aarch64:aarch64-unknown-freebsd; do
      arch=${a%%:*}; triple=${a#*:}
      BIN="$ROOT/desktop/target/$triple/release/etphonehome"
      [ -f "$BIN" ] || continue
      STRIP=$(command -v llvm-strip || ls /usr/bin/llvm-strip-* 2>/dev/null | head -1)
      ${STRIP:-false} -o "$STAGE/etphonehome" "$BIN" 2>/dev/null || cp "$BIN" "$STAGE/etphonehome"
      python3 "$ROOT/desktop/packaging/freebsd/make-pkg.py" "$STAGE/etphonehome" "$VER" "$DIST" "$arch"
      cp "$ROOT/desktop/packaging/freebsd/etphonehome.rc" "$STAGE/etphonehome.rc"
      if [ -d "$DOCS" ]; then
        cp -r "$DOCS/etphonehome.1" "$DOCS/completions" "$STAGE/"
        tar -C "$STAGE" -czf "$DIST/etphonehome-freebsd-$arch-$VER.tar.gz" etphonehome etphonehome.rc etphonehome.1 completions
      else
        tar -C "$STAGE" -czf "$DIST/etphonehome-freebsd-$arch-$VER.tar.gz" etphonehome etphonehome.rc
      fi
      file "$STAGE/etphonehome" | has 'FreeBSD'
    done
    ls "$DIST"/etphonehome-*-freebsd14-amd64.pkg "$DIST"/etphonehome-*-freebsd15-amd64.pkg >/dev/null
    # Firewall integrations: the OPNsense plugin and the pfSense package.
    python3 "$ROOT/desktop/packaging/opnsense/make-plugin.py" "$VER" "$DIST"
    python3 "$ROOT/desktop/packaging/pfsense/make-package.py" "$VER" "$DIST"
    ;;
  *)
    echo "unknown kind: $KIND" >&2
    exit 2
    ;;
esac
ls -la "$DIST"
