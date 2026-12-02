#!/usr/bin/env bash
# CI helper (macOS runner): if a Developer ID certificate is configured, import it into a temporary keychain and
# export the variables build-pkg.sh reads (APPLE_DEVELOPER_ID_APP / _INSTALLER, NOTARIZE) to $GITHUB_ENV.
# With nothing configured it does NOTHING and exits 0, so the build stays ad-hoc signed (docs/DESKTOP.md).
# Half-configured (some secrets set, some missing) fails the job: a release must never silently lose signing.
#
# env (all optional, from CI secrets):
#   APPLE_CERT_APP_P12_B64, APPLE_CERT_INSTALLER_P12_B64   base64 .p12 of "Developer ID Application" / "Developer ID Installer"
#   APPLE_CERT_PASSWORD                                    password of both .p12 files
#   APPLE_DEVELOPER_ID_APP, APPLE_DEVELOPER_ID_INSTALLER   identity names ("Developer ID Application: Name (TEAMID)")
#   APPLE_NOTARY_APPLE_ID, APPLE_NOTARY_TEAM_ID, APPLE_NOTARY_PASSWORD   notarytool credentials (app-specific password)
set -euo pipefail
have() { [ -n "${!1:-}" ]; }
if ! have APPLE_CERT_APP_P12_B64 && ! have APPLE_CERT_INSTALLER_P12_B64; then
  echo "::notice::no Apple Developer ID configured: the macOS package is ad-hoc signed and not notarized"
  exit 0
fi
for v in APPLE_CERT_APP_P12_B64 APPLE_CERT_INSTALLER_P12_B64 APPLE_CERT_PASSWORD APPLE_DEVELOPER_ID_APP APPLE_DEVELOPER_ID_INSTALLER; do
  have "$v" || { echo "::error::Developer ID signing is half configured: $v is missing" >&2; exit 1; }
done
KC="$RUNNER_TEMP/etph-signing.keychain-db"
KCPW=$(openssl rand -hex 24)
security create-keychain -p "$KCPW" "$KC"
security set-keychain-settings -lut 3600 "$KC"
security unlock-keychain -p "$KCPW" "$KC"
for v in APPLE_CERT_APP_P12_B64 APPLE_CERT_INSTALLER_P12_B64; do
  f="$RUNNER_TEMP/$v.p12"
  printf '%s' "${!v}" | base64 --decode >"$f"
  security import "$f" -k "$KC" -P "$APPLE_CERT_PASSWORD" -T /usr/bin/codesign -T /usr/bin/productbuild
  rm -f "$f"
done
security set-key-partition-list -S apple-tool:,apple: -s -k "$KCPW" "$KC" >/dev/null
security list-keychains -d user -s "$KC" $(security list-keychains -d user | tr -d '"')
{
  echo "APPLE_DEVELOPER_ID_APP=$APPLE_DEVELOPER_ID_APP"
  echo "APPLE_DEVELOPER_ID_INSTALLER=$APPLE_DEVELOPER_ID_INSTALLER"
} >>"$GITHUB_ENV"
if have APPLE_NOTARY_APPLE_ID && have APPLE_NOTARY_TEAM_ID && have APPLE_NOTARY_PASSWORD; then
  xcrun notarytool store-credentials etph-notary --apple-id "$APPLE_NOTARY_APPLE_ID" \
    --team-id "$APPLE_NOTARY_TEAM_ID" --password "$APPLE_NOTARY_PASSWORD" --keychain "$KC" >/dev/null
  echo "NOTARIZE=1" >>"$GITHUB_ENV"
  echo "::notice::Developer ID signing + notarization enabled"
else
  echo "::notice::Developer ID signing enabled; notarization credentials not set, the package is signed but not notarized"
fi
