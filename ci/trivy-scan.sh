#!/usr/bin/env bash
# Second, independent dependency vulnerability gate for the Android side (next to ci/osv-scan.sh): Trivy
# (Apache-2.0, pinned container image; advisory data: GitHub Advisory DB, NVD, distro/OSV feeds via the free
# public trivy-db, no account or key) over every committed gradle.lockfile. Fails on any HIGH/CRITICAL finding
# that has a fix and is not listed in .trivyignore.yaml with a reason and an expiry date (expired entries
# stop being honoured, which turns CI red again). Same inputs as osv-scan.sh, different advisory pipeline.
#
# Usage (repo root): ci/trivy-scan.sh     needs docker (CI: the host's docker socket). Env: TRIVY_RESULTS (trivy-results.json)
set -euo pipefail
IMAGE="ghcr.io/aquasecurity/trivy:0.77.0@sha256:6c905f47039ccead7e05e9c452b9a880e02d5a410d7eb6b70fa71fd9f7f54a36"
ROOT=$(git rev-parse --show-toplevel)
cd "$ROOT"
OUT=${TRIVY_RESULTS:-trivy-results.json}
mapfile -t LOCKS < <(git ls-files -- '*gradle.lockfile' 'gradle.lockfile')
[ "${#LOCKS[@]}" -gt 0 ] || { echo "::error::no committed gradle.lockfile found" >&2; exit 2; }
[ -f .trivyignore.yaml ] || { echo "::error::.trivyignore.yaml missing at the repo root" >&2; exit 2; }
echo "Scanning: ${LOCKS[*]}"
NAME="trivy-scan-$$-$RANDOM"
trap 'docker rm -f "$NAME" >/dev/null 2>&1 || true' EXIT
docker pull -q "$IMAGE" >/dev/null
# created, not bind-mounted: in CI the job runs in a container talking to the host's docker daemon
docker create --name "$NAME" "$IMAGE" fs --scanners vuln --severity HIGH,CRITICAL --ignore-unfixed \
  --ignorefile /scan/.trivyignore.yaml --list-all-pkgs --format json --quiet /scan >/dev/null
tar cf - --transform 's,^,scan/,' "${LOCKS[@]}" .trivyignore.yaml | docker cp - "$NAME:/"
set +e
docker start -a "$NAME" >"$OUT" 2>trivy-stderr.log
rc=$?
set -e
[ "$rc" = 0 ] || { cat trivy-stderr.log >&2; echo "::error::trivy exited $rc" >&2; exit 2; }
python3 - "$OUT" "${#LOCKS[@]}" <<'PY'
import json, sys
d = json.load(open(sys.argv[1]))
want = int(sys.argv[2])
res = d.get("Results") or []
pk = sum(len(r.get("Packages") or []) for r in res)
if len(res) < want or pk == 0:
    sys.exit(f"::error::trivy read {len(res)} lockfile(s) / {pk} packages (expected {want} lockfile(s)); refusing a vacuous pass")
bad = [(v["VulnerabilityID"], v["PkgName"], v["InstalledVersion"], v.get("FixedVersion", ""), v["Severity"])
       for r in res for v in (r.get("Vulnerabilities") or [])]
print(f"trivy: {pk} packages from {len(res)} lockfile(s), {len(bad)} fixable HIGH/CRITICAL finding(s)")
for b in bad:
    print("  %s %s@%s (fixed in %s) %s" % b)
sys.exit(1 if bad else 0)
PY
