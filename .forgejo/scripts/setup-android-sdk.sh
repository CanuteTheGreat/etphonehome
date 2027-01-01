#!/bin/bash
# Bootstraps a real Android SDK at $HOME/android-sdk on a fresh, ephemeral x86_64 CI runner
# that has nothing pre-installed. Hand-rolled rather than a marketplace action
# (android-actions/setup-android) because this Forgejo instance only mirrors an allowlist of
# GitHub Actions via data.forgejo.org and does not include it (confirmed live on ssherpa's own
# CI -- see .forgejo/scripts/setup-android-sdk.sh there for the original story). Installs
# platform 37 / build-tools 37 (compileSdk 37; targetSdk stays 36) (a normal stable release, not
# ssherpa's point-release edge case).
set -e

SDK_ROOT="$HOME/android-sdk"
mkdir -p "$SDK_ROOT/cmdline-tools"
# sha256 as Google lists it for this file; a cut-off download is refused and retried (3 tries).
CMD_SHA256=2d2d50857e4eb553af5a6dc3ad507a17adf43d115264b1afc116f95c92e5e258
for attempt in 1 2 3; do
  curl -fsSL -o /tmp/cmdline-tools.zip https://dl.google.com/android/repository/commandlinetools-linux-11076708_latest.zip \
    && echo "$CMD_SHA256  /tmp/cmdline-tools.zip" | sha256sum -c - >/dev/null && break
  echo "cmdline-tools download failed or its sha256 did not match (attempt $attempt/3)" >&2
  [ "$attempt" = 3 ] && exit 1
  sleep 10
done
unzip -q /tmp/cmdline-tools.zip -d "$SDK_ROOT/cmdline-tools"
mv "$SDK_ROOT/cmdline-tools/cmdline-tools" "$SDK_ROOT/cmdline-tools/latest"
yes | "$SDK_ROOT/cmdline-tools/latest/bin/sdkmanager" --sdk_root="$SDK_ROOT" --licenses >/dev/null 2>&1 || true
"$SDK_ROOT/cmdline-tools/latest/bin/sdkmanager" --sdk_root="$SDK_ROOT" "platform-tools" "platforms;android-37.0" "build-tools;37.0.0" >/dev/null
