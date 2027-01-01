#!/usr/bin/env python3
"""The saved OpenWrt package feed (ci/vm-image.py feed-fetch, vm-test.py seed_feed): every file is checked, a cut-off or
altered store copy is refused with a clear message, and a seeded feed serves the VM without asking downloads.openwrt.org.
No VM, no network: a local HTTP server plays our package store. Usage: python3 -I openwrt/test/feed-saved-test.py"""
import hashlib
import http.server
import importlib.util
import io
import os
import subprocess
import sys
import tarfile
import tempfile
import threading
import urllib.request

here = os.path.dirname(os.path.abspath(__file__))
FETCHER = os.path.join(here, "..", "..", "ci", "vm-image.py")
fails = []


def check(name, cond, detail=""):
    print(("PASS: " if cond else "FAIL: ") + name + ("" if cond else f"  [{detail}]"))
    if not cond:
        fails.append(name)


def make_tar(files, sums=None, extra=None):
    buf = io.BytesIO()
    if sums is None:
        sums = "".join(f"{hashlib.sha256(d).hexdigest()}  {n}\n" for n, d in sorted(files.items()))
    with tarfile.open(fileobj=buf, mode="w") as t:
        for n, d in list(sorted(files.items())) + [("SHA256SUMS", sums.encode())] + list((extra or {}).items()):
            ti = tarfile.TarInfo(n)
            ti.size = len(d)
            t.addfile(ti, io.BytesIO(d))
    return buf.getvalue()


STORE = {}  # path -> bytes


class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_GET(self):
        body = STORE.get(self.path)
        if body is None:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


httpd = http.server.ThreadingHTTPServer(("127.0.0.1", 0), H)
threading.Thread(target=httpd.serve_forever, daemon=True).start()
ENV = dict(os.environ, VM_IMAGES_SERVER=f"http://127.0.0.1:{httpd.server_address[1]}", VM_IMAGES_OWNER="o")
ENV.pop("GITHUB_SERVER_URL", None)


def put(ver, tar, sha=None):
    base = f"/api/packages/o/generic/ci-vm-images/openwrt-feed-{ver}"
    STORE[base + "/feed.tar"] = tar
    STORE[base + "/feed.tar.sha256"] = f"{sha or hashlib.sha256(tar).hexdigest()}  feed.tar\n".encode()


def fetch(ver, dest):
    return subprocess.run([sys.executable, "-I", FETCHER, "feed-fetch", ver, dest], env=ENV, capture_output=True, text=True, timeout=120)


FILES = {"releases/9.9.9/targets/x86/64/packages/kmod-tun_1.ipk": os.urandom(5000),
         "releases/9.9.9/packages/x86_64/packages/mwan3_2.ipk": os.urandom(3000),
         "releases/9.9.9/targets/x86/64/packages/Packages.gz": os.urandom(800)}
good = make_tar(FILES)

with tempfile.TemporaryDirectory() as td:
    put("9.9.9", good)
    d = os.path.join(td, "ok")
    r = fetch("9.9.9", d)
    check("saved feed is unpacked, every file verified", r.returncode == 0 and all(open(os.path.join(d, n), "rb").read() == b for n, b in FILES.items()), r.stderr)

    r = fetch("8.8.8", os.path.join(td, "none"))
    check("no saved feed = exit 3 (the test falls back to downloads.openwrt.org)", r.returncode == 3 and "no saved package feed" in r.stderr, r.stderr)

    put("7.7.7", good[: len(good) // 2], sha=hashlib.sha256(good).hexdigest())
    d = os.path.join(td, "cut")
    r = fetch("7.7.7", d)
    check("cut-off tar in the store: refused, clear message, nothing unpacked",
          r.returncode not in (0, 3) and "feed.tar sha256" in str(r.stderr) and not os.path.exists(d), (r.returncode, r.stderr))

    bad = dict(FILES)
    sums_of_good = "".join(f"{hashlib.sha256(v).hexdigest()}  {k}\n" for k, v in sorted(FILES.items()))
    bad[list(FILES)[0]] = b"altered"
    put("6.6.6", make_tar(bad, sums=sums_of_good))
    d = os.path.join(td, "alt")
    r = fetch("6.6.6", d)
    check("one file that does not match its sum: refused", r.returncode not in (0, 3) and "sha256" in r.stderr and not os.path.exists(d), r.stderr)

    put("5.5.5", make_tar(FILES, extra={"../evil": b"x"}))
    r = fetch("5.5.5", os.path.join(td, "trav"))
    check("path traversal member refused", r.returncode not in (0, 3) and "unsafe member" in r.stderr, r.stderr)

    put("4.4.4", make_tar(FILES, extra={"extra-file": b"not in SHA256SUMS"}))
    r = fetch("4.4.4", os.path.join(td, "extra"))
    check("a file that is not in SHA256SUMS: refused", r.returncode not in (0, 3) and "differ" in r.stderr, r.stderr)

    # A seeded cache serves the VM without upstream.
    spec = importlib.util.spec_from_file_location("vmtest", os.path.join(here, "vm-test.py"))
    vt = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(vt)
    vt.FeedCache.upstream = "http://127.0.0.1:1"   # nothing listens: any upstream request would fail
    vt.time.sleep = lambda s: None
    d = os.path.join(td, "seeded")
    os.environ["VM_IMAGES_SERVER"], os.environ["VM_IMAGES_OWNER"] = ENV["VM_IMAGES_SERVER"], "o"
    vt.seed_feed("9.9.9", d)
    _, port = vt.serve_feed(d)
    name = list(FILES)[0]
    got = urllib.request.urlopen(f"http://127.0.0.1:{port}/{name}", timeout=20).read()
    check("seeded file is served from the saved feed, upstream not asked", got == FILES[name] and vt.FeedCache.stats["fetched"] == 0
          and vt.FeedCache.stats["seeded"] == 3, vt.FeedCache.stats)
    try:
        urllib.request.urlopen(f"http://127.0.0.1:{port}/releases/9.9.9/not-saved.ipk", timeout=60)
        check("a file the saved feed lacks goes upstream (and fails here)", False)
    except Exception:
        check("a file the saved feed lacks goes upstream (and fails here)", bool(vt.FeedCache.stats["failed"]), vt.FeedCache.stats)

print(f"{len(fails)} failure(s)")
sys.exit(1 if fails else 0)
