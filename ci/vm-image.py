#!/usr/bin/env python3
"""OS images for the VM tests, from our own Forgejo package store only.

  vm-image.py fetch   <key> <dest>   test side: download from the store, verify sha256, no vendor access.
                                     For openwrt-latest-N the resolved version is printed as the last line.
  vm-image.py feed-fetch   <openwrt-version> <cache-dir>
                                     test side: the saved package feed of that OpenWrt release (kmod-tun, mwan3, their
                                     dependencies and the signed indexes, captured once from a real VM, every file with its
                                     sha256) is checked and unpacked into the VM test's feed cache. Exit 3 = none saved yet.
  vm-image.py feed-status  <openwrt-key>   prints "<version> saved|missing" for the release a key (openwrt-latest-N) points at now.
  vm-image.py feed-publish <openwrt-version> <feed.tar>   capture side (vm-images.yml, TOKEN needed): put it in the store.
  vm-image.py refresh [<key>...]     refresh side (vm-images.yml): copy from the vendor into the store when the
                                     store lacks the pinned file. Needs TOKEN (package write). A key already in
                                     the store costs one small request and never touches the vendor.

Store: <server>/api/packages/<owner>/generic/ci-vm-images/<key>/<file>, public read (the images are BSD/GPL
redistributable; pfSense is not here, see ci/vm-images.json). Manifest: ci/vm-images.json (sha256 pins).
Python stdlib + curl only.
"""
import hashlib
import json
import os
import subprocess
import shutil
import sys
import tarfile
import tempfile
import time
import urllib.error
import urllib.request

HERE = os.path.dirname(os.path.abspath(__file__))
MANIFEST = os.environ.get("VM_IMAGES_MANIFEST") or os.path.join(HERE, "vm-images.json")
SERVER = os.environ.get("VM_IMAGES_SERVER") or os.environ.get("GITHUB_SERVER_URL") or "https://git.canutethegreat.com"
OWNER = os.environ.get("VM_IMAGES_OWNER") or os.environ.get("GITHUB_REPOSITORY_OWNER") or "CanuteTheGreat"
PKG = os.environ.get("VM_IMAGES_PACKAGE", "ci-vm-images")
OPENWRT = os.environ.get("OPENWRT_DL", "https://downloads.openwrt.org")


def log(*a):
    print(*a, file=sys.stderr, flush=True)


def store_url(key, name):
    return f"{SERVER}/api/packages/{OWNER}/generic/{PKG}/{key}/{name}"


def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for blk in iter(lambda: f.read(1 << 20), b""):
            h.update(blk)
    return h.hexdigest()


def curl(args, tries=4):
    for i in range(tries):
        r = subprocess.run(["curl", "-fsSL", "--connect-timeout", "20", *args])
        if r.returncode == 0:
            return
        log(f"curl failed rc={r.returncode} (attempt {i + 1}/{tries})")
        time.sleep(5 * (i + 1))
    raise SystemExit(f"download/upload failed after {tries} attempts: {args[-1]}")


def get_small(url):
    try:
        with urllib.request.urlopen(url, timeout=30) as r:
            return r.read().decode().strip()
    except urllib.error.HTTPError as e:
        if e.code == 404:
            return None
        raise


def manifest():
    return json.load(open(MANIFEST))


def resolve(key):
    """-> (file, sha256, version-or-None) for a manifest key, via the store pointer for openwrt-latest-N."""
    m = manifest()
    if key not in m:
        raise SystemExit(f"{key}: not in ci/vm-images.json (add it there, then run vm-images.yml)")
    e = m[key]
    if "openwrt_series" in e:
        ptr = get_small(store_url(key, "latest.txt"))
        if not ptr:
            raise SystemExit(f"{key}: no pointer in our package store yet; run the vm-images workflow")
        ver, sha = ptr.split()
        return f"openwrt-{ver}-x86-64-generic-ext4-combined.img.gz", sha, ver, f"openwrt-{ver}"
    return e["file"], e["sha256"], None, key


def fetch(key, dest):
    name, sha, ver, skey = resolve(key)
    tmp = dest + ".part"
    curl(["-o", tmp, store_url(skey, name)])
    got = sha256_file(tmp)
    if got != sha:
        os.unlink(tmp)
        raise SystemExit(f"{key}: sha256 {got} != pinned {sha}; the store copy is corrupt, re-run vm-images.yml after deleting it")
    os.replace(tmp, dest)
    log(f"{key}: {dest} ok ({sha[:12]})")
    if ver:
        print(ver)


def upload(skey, name, path, token):
    url = store_url(skey, name)
    for i in range(6):
        subprocess.run(["curl", "-sS", "-o", "/dev/null", "-X", "DELETE", "-H", f"Authorization: token {token}", url])
        r = subprocess.run(["curl", "-fsS", "--connect-timeout", "20", "-o", "/dev/null", "-H", f"Authorization: token {token}",
                            "-T", path, url])
        if r.returncode == 0:
            return
        log(f"upload {name} failed rc={r.returncode} (attempt {i + 1}/6)")
        time.sleep(10 * (i + 1))
    raise SystemExit(f"upload of {name} failed")


def from_vendor(urls, sha, dest):
    last = None
    for u in urls:
        try:
            curl(["-o", dest, u], tries=3)
        except SystemExit as e:
            last = e
            continue
        got = sha256_file(dest)
        if got == sha:
            return
        last = SystemExit(f"{u}: sha256 {got} != pinned {sha}")
        log(str(last))
    raise last


def openwrt_latest(series):
    v = json.load(urllib.request.urlopen(OPENWRT + "/.versions.json", timeout=30))
    c = [x for x in v["versions_list"] if x.startswith(series + ".") and "rc" not in x]
    c.sort(key=lambda s: [int(p) for p in s.split(".")])
    return c[-1]


def refresh(keys):
    token = os.environ.get("TOKEN")
    if not token:
        raise SystemExit("TOKEN (package write) not set")
    m = manifest()
    for key in keys or [k for k in m if not k.startswith("_")]:
        e = m[key]
        with tempfile.TemporaryDirectory() as td:
            if "openwrt_series" in e:
                ver = openwrt_latest(e["openwrt_series"])
                name = f"openwrt-{ver}-x86-64-generic-ext4-combined.img.gz"
                base = f"{OPENWRT}/releases/{ver}/targets/x86/64"
                sums = subprocess.run(["curl", "-fsSL", "--retry", "3", f"{base}/sha256sums"], capture_output=True, text=True, check=True).stdout
                sha = next(l.split()[0] for l in sums.splitlines() if l.rstrip().endswith("*" + name) or l.rstrip().endswith(" " + name))
                skey, urls = f"openwrt-{ver}", [f"{base}/{name}"]
            else:
                name, sha, urls, skey = e["file"], e["sha256"], e["urls"], key
            have = get_small(store_url(skey, name + ".sha256"))
            if have and have.split()[0] == sha:
                log(f"{key}: store already has {name} {sha[:12]}")
            else:
                p = os.path.join(td, name)
                log(f"{key}: copying {name} from the vendor")
                from_vendor(urls, sha, p)
                upload(skey, name, p, token)
                sp = p + ".sha256"
                open(sp, "w").write(f"{sha}  {name}\n")
                upload(skey, name + ".sha256", sp, token)
                # prove the store copy is intact before anything points at it
                chk = os.path.join(td, "check")
                curl(["-o", chk, store_url(skey, name)])
                if sha256_file(chk) != sha:
                    raise SystemExit(f"{key}: store copy does not verify after upload")
            if "openwrt_series" in e:
                pp = os.path.join(td, "latest.txt")
                open(pp, "w").write(f"{ver} {sha}\n")
                if get_small(store_url(key, "latest.txt")) != f"{ver} {sha}":
                    upload(key, "latest.txt", pp, token)
                log(f"{key}: -> {ver}")


def feed_key(ver):
    return f"openwrt-feed-{ver}"


def feed_fetch(ver, dest):
    """Unpack the saved feed of OpenWrt <ver> into dest, after the tar and EVERY file in it match their sha256. Exit 3 = not saved."""
    skey = feed_key(ver)
    want = get_small(store_url(skey, "feed.tar.sha256"))
    if not want:
        log(f"no saved package feed for OpenWrt {ver} in our store ({skey})")
        raise SystemExit(3)
    want = want.split()[0]
    with tempfile.TemporaryDirectory() as td:
        tar = os.path.join(td, "feed.tar")
        curl(["-o", tar, store_url(skey, "feed.tar")])
        got = sha256_file(tar)
        if got != want:
            raise SystemExit(f"{skey}: feed.tar sha256 {got} != {want} (cut-off or corrupt copy in the store)")
        out = os.path.join(td, "x")
        os.makedirs(out)
        with tarfile.open(tar) as t:
            for m in t.getmembers():
                parts = m.name.split("/")
                if not m.isfile() or m.name.startswith("/") or ".." in parts:
                    raise SystemExit(f"{skey}: unsafe member {m.name!r} in feed.tar")
            t.extractall(out)
        sums = {}
        for line in open(os.path.join(out, "SHA256SUMS")).read().splitlines():
            h, _, name = line.partition("  ")
            sums[name] = h
        files = [os.path.relpath(os.path.join(r, f), out) for r, _, fs in os.walk(out) for f in fs if f != "SHA256SUMS"]
        if set(files) != set(sums):
            raise SystemExit(f"{skey}: SHA256SUMS and the files in feed.tar differ")
        for name in files:
            g = sha256_file(os.path.join(out, name))
            if g != sums[name]:
                raise SystemExit(f"{skey}: {name} sha256 {g} != {sums[name]}")
        os.makedirs(dest, exist_ok=True)
        for name in files:
            d = os.path.join(dest, name)
            os.makedirs(os.path.dirname(d), exist_ok=True)
            shutil.copyfile(os.path.join(out, name), d)
    log(f"{skey}: {len(files)} files verified and unpacked into {dest} (tar {want[:12]})")


def feed_status(key):
    ver = resolve(key)[2]
    print(ver, "saved" if get_small(store_url(feed_key(ver), "feed.tar.sha256")) else "missing")


def feed_publish(ver, path):
    token = os.environ.get("TOKEN")
    if not token:
        raise SystemExit("TOKEN (package write) not set")
    skey, sha = feed_key(ver), sha256_file(path)
    have = get_small(store_url(skey, "feed.tar.sha256"))
    if have and have.split()[0] == sha:
        log(f"{skey}: store already has this feed ({sha[:12]})")
        return
    with tempfile.TemporaryDirectory() as td:
        upload(skey, "feed.tar", path, token)
        chk = os.path.join(td, "check")
        curl(["-o", chk, store_url(skey, "feed.tar")])
        if sha256_file(chk) != sha:
            raise SystemExit(f"{skey}: store copy does not verify after upload")
        sp = os.path.join(td, "feed.tar.sha256")
        open(sp, "w").write(f"{sha}  feed.tar\n")
        upload(skey, "feed.tar.sha256", sp, token)   # the sum goes last: a feed is only "saved" once its tar verified
    log(f"{skey}: saved ({sha[:12]})")


def main(argv):
    if len(argv) >= 4 and argv[1] == "fetch":
        fetch(argv[2], argv[3])
    elif len(argv) == 4 and argv[1] == "feed-fetch":
        feed_fetch(argv[2], argv[3])
    elif len(argv) == 3 and argv[1] == "feed-status":
        feed_status(argv[2])
    elif len(argv) == 4 and argv[1] == "feed-publish":
        feed_publish(argv[2], argv[3])
    elif len(argv) >= 2 and argv[1] == "refresh":
        refresh(argv[2:])
    else:
        raise SystemExit(__doc__)


if __name__ == "__main__":
    main(sys.argv)
