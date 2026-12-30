#!/usr/bin/env python3
"""Checks openwrt/uci-cli-map.tsv against etph.sh, the other scripts and etph.js.
Run: python3 -I openwrt/test/uci-map-test.py"""
import os, re, sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
def read(*p):
    with open(os.path.join(ROOT, *p)) as f:
        return f.read()

rows = {}
for line in read("uci-cli-map.tsv").splitlines():
    if not line.strip() or line.startswith("#"):
        continue
    c = line.split("\t")
    if len(c) != 6:
        sys.exit(f"FAIL: bad row (need 6 tab-separated columns): {line!r}")
    rows[c[0]] = dict(zip(("flag", "default", "allowed", "luci", "note"), c[1:]))

errors = []
script_opts, script_defaults = {}, {}   # option -> default or None

sh = read("etph", "files", "lib", "netifd", "proto", "etph.sh")
for m in re.finditer(r"^\s*json_get_(?:vars|values)\s+(.+)$", sh, re.M):
    for v in m.group(1).split():
        script_opts[v] = None
for v, d in re.findall(r"\$\{(\w+):-([^}]*)\}", sh):
    if v in script_opts:
        script_opts[v] = d
for rel in (("etph", "files", "etc", "init.d", "etph"),
            ("etph", "files", "etc", "hotplug.d", "usb", "30-etph")):
    for m in re.finditer(r"config_get(?:_bool)?\s+\w+\s+(\S+)\s+(\w+)(?:\s+(\S+))?", read(*rel)):
        opt, d = m.group(2), m.group(3)
        if opt == "proto":
            continue
        if opt not in script_opts or script_opts[opt] is None:
            script_opts[opt] = d

for opt, d in sorted(script_opts.items()):
    if opt not in rows:
        errors.append(f"option {opt!r} is read by the scripts but missing from uci-cli-map.tsv")
    elif d is not None and rows[opt]["default"] != d:
        errors.append(f"default of {opt!r}: table {rows[opt]['default']!r} vs script {d!r}")

js = read("luci-app-etph", "files", "www", "luci-static", "resources", "protocol", "etph.js")
js_opts = set(re.findall(r"taboption\(\s*'\w+'\s*,\s*[\w.]+\s*,\s*'(\w+)'", js))
for opt, r in rows.items():
    if r["luci"] == "yes" and opt not in js_opts:
        errors.append(f"{opt!r}: luci_field=yes but no such field in etph.js")
    if r["luci"] == "no" and opt in js_opts:
        errors.append(f"{opt!r}: luci_field=no but etph.js has the field")
    if r["luci"] not in ("yes", "no"):
        errors.append(f"{opt!r}: luci_field must be yes or no")
for opt in sorted(js_opts - set(rows)):
    errors.append(f"etph.js field {opt!r} is missing from the table")

# the metric placeholder must be the table default
m = re.search(r"'metric'.*?placeholder = '(\d+)'", js, re.S)
if m and "metric" in rows and m.group(1) != rows["metric"]["default"]:
    errors.append(f"metric placeholder {m.group(1)} vs table default {rows['metric']['default']}")

if errors:
    print("\n".join("FAIL: " + e for e in errors))
    sys.exit(1)
print(f"OK: {len(rows)} table rows, {len(script_opts)} script options, {len(js_opts)} LuCI fields")
