#!/usr/bin/env bash
# Authenticode-sign Windows files (exe/dll/msi) on Linux with osslsigncode, if a code-signing certificate is configured.
#
#   sign-authenticode.sh <file>...
#
# env: WIN_SIGN_PFX_B64 (base64 .pfx), WIN_SIGN_PFX_PASSWORD, optional WIN_SIGN_TIMESTAMP_URL (RFC 3161 TSA).
# Nothing configured -> prints a notice and exits 0 (files stay unsigned, docs/DESKTOP.md). A password without a
# certificate or vice versa fails: a release must never silently lose signing. The pfx is only ever written to a
# private temp dir and shredded.
set -euo pipefail
if [ -z "${WIN_SIGN_PFX_B64:-}" ] && [ -z "${WIN_SIGN_PFX_PASSWORD:-}" ]; then
  echo "notice: no Windows code-signing certificate configured; $* left unsigned"
  exit 0
fi
[ -n "${WIN_SIGN_PFX_B64:-}" ] && [ -n "${WIN_SIGN_PFX_PASSWORD:-}" ] || { echo "Windows signing is half configured (need WIN_SIGN_PFX_B64 and WIN_SIGN_PFX_PASSWORD)" >&2; exit 1; }
command -v osslsigncode >/dev/null || { echo "osslsigncode is required to sign" >&2; exit 1; }
TSA=${WIN_SIGN_TIMESTAMP_URL:-http://timestamp.digicert.com}
W=$(mktemp -d); umask 077
trap '[ -f "$W/c.pfx" ] && shred -u "$W/c.pfx"; rm -rf "$W"' EXIT
printf '%s' "$WIN_SIGN_PFX_B64" | base64 -d >"$W/c.pfx"
for f in "$@"; do
  osslsigncode sign -pkcs12 "$W/c.pfx" -readpass <(printf '%s' "$WIN_SIGN_PFX_PASSWORD") \
    -n "ETPH" -i "https://errant.solutions/etphonehome/" -h sha256 -ts "$TSA" -in "$f" -out "$W/signed"
  mv "$W/signed" "$f"
  osslsigncode verify -in "$f" >/dev/null 2>&1 || echo "note: $f signed (chain verification needs the CA store of the verifier)"
done
