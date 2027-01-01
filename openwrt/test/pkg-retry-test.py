#!/usr/bin/env python3
"""vm-test.py retries a package command 3 times ONLY for a download fault; a real packaging error fails at once.
Runs without a VM: a fake console feeds scripted outputs. Usage: python3 -I openwrt/test/pkg-retry-test.py"""
import importlib.util
import os
import sys
import time

here = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("vmtest", os.path.join(here, "vm-test.py"))
vt = importlib.util.module_from_spec(spec)
spec.loader.exec_module(vt)
time.sleep = lambda s: None  # no real pauses

class Con:
    def __init__(self, results):
        self.results, self.calls = list(results), 0
    def sh(self, cmd, timeout=120):
        self.calls += 1
        return self.results.pop(0)

fails = []
def check(name, cond):
    print(("PASS: " if cond else "FAIL: ") + name)
    if not cond:
        fails.append(name)

FAULT_APK = "(5/9) Installing libipset13 (7.24-r1)\nERROR: libipset13-7.24-r1: network error (check Internet connection and firewall): Connection aborted"
faults = [FAULT_APK, "wget: download timed out", "Collected errors:\n * opkg_download: Failed to download libipset13.ipk, wget returned 4.",
          "ERROR: http://x/packages.adb.tar.gz: temporary error (try again later)\nnetwork error", "curl: Connection reset by peer"]
real = ["ERROR: unable to select packages:\n  foo (no such package):\n    required by: etph-1", "ERROR: etph-1: UNTRUSTED signature",
        "Collected errors:\n * check_data_file_clashes: Package etph wants to install file /x\n   But that file is already provided by package * y; file conflicts with y",
        "ERROR: etph-1.post-install: script exited with error 1", "ERROR: unsatisfiable constraints:\n  libfoo (missing)"]
for f in faults:
    check(f"download fault recognised: {f.splitlines()[-1][:50]}", vt.is_download_fault(f))
for r in real:
    check(f"real packaging error NOT a download fault: {r.splitlines()[0][:50]}", not vt.is_download_fault(r))

c = Con([(1, FAULT_APK), (1, FAULT_APK), (0, "OK")])
check("fault, fault, then success: 3 attempts, rc 0", vt.pkg_run(c, "apk add x", 60) == (0, "OK") and c.calls == 3)
c = Con([(1, FAULT_APK)] * 5)
rc, out = vt.pkg_run(c, "apk add x", 60)
check("fault every time: gives up after exactly 3 attempts with rc 1", rc == 1 and c.calls == 3)
c = Con([(1, real[1]), (0, "OK")])
rc, out = vt.pkg_run(c, "apk add x", 60)
check("real packaging error: fails at once, 1 attempt", rc == 1 and c.calls == 1)
c = Con([(0, "fine")])
check("success: 1 attempt", vt.pkg_run(c, "apk add x", 60) == (0, "fine") and c.calls == 1)
c = Con([(1, FAULT_APK + "\n" + real[1]), (0, "OK")])
check("fault text plus a real error: fails at once", vt.pkg_run(c, "x", 1)[0] == 1 and c.calls == 1)
sys.exit(1 if fails else 0)
