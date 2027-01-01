#!/usr/bin/env bash
# Build a Linux release binary that runs on every distro we claim, not only
# on ones as new as the CI image: link against glibc $LINUX_GLIBC (default
# 2.31: Debian 11+, Ubuntu 20.04+, every current Fedora/Arch/openSUSE) with
# cargo-zigbuild, libdbus vendored + static (desktop/common/Cargo.toml).
# Building natively on the CI image (Ubuntu 24.04) required GLIBC_2.39, so
# the released client did not even start on Debian 12 or Ubuntu 22.04
# (found by the nightly distro matrix).
#
# The result is copied to desktop/target/release/<bin>, where package.sh and
# the e2e jobs expect it. Fails if the binary needs a newer glibc anyway.
#
# Usage: build-linux-release.sh [cargo package] [binary name]
set -euo pipefail
PKG=${1:-etphonehome-linux}
BIN=${2:-etphonehome}
GLIBC=${LINUX_GLIBC:-2.31}
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
case "$(uname -m)" in
  x86_64 | amd64) ARCH=x86_64 ;;
  aarch64 | arm64) ARCH=aarch64 ;;
  *) echo "unsupported arch $(uname -m)" >&2; exit 1 ;;
esac
TARGET=$ARCH-unknown-linux-gnu
ZIG_VERSION=${ZIG_VERSION:-0.13.0}
# sha256 of the official tarballs (ziglang.org/download/index.json); a download that is cut short or altered is refused, then retried.
case "$ZIG_VERSION-$ARCH" in
  0.13.0-x86_64) ZIG_SHA256=d45312e61ebcc48032b77bc4cf7fd6915c11fa16e4aad116b66c9468211230ea ;;
  0.13.0-aarch64) ZIG_SHA256=041ac42323837eb5624068acd8b00cd5777dac4cf91179e8dad7a7e90dd0c556 ;;
  *) echo "no sha256 pinned for zig $ZIG_VERSION on $ARCH: add it here (ziglang.org/download/index.json)" >&2; exit 1 ;;
esac
TOOLS=${ZIG_HOME:-$HOME/.cache/etph-zig}
if ! command -v zig >/dev/null; then
  if [ ! -x "$TOOLS/zig-linux-$ARCH-$ZIG_VERSION/zig" ]; then
    mkdir -p "$TOOLS"
    for attempt in 1 2 3; do
      curl -fsSL -o "$TOOLS/zig.tar.xz" "https://ziglang.org/download/$ZIG_VERSION/zig-linux-$ARCH-$ZIG_VERSION.tar.xz" \
        && echo "$ZIG_SHA256  $TOOLS/zig.tar.xz" | sha256sum -c - >/dev/null \
        && tar -C "$TOOLS" -xJf "$TOOLS/zig.tar.xz" && rm -f "$TOOLS/zig.tar.xz" && break
      rm -f "$TOOLS/zig.tar.xz"; echo "zig download failed or its sha256 did not match (attempt $attempt/3)" >&2
      [ "$attempt" -eq 3 ] && exit 1
      sleep 10
    done
  fi
  export PATH="$TOOLS/zig-linux-$ARCH-$ZIG_VERSION:$PATH"
fi
command -v cargo-zigbuild >/dev/null || cargo install cargo-zigbuild --locked
rustup target add "$TARGET" >/dev/null 2>&1 || true
cd "$ROOT/desktop"
cargo zigbuild --release -p "$PKG" --target "$TARGET.$GLIBC"
mkdir -p target/release
cp "target/$TARGET/release/$BIN" "target/release/$BIN"
NEED=$(objdump -T "target/release/$BIN" | grep -o 'GLIBC_[0-9.]*' | sed 's/GLIBC_//' | sort -uV | tail -1)
echo "$BIN: newest glibc symbol needed: $NEED (target $GLIBC)"
if [ "$(printf '%s\n%s\n' "$NEED" "$GLIBC" | sort -V | tail -1)" != "$GLIBC" ]; then
  echo "binary needs glibc $NEED > $GLIBC" >&2
  exit 1
fi
if objdump -p "target/release/$BIN" | grep -q 'NEEDED.*libdbus'; then
  echo "binary still links libdbus dynamically" >&2
  exit 1
fi
objdump -p "target/release/$BIN" | grep NEEDED
