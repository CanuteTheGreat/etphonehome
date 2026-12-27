#!/usr/bin/env python3
"""Verify an existing GitHub macOS run for a requested SHA without dispatching one."""
import json
import sys
import time
import urllib.request

REPO = "CanuteTheGreat/etphonehome"
API = f"https://api.github.com/repos/{REPO}/actions"


def get(url):
    req = urllib.request.Request(url, headers={"Accept": "application/vnd.github+json", "User-Agent": "etph-ci"})
    for attempt in range(5):
        try:
            with urllib.request.urlopen(req, timeout=30) as r:
                return json.load(r)
        except Exception as e:  # rate limit / network blip: wait and retry
            print(f"  GitHub API: {e}; retrying")
            time.sleep(60 * (attempt + 1))
    raise SystemExit("GitHub API unreachable")


def main():
    sha = sys.argv[1]
    runs = get(f"{API}/workflows/desktop-native.yml/runs?head_sha={sha}&per_page=5").get("workflow_runs", [])
    if not runs:
        raise SystemExit(f"No native macOS run for {sha}")
    run = runs[0]
    print(f"GitHub run: {run['html_url']}")
    for _ in range(60):  # up to 2 h
        run = get(f"{API}/runs/{run['id']}")
        if run["status"] == "completed":
            break
        print(f"  status {run['status']}")
        time.sleep(120)
    jobs = get(f"{API}/runs/{run['id']}/jobs?per_page=50").get("jobs", [])
    for j in jobs:
        print(f"  {j['conclusion'] or j['status']:>10}  {j['name']}  {j['html_url']}")
        for s in j.get("steps", []):
            if s.get("conclusion") not in ("success", "skipped", None):
                print(f"              step {s['name']}: {s['conclusion']}")
    concl = run.get("conclusion")
    if concl != "success":
        raise SystemExit(f"native macOS CI: {concl}")
    print("native macOS build and e2e: success")


if __name__ == "__main__":
    main()
