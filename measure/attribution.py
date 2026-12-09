#!/usr/bin/env python3
# How often a failed gate run's log names the build that broke it: for each failed batch of two or
# more builds whose split found the builds that fail, the files each build changed (from its branch
# in REPO) are matched against the send-back log, by path and by file stem. Prints how often the
# named set is exactly the failing builds, holds them with innocents, or misses them.
#   usage: attribution.py DUMP_DIR SLUG REPO SINCE
import json
import os
import re
import subprocess
import sys
from collections import Counter, defaultdict

dump, slug, repo, since = sys.argv[1:5]
evs = sorted((json.loads(line) for line in open(f"{dump}/{slug}/events.jsonl")), key=lambda e: e["at"])
evs = [e for e in evs if e["at"] >= since]

batches = defaultdict(set)
branch_of = {}
for e in evs:
    d = e.get("data") or {}
    if e["kind"] == "land_gating" and d.get("batch"):
        batches[d["batch"]] |= set(d.get("members") or [])
        branch_of[e["item"]] = e["branch"]

landed = {}
for e in evs:
    if e["kind"] == "closed" and (e.get("data") or {}).get("gates") == "passed":
        landed[e["item"]] = (e.get("note") or "").split()[0] if e.get("note") else ""

notes = defaultdict(list)
for e in evs:
    d = e.get("data") or {}
    if e["kind"] == "released" and d.get("outcome") == "gate":
        notes[e["item"]].append((e["at"], e.get("note") or ""))

files_cache = {}


def changed(item):
    """The files a build changed: its landed commit, else its branch from where it left main."""
    branch = branch_of.get(item, "")
    if item in files_cache:
        return files_cache[item]
    out = set()
    sha = landed.get(item)
    if sha:
        r = subprocess.run(["git", "-C", repo, "show", "--name-only", "--format=", sha], capture_output=True, text=True)
        if r.returncode == 0:
            files_cache[item] = set(r.stdout.split())
            return files_cache[item]
    try:
        base = subprocess.run(["git", "-C", repo, "merge-base", "main", branch], capture_output=True, text=True, check=True).stdout.strip()
        names = subprocess.run(["git", "-C", repo, "diff", "--name-only", base, branch], capture_output=True, text=True, check=True).stdout.split()
        if len(names) <= 200:
            out = set(names)
    except subprocess.CalledProcessError:
        pass
    files_cache[item] = out
    return out


def named(note, files):
    text = "\n".join(line for line in note.split("\n") if not line.startswith("run-guards: skipped"))
    for f in files:
        stem = os.path.splitext(os.path.basename(f))[0]
        if f in text or (len(stem) >= 6 and re.search(r"\b" + re.escape(stem) + r"\b", text)):
            return True
    return False


tally = Counter()
for name, members in batches.items():
    if "." in name or len(members) < 2:
        continue
    lineage = set()
    for other, ms in batches.items():
        if other == name or other.startswith(name + "."):
            lineage |= ms
    failing = {m for m in members if any(at >= since for at, _ in notes.get(m, []))
               and any(o.startswith(name) for o in batches if m in batches[o])}
    failing = {m for m in failing if m in lineage}
    if not failing:
        continue
    files = {m: changed(m) for m in members}
    if any(not f for f in files.values()):
        tally["no branch"] += 1
        continue
    log = "\n".join(n for m in failing for _, n in notes[m][-1:])
    blamed = {m for m in members if named(log, files[m])}
    if blamed == failing:
        tally["exact"] += 1
    elif failing <= blamed:
        tally["culprit and innocents"] += 1
    elif blamed & failing:
        tally["part of the culprits"] += 1
    elif blamed:
        tally["innocents only"] += 1
    else:
        tally["nobody named"] += 1
total = sum(v for k, v in tally.items() if k != "no branch")
print(f"{slug} failed batches of 2+ since {since}: {total} judged, {tally['no branch']} without branches")
for k, v in tally.most_common():
    if k != "no branch":
        print(f"  {k:24s} {v:4d}  {100 * v / total:4.0f}%")
