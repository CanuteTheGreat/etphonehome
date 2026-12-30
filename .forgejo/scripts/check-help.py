#!/usr/bin/env python3
"""Help standard for every ETPH program (cli, tun-pipe, etph-tray, the GUI, etph-luci).

Runs `--help` on the BUILT programs, recursively through the etphonehome command tree
(taken from `etphonehome --dump-commands`), and judges every entry:

  EMPTY      no one-line text
  NOGROUP    a command that is in no group of the command list
  NOEXAMPLE  a leaf (or a program) whose --help has no "Example"
  WIDTH      a line longer than 80 columns
  NOARGS     a command that needs arguments but, run with none, does not print its
             help and exit 2
  BADERR     a typo that gets no "did you mean" / "similar" hint
  COLOR      colour codes although NO_COLOR is set
  NOUNS      jargon in the one-line text (adb, tun, mdns, rfcomm, sysfs, netifd ...)
  COLLIDE    the same one-line text as another command

Writes the judged list (columns path,text,flags,bad = the audit's help-entries.csv) to
--csv and prints a JSON summary. An entry with flags is "bad" unless ci/parity-exceptions.tsv
has a row `help:<path>` (reason, re-look date) -- those are written as EXCUSED.

usage: check-help.py --etphonehome BIN [--tun-pipe BIN] [--tray BIN] [--gui BIN]
                     [--luci SCRIPT] [--csv FILE] [--exceptions FILE]
"""
import argparse
import csv
import datetime
import json
import os
import re
import subprocess
import sys

JARGON = re.compile(r"\b(adb|tun|tap|mdns|rfcomm|sysfs|netifd|usbfs|aoa|rpcd|ubus)\b", re.I)
WIDTH = 80


def run(cmd, extra_env=None, stdin_null=True):
    env = dict(os.environ, NO_COLOR="1", TERM="dumb", HOME="/nonexistent-etph-home")
    env.update(extra_env or {})
    env.pop("RUST_LOG", None)
    p = subprocess.run(cmd, capture_output=True, text=True, env=env, timeout=30,
                       stdin=subprocess.DEVNULL if stdin_null else None)
    return p.returncode, p.stdout, p.stderr


def load_exceptions(path, today):
    out, bad = {}, []
    if not path or not os.path.exists(path):
        return out, bad
    for n, line in enumerate(open(path, encoding="utf-8"), 1):
        if not line.strip() or line.startswith("#"):
            continue
        f = [x.strip() for x in line.rstrip("\n").split("\t")]
        if len(f) != 3:
            bad.append(f"{path}:{n}: expected feature<TAB>reason<TAB>re-look date")
            continue
        feat, reason, date = f
        try:
            d = datetime.date.fromisoformat(date)
        except ValueError:
            bad.append(f"{path}:{n}: '{date}' is not YYYY-MM-DD")
            continue
        if d < today:
            bad.append(f"{path}:{n}: {feat}: re-look date {date} is past")
        if d > today + datetime.timedelta(days=180):
            bad.append(f"{path}:{n}: {feat}: re-look date {date} is more than 180 days ahead")
        if not reason:
            bad.append(f"{path}:{n}: {feat}: no reason")
        out[feat] = (reason, date)
    return out, bad


def judge_text(help_text):
    flags = []
    if any(len(l) > WIDTH for l in help_text.splitlines()):
        flags.append("WIDTH")
    if "\x1b[" in help_text:
        flags.append("COLOR")
    return flags


def walk(node, out):
    out.append(node)
    for s in node["subcommands"]:
        if not s["hidden"]:
            walk(s, out)


def needs_args(node):
    req = [a for a in node["args"] if a["required"] and not a["global"]]
    return bool(req) or (node["subcommands"] and node["name"] not in ("etphonehome",) and
                         all(not s["hidden"] for s in node["subcommands"]) and node["path"] != "")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--etphonehome", required=True)
    ap.add_argument("--tun-pipe")
    ap.add_argument("--tray")
    ap.add_argument("--gui")
    ap.add_argument("--luci")
    ap.add_argument("--csv")
    ap.add_argument("--exceptions", default="ci/parity-exceptions.tsv")
    a = ap.parse_args()
    today = datetime.date.today()
    exc, problems = load_exceptions(a.exceptions, today)

    entries = []  # (path, text, flags)

    # ---- etphonehome
    bin_ = a.etphonehome
    rc, out, err = run([bin_, "--dump-commands"])
    if rc != 0:
        print("etphonehome --dump-commands failed:", err[:300])
        sys.exit(1)
    tree = json.loads(out)
    nodes = []
    walk(tree, nodes)
    abouts = {}
    for n in nodes:
        abouts.setdefault(n["about"], []).append(n["path"])
    for n in nodes:
        path = ("etphonehome " + n["path"]).strip()
        argv = [bin_] + n["path"].split()
        flags = []
        text = n["about"].split("\n")[0]
        if not text:
            flags.append("EMPTY")
        if JARGON.search(text):
            flags.append("NOUNS")
        if text and len(abouts.get(n["about"], [])) > 1:
            flags.append("COLLIDE")
        top = n["path"] and " " not in n["path"]
        if top and not n["group"]:
            flags.append("NOGROUP")
        rc, h, _ = run(argv + ["--help"])
        rc2, h2, _ = run(argv + ["--help"], {"CLICOLOR_FORCE": "1", "NO_COLOR": "1"})
        if rc != 0 or not h.strip():
            flags.append("EMPTY")
        flags += judge_text(h) + [f for f in judge_text(h2) if f not in flags and f == "COLOR"]
        leaf = not [s for s in n["subcommands"] if not s["hidden"]]
        if leaf and "Example" not in h:
            flags.append("NOEXAMPLE")
        if not n["path"]:
            # the command list must name every visible command inside a group
            for s in n["subcommands"]:
                if not s["hidden"] and s["name"] != "help" and s["name"] not in h:
                    flags.append("NOGROUP")
                    break
            rc, e, er = run([bin_, "usbb"])
            if "similar" not in er and "did you mean" not in er.lower():
                flags.append("BADERR")
        wants = [x for x in n["args"] if x["required"] and not x["global"]] or \
            (n["subcommands"] and n["path"] != "" and not leaf)
        if n["path"] == "" or wants:
            rc, o, e = run(argv)
            if not (rc == 2 and "Usage" in (o + e)):
                flags.append("NOARGS")
        for x in n["args"]:
            if x["values"] and not x["positional"] is False:
                pass
        if n["path"] == "ctl":
            rc, o, e = run(argv + ["statu"])
            if "status" not in e or "similar" not in e:
                flags.append("BADERR")
        entries.append((path, text, sorted(set(flags))))

    # ---- the other programs
    def simple(path, argv, expect_noargs_help, typo=None):
        flags = []
        rc, h, _ = run(argv + ["--help"])
        text = (h.strip().splitlines() or [""])[0]
        if rc != 0 or not text:
            flags.append("EMPTY")
        flags += judge_text(h)
        if "Example" not in h:
            flags.append("NOEXAMPLE")
        if JARGON.search(text):
            flags.append("NOUNS")
        rc, o, e = run(argv)
        if expect_noargs_help and not (rc == 2 and "Usage" in (o + e)):
            flags.append("NOARGS")
        if typo:
            rc, o, e = run(argv + [typo])
            if "similar" not in (o + e) and "did you mean" not in (o + e).lower():
                flags.append("BADERR")
        entries.append((path, text, sorted(set(flags))))

    if a.tun_pipe:
        simple("tun-pipe", [a.tun_pipe], True, "su-serv")
        for m in ("tun-pipe", "su-serve", "su-client"):
            simple(f"tun-pipe {m}", [a.tun_pipe, m], False)
    if a.tray:
        # the tray app starts without arguments; a typo is judged by the error hint
        simple("etph-tray", [a.tray], False, "--hlep")
    if a.gui:
        simple("etphonehome-gui", [a.gui], False, "--hlep")
    if a.luci:
        simple("etph-luci", ["sh", a.luci], True, "statuss")

    rows = []
    bad = 0
    for path, text, flags in entries:
        excused = f"help:{path}" in exc
        is_bad = bool(flags) and not excused
        bad += is_bad
        rows.append((path, text, " ".join(flags + (["EXCUSED"] if flags and excused else [])), int(is_bad)))
    if a.csv:
        with open(a.csv, "w", newline="", encoding="utf-8") as f:
            w = csv.writer(f)
            w.writerow(["path", "text", "flags", "bad"])
            w.writerows(rows)
    for r in rows:
        if r[3]:
            print(f"BAD  {r[0]}: {r[2]}   ({r[1][:60]})")
    for p in problems:
        print("EXCEPTIONS:", p)
    summary = {"help_entries": len(rows), "help_bad": bad}
    print(json.dumps(summary))
    sys.exit(1 if bad or problems else 0)


if __name__ == "__main__":
    main()
