#!/usr/bin/env python3
"""Parity check: the command line, the GUI, the tray, LuCI/UCI and the app texts stay in step.

ci/parity.toml is the one file that lists every feature with its place on each side:
  feature | cli command(s) | GUI view | tray item | LuCI/UCI option | Android text | default | allowed values
Its `[generated]` part is written from the real program (`etphonehome --dump-commands`, which is
the clap tree plus the `Config` fields plus the SETTINGS table) with `--update`; every
`[[feature]]` row is written by hand.

RED when
  - a command, flag or config key appears or disappears and `[generated]` was not changed with it,
  - a generated item is claimed by no feature row (and has no `cli:<item>` exception),
  - a feature row names something the program no longer has,
  - a side is "-" (feature missing there) without a row in ci/parity-gaps.tsv, or a gap row is stale,
  - the defaults of the command line, the settings table and openwrt/uci-cli-map.tsv differ,
  - ci/parity-gaps.tsv has more rows than the number in ci/parity-ratchet.txt,
  - a row of ci/parity-exceptions.tsv has no reason, a past re-look date or one more than 180 days ahead,
  - a command line the released binary accepted (ci/old-commands.tsv) is no longer accepted,
  - the README "Command Line Options" block differs from `etphonehome --help`.

usage: check-parity.py --etphonehome BIN [--update] [--selftest] [--root DIR]
"""
import argparse
import datetime
import json
import os
import re
import subprocess
import sys

try:
    import tomllib
except ImportError:  # python < 3.11: our own file only uses tables, strings and string arrays
    tomllib = None


def parse_toml(text):
    if tomllib:
        return tomllib.loads(text)
    data, cur = {}, None
    lines = text.splitlines()
    i = 0
    while i < len(lines):
        line = lines[i].strip()
        i += 1
        if not line or line.startswith("#"):
            continue
        if line.startswith("[["):
            cur = {}
            data.setdefault(line.strip("[] "), []).append(cur)
            continue
        if line.startswith("["):
            cur = data.setdefault(line.strip("[] "), {})
            continue
        key, _, val = line.partition("=")
        key, val = key.strip(), val.strip()
        if val.startswith("[") and not val.endswith("]"):
            while i < len(lines):
                part = lines[i].strip()
                i += 1
                if part.startswith("#"):
                    continue
                val += " " + part
                if part.endswith("]"):
                    break
        cur[key] = parse_value(val)
    return data


def parse_value(val):
    val = val.strip()
    if val.startswith("["):
        return [json.loads(x) for x in re.findall(r'"(?:[^"\\]|\\.)*"', val)]
    if val.startswith('"'):
        return json.loads(val)
    if val in ("true", "false"):
        return val == "true"
    return int(val)


def run(cmd):
    env = dict(os.environ, NO_COLOR="1", TERM="dumb", HOME="/nonexistent-etph-home")
    return subprocess.run(cmd, capture_output=True, text=True, env=env, timeout=60, stdin=subprocess.DEVNULL)


def walk(node, out, prefix=""):
    path = (prefix + " " + node["name"]).strip() if prefix or node["path"] else ""
    for s in node["subcommands"]:
        if s["hidden"]:
            continue
        p = (path + " " + s["name"]).strip()
        out.append((p, s))
        walk(s, out, path)


def generated_from(tree):
    cmds, flags, short = [], [], {}
    nodes = []
    walk(tree, nodes)
    for a in tree["args"]:
        if a["long"]:
            flags.append(f"--{a['long']}")
    for path, n in nodes:
        cmds.append(path)
        short[path] = {}
        for a in n["args"]:
            if a["long"]:
                flags.append(f"{path} --{a['long']}")
            if a["positional"]:
                flags.append(f"{path} <{a['id']}>")
    settings = [f"{s['key']}={s['default']}" for s in tree["settings"]]
    return {
        "commands": sorted(cmds),
        "flags": sorted(flags),
        "config_keys": sorted(tree["config_keys"]),
        "settings": settings,
    }


def fmt_list(name, items):
    out = f"{name} = [\n"
    for i in items:
        out += f"  {json.dumps(i)},\n"
    return out + "]\n"


GEN_BEGIN = "# BEGIN generated (check-parity.py --update writes this part; do not edit by hand)\n"
GEN_END = "# END generated\n"


def render_generated(g):
    s = GEN_BEGIN + "[generated]\n"
    for k in ("commands", "flags", "config_keys", "settings"):
        s += fmt_list(k, g[k])
    return s + GEN_END


def load_tsv(path, cols):
    rows = []
    if not os.path.exists(path):
        return rows
    for n, line in enumerate(open(path, encoding="utf-8"), 1):
        if not line.strip() or line.startswith("#"):
            continue
        f = line.rstrip("\n").split("\t")
        rows.append((n, f))
    return rows


def check(root, binary, selftest_extra_flag=None, update=False):
    os.chdir(root)
    problems = []
    today = datetime.date.today()

    r = run([binary, "--dump-commands"])
    if r.returncode != 0:
        print("etphonehome --dump-commands failed:", r.stderr[:300])
        sys.exit(1)
    tree = json.loads(r.stdout)
    if selftest_extra_flag:  # the red test: one flag added alone, nothing else changed
        cmd, flag = selftest_extra_flag
        for s in tree["subcommands"]:
            if s["name"] == cmd:
                s["args"].append({"id": flag, "long": flag, "short": None, "aliases": [], "positional": False,
                                  "required": False, "global": False, "env": None, "default": [], "values": [], "help": ""})
    gen = generated_from(tree)

    text = open("ci/parity.toml", encoding="utf-8").read()
    if update:
        new_text = re.sub(re.escape(GEN_BEGIN) + ".*?" + re.escape(GEN_END), lambda m: render_generated(gen), text, flags=re.S)
        open("ci/parity.toml", "w", encoding="utf-8").write(new_text)
        n = len(load_tsv("ci/parity-gaps.tsv", 6))
        open("ci/parity-ratchet.txt", "w").write(f"{n}\n")
        print(f"updated ci/parity.toml [generated] and ci/parity-ratchet.txt ({n})")
        text = new_text
    toml = parse_toml(text)
    have = toml.get("generated", {})

    # --- exceptions
    exc = {}
    for n, f in load_tsv("ci/parity-exceptions.tsv", 3):
        if len(f) != 3 or not all(x.strip() for x in f):
            problems.append(f"ci/parity-exceptions.tsv:{n}: need feature<TAB>reason<TAB>re-look date (YYYY-MM-DD), all three filled")
            continue
        feat, reason, date = [x.strip() for x in f]
        try:
            d = datetime.date.fromisoformat(date)
        except ValueError:
            problems.append(f"ci/parity-exceptions.tsv:{n}: '{date}' is not YYYY-MM-DD")
            continue
        if d < today:
            problems.append(f"ci/parity-exceptions.tsv:{n}: {feat}: re-look date {date} is past: look again, then move it (at most 180 days ahead)")
        elif d > today + datetime.timedelta(days=180):
            problems.append(f"ci/parity-exceptions.tsv:{n}: {feat}: re-look date {date} is more than 180 days ahead")
        exc[feat] = n
    used_exc = set()

    # --- generated part equals the program
    for key in ("commands", "flags", "config_keys", "settings"):
        a, b = set(have.get(key, [])), set(gen[key])
        for x in sorted(b - a):
            problems.append(f"{key[:-1] if key != 'settings' else 'setting'} appeared without a change in ci/parity.toml: {x}  (run check-parity.py --update, then map it in a [[feature]] row)")
        for x in sorted(a - b):
            problems.append(f"{key[:-1] if key != 'settings' else 'setting'} disappeared without a change in ci/parity.toml: {x}")

    # --- every generated item is claimed by a feature row; every claim exists
    features = toml.get("feature", [])
    ids = [f["id"] for f in features]
    for i in set(ids):
        if ids.count(i) > 1:
            problems.append(f"feature id '{i}' is used twice")
    claimed = {}
    for f in features:
        for item in f.get("cli", []):
            claimed.setdefault(item, []).append(f["id"])
    universe = set(gen["commands"]) | set(gen["flags"]) | set(gen["config_keys"])
    for item in sorted(universe):
        if item not in claimed and f"cli:{item}" not in exc:
            problems.append(f"nothing in ci/parity.toml claims '{item}': add it to a [[feature]] cli list, or give it a row in ci/parity-exceptions.tsv (cli:{item})")
        if f"cli:{item}" in exc:
            used_exc.add(f"cli:{item}")
    for item, fs in claimed.items():
        if item not in universe:
            problems.append(f"feature {fs[0]} names '{item}', which the program does not have (renamed or removed?)")
    for e in exc:
        if e.startswith("cli:") and e not in used_exc:
            problems.append(f"ci/parity-exceptions.tsv: {e} is not needed any more: remove the row")

    # --- sides and gaps
    sides = ("gui", "tray", "luci", "android")
    gaps = {}
    for n, f in load_tsv("ci/parity-gaps.tsv", 6):
        if len(f) != 6 or not all(x.strip() for x in f) or f[3] not in ("H", "M", "L"):
            problems.append(f"ci/parity-gaps.tsv:{n}: need feature, side_present, side_missing, priority (H|M|L), route_or_command, reason")
            continue
        gaps[f[0]] = (n, f)
    gap_rows = len(gaps)
    by_id = {f["id"]: f for f in features}
    for f in features:
        for s in sides:
            v = f.get(s, "")
            if v == "":
                problems.append(f"feature {f['id']}: '{s}' is empty (use a place, 'n/a' or '-')")
            if v == "-":
                g = gaps.get(f["id"])
                if (not g or s not in g[1][2].lower()) and f"gap:{f['id']}:{s}" not in exc:
                    problems.append(f"feature {f['id']} is missing on {s} and has no row in ci/parity-gaps.tsv naming '{s}'")
                if f"gap:{f['id']}:{s}" in exc:
                    used_exc.add(f"gap:{f['id']}:{s}")
    for fid, (n, row) in gaps.items():
        f = by_id.get(fid)
        if not f:
            problems.append(f"ci/parity-gaps.tsv:{n}: no feature '{fid}' in ci/parity.toml")
            continue
        for s in sides + ("cli",):
            if s in row[2].lower() and f.get(s, "x") != "-" and s != "cli":
                problems.append(f"ci/parity-gaps.tsv:{n}: {fid} is no longer missing on {s}: remove it from the row (and lower ci/parity-ratchet.txt)")
        if "cli" in row[2] and not f.get("cli_missing"):
            pass
    for e in exc:
        if e.startswith("gap:") and e not in used_exc:
            problems.append(f"ci/parity-exceptions.tsv: {e} is not needed any more: remove the row")

    # --- ratchet
    try:
        ratchet = int(open("ci/parity-ratchet.txt").read().split()[0])
    except (OSError, ValueError, IndexError):
        ratchet = None
        problems.append("ci/parity-ratchet.txt: missing or not a number")
    if ratchet is not None:
        if gap_rows > ratchet:
            problems.append(f"ci/parity-gaps.tsv has {gap_rows} rows, the ratchet allows {ratchet}: gaps may only go down")
        elif gap_rows < ratchet:
            problems.append(f"ci/parity-gaps.tsv has {gap_rows} rows, ci/parity-ratchet.txt still says {ratchet}: lower it (check-parity.py --update)")

    # --- defaults: command line (settings table and flags) versus feature rows versus UCI
    table = {s["key"]: s for s in tree["settings"]}
    flag_default = {}
    nodes = []
    walk(tree, nodes)
    for path, n in nodes:
        for a in n["args"]:
            if a["long"] and a["default"]:
                flag_default[f"{path} --{a['long']}"] = a["default"][0]
    for f in features:
        k = f.get("setting")
        if k:
            if k not in table:
                problems.append(f"feature {f['id']}: setting '{k}' is not in the settings table")
            elif f.get("default", "") != table[k]["default"]:
                problems.append(f"feature {f['id']}: default '{f.get('default')}' differs from the settings table ({table[k]['default']})")
            elif f.get("allowed", "") != table[k]["allowed"]:
                problems.append(f"feature {f['id']}: allowed values '{f.get('allowed')}' differ from the settings table ({table[k]['allowed']})")
    uci = {}
    for n, f in load_tsv("openwrt/uci-cli-map.tsv", 6):
        if len(f) == 6:
            uci[f[0]] = f
    for f in features:
        o = f.get("uci")
        if not o:
            continue
        if o not in uci:
            problems.append(f"feature {f['id']}: UCI option '{o}' is not in openwrt/uci-cli-map.tsv")
            continue
        row = uci[o]
        norm = lambda v: {"true": "1", "false": "0"}.get(v, v)
        if f.get("default", "") != "" and norm(f["default"]) != norm(row[2]) and f.get("uci_default") != row[2]:
            problems.append(f"feature {f['id']}: CLI/GUI default '{f['default']}' differs from the UCI default '{row[2]}' ({o}); set uci_default in the row only if they differ on purpose")
    for o, row in uci.items():
        flag = row[1]
        if flag in ("-", ""):
            continue
        if flag.startswith("--"):
            hits = [k for k in gen["flags"] if k.endswith(" " + flag) or k == flag]
            if not hits:
                problems.append(f"openwrt/uci-cli-map.tsv: UCI option '{o}' maps to {flag}, which no command has")
            else:
                for k in hits:
                    d = flag_default.get(k)
                    if d is not None and row[2] not in ("-", d) and {"1": "true", "0": "false"}.get(row[2]) != d:
                        problems.append(f"openwrt/uci-cli-map.tsv: UCI default '{row[2]}' of '{o}' differs from the default '{d}' of '{k}'")
        elif flag not in gen["commands"]:
            problems.append(f"openwrt/uci-cli-map.tsv: UCI option '{o}' maps to command '{flag}', which does not exist")

    # --- the commands of the last release still exist with all their flags
    old = [f for _, f in load_tsv("ci/old-commands.tsv", 1)]
    old_checked = 0
    cmd_nodes = {p: n for p, n in nodes}
    for (_, f) in load_tsv("ci/old-commands.tsv", 1):
        words = f[0].split()[1:]
        old_checked += 1
        # longest command prefix
        cmd = None
        for k in range(len(words), 0, -1):
            if " ".join(words[:k]) in cmd_nodes:
                cmd = " ".join(words[:k])
                break
        if not cmd:
            problems.append(f"old command no longer exists: {f[0]}")
            continue
        n = cmd_nodes[cmd]
        known = set()
        for a in n["args"] + tree["args"]:
            if a["long"]:
                known.add("--" + a["long"])
            if a["short"]:
                known.add("-" + a["short"])
            known |= {("--" + x if len(x) > 1 else "-" + x) for x in (a["aliases"] or [])}
        for w in words[len(cmd.split()):]:
            if w.startswith("-") and w not in known:
                problems.append(f"old flag no longer accepted: {f[0]}  ({w})")

    # --- README block
    readme_path = "desktop/README.md"
    if os.path.exists(readme_path):
        rd = open(readme_path, encoding="utf-8").read()
        m = re.search(r"<!-- BEGIN cli-help -->\n(.*?)<!-- END cli-help -->", rd, re.S)
        h = run([binary, "--help"]).stdout
        want = "```text\n" + h.rstrip("\n") + "\n```\n"
        if not m:
            problems.append(f"{readme_path}: no <!-- BEGIN cli-help --> ... <!-- END cli-help --> block")
        elif m.group(1) != want:
            if update:
                rd = rd[: m.start(1)] + want + rd[m.end(1):]
                open(readme_path, "w", encoding="utf-8").write(rd)
                print(f"updated the cli-help block of {readme_path}")
            else:
                problems.append(f"{readme_path}: the Command Line Options block differs from `etphonehome --help` (check-parity.py --update)")

    return problems, {"gaps": gap_rows, "ratchet": ratchet, "old_commands_checked": old_checked,
                      "features": len(features), "commands": len(gen["commands"]), "flags": len(gen["flags"])}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--etphonehome", required=True)
    ap.add_argument("--root", default=".")
    ap.add_argument("--update", action="store_true")
    ap.add_argument("--selftest", action="store_true")
    ap.add_argument("--json")
    a = ap.parse_args()
    binary = os.path.abspath(a.etphonehome)
    root = os.path.abspath(a.root)
    if a.selftest:
        # The red test: with the real program and the real files, add ONE flag alone (to the
        # dumped tree): the check must go red and must name it; then the same without it is green.
        base, _ = check(root, binary)
        red, _ = check(root, binary, selftest_extra_flag=("usb", "brand-new-flag"))
        named = [p for p in red if "brand-new-flag" in p]
        ok = not base and bool(red) and bool(named)
        print(json.dumps({"red_test_ok": ok, "clean_problems": len(base), "red_problems": len(red),
                          "first": named[:2]}))
        sys.exit(0 if ok else 1)
    problems, info = check(root, binary, update=a.update)
    for p in problems:
        print("PARITY:", p)
    print(json.dumps(info))
    if a.json:
        json.dump(dict(info, problems=len(problems)), open(a.json, "w"))
    sys.exit(1 if problems else 0)


if __name__ == "__main__":
    main()
