#!/usr/bin/env bash
# CI-ONLY: sign an UNSIGNED release APK (assembleRelease -PunsignedRelease=true) with the committed debug key so an
# emulator can install it (emulator e2e, store screenshots). The result is a test artifact and must never be
# published: real releases are signed on the release-signer runner (sign-apk.sh). The Gradle release build itself
# refuses the debug key (android/app/build.gradle checkReleaseSigning).
# Usage: ci-debug-sign-apk.sh <unsigned.apk> <out.apk>
set -euo pipefail
IN=$1; OUT=$2
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
: "${ANDROID_HOME:=$HOME/android-sdk}"
BT=$(ls -d "$ANDROID_HOME"/build-tools/* | sort -V | tail -1)
TMP=$(mktemp -d); trap 'rm -rf "$TMP"' EXIT
"$BT/zipalign" -p -f 4 "$IN" "$TMP/aligned.apk"
"$BT/apksigner" sign --ks "$ROOT/android/app/debug.keystore" --ks-pass pass:android --key-pass pass:android \
  --ks-key-alias androiddebugkey --out "$OUT" "$TMP/aligned.apk"
"$BT/apksigner" verify "$OUT"
