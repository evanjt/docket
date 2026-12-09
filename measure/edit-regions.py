#!/usr/bin/env python3
"""Whether the files and lines a ticket cites predict which concurrent builds conflict.

Reads a docket dump (GET /dump?since=0, saved as JSON) and the git history a project lands on.
For every build that landed through `docket land`, it recovers the build's own change from its
land merge (the merge's second parent against the merge base), and the citations its item's body
held before the build's notes were appended. Then it reports:

  recall    the share of the files a build changed that its item cited, and the share of its
            changed hunks that fall on a cited line, near one, or inside the function holding one
  pairs     for every two builds in flight at once (claim to close overlapping), whether their
            citations shared a file, a function or a line window, against whether their changes
            conflict when merged onto the same base (git merge-tree, the pair alone)
  tests     how often the conflicting file of a pair is a test file, and whether both sides only
            added lines there, so that keeping both sides resolves it
  missed    for the conflicting pairs the cites did not flag, why, and the files they conflicted in,
            by class: source, test, derived (generated, lockfiles, locales, checksums), submodule
  observed  each conflict `docket land` recorded, against the builds that landed while that
            attempt ran and changed a file it names, and whether the cites shared a file with one
  gate      the gate's send-back rate for attempts that share a cited file with a build landed
            while they ran, against attempts that share none
  cost      the delay a hold at each granularity would have added over the same history, held
            until the earlier build landed or only while its job ran, against the conflicting pairs
            it would have serialised

Usage:
  measure/edit-regions.py DUMP PROJECT REPO [--strip PREFIX] [--out FILE] [--jobs N] [--scratch DIR]

  DUMP     the dump's JSON file
  PROJECT  the project's slug
  REPO     a git repository holding every sha the builds closed under; each build's land merge is
           read from the first-parent line below its own close sha, so a work branch rewritten
           since (a squash in place) still yields the builds it held
  PREFIX   a leading path the bodies cite that the checkout does not carry, such as `app/`

Git objects the pair merges write go to DIR/objects (default `.edit-regions-scratch`), with the
repository's own objects as an alternate, so the repository is never written to.
"""

import argparse
import bisect
import json
import os
import re
import subprocess
import sys
from collections import Counter, defaultdict
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime

EXTS = sorted(
    "rs ts tsx svelte sql R r json yaml yml toml js jsx md py kt java swift dart sh mjs".split(),
    key=len,
    reverse=True,
)
CITE = re.compile(
    r"`([A-Za-z0-9_./()-]+\.(?:%s))(?::([0-9]+)(?:\s*[-–]\s*([0-9]+))?[^`]*|[^A-Za-z0-9`][^`]*)?`"
    % "|".join(EXTS)
)
TEST_PATH = re.compile(r"(^|/)(tests?|__tests__|spec)(/|$)|\.test\.|\.spec\.|_test\.")
DERIVED = re.compile(
    r"generated|(^|/)docs/api/|checksums|\.lock$|-lock\.json$|(^|/)schema\.json$|\.snap$"
    r"|(^|/)i18n/locales/|(^|/)locales?/[^/]+\.json$"
)
NOTE = re.compile(r"^\*\*Note, (\d{4}-\d{2}-\d{2})\.\*\*", re.M)
ORIGINAL = re.compile(r"^#{1,3}\s+Original\b", re.M)
DEF = {
    "rs": re.compile(r"^\s*(pub(\([^)]*\))?\s+)?(const\s+)?(async\s+)?(unsafe\s+)?(extern\s+\"C\"\s+)?fn\s+\w+"),
    "js": re.compile(
        r"^\s*(export\s+)?(default\s+)?(async\s+)?function\b"
        r"|^\s*(export\s+)?(const|let)\s+\w+\s*(:[^=]+)?=\s*(async\s*)?(\([^)]*\)|\w+)\s*(:[^=]+)?=>"
        r"|^\s*(export\s+)?(const|let)\s+\w+\s*=\s*(async\s+)?function\b"
        r"|^\s*(it|test|describe)(\.\w+)?\("
        r"|^\s+(public\s+|private\s+|protected\s+|static\s+|async\s+)*\w+\s*\([^)]*\)\s*(:\s*[^{]+)?\{\s*$"
    ),
    "py": re.compile(r"^\s*(async\s+)?def\s+\w+|^\s*class\s+\w+"),
    "sh": re.compile(r"^\s*(function\s+)?\w+\s*\(\)\s*\{"),
    "sql": re.compile(r"^\s*(CREATE|ALTER|INSERT|UPDATE|DELETE)\b", re.I),
    "kt": re.compile(r"^\s*(private\s+|override\s+|internal\s+|public\s+|suspend\s+)*fun\s+\w+"),
    "swift": re.compile(r"^\s*(@\w+\s+)*(private\s+|public\s+|static\s+|override\s+)*func\s+\w+"),
}
LANG = {"rs": "rs", "ts": "js", "tsx": "js", "js": "js", "jsx": "js", "mjs": "js", "svelte": "js",
        "py": "py", "sh": "sh", "sql": "sql", "kt": "kt", "swift": "swift"}
WINDOWS = (10, 50)
GIT_ENV = dict(os.environ)


def git(repo, *args, ok=(0,)):
    p = subprocess.run(["git", "-C", repo, *args], capture_output=True, text=True, env=GIT_ENV,
                       errors="replace")
    if p.returncode not in ok:
        raise RuntimeError(f"git {' '.join(args)}: {p.stderr.strip()}")
    return p.returncode, p.stdout


def ts(s):
    return datetime.strptime(s, "%Y-%m-%dT%H:%M:%SZ").timestamp()


def data(e):
    v = e.get("data")
    if isinstance(v, str):
        try:
            return json.loads(v)
        except ValueError:
            return {}
    return v or {}


def body_at_claim(body, claim_day):
    """The body as the build read it: cut at an Original heading and at the first note dated on or
    after the day the build was claimed."""
    body = body or ""
    m = ORIGINAL.search(body)
    if m:
        body = body[: m.start()]
    for m in NOTE.finditer(body):
        if m.group(1) >= claim_day:
            return body[: m.start()]
    return body


def citations(body, strip):
    out = []
    for m in CITE.finditer(body):
        path = m.group(1)
        if strip and path.startswith(strip):
            path = path[len(strip):]
        lo = int(m.group(2)) if m.group(2) else None
        hi = int(m.group(3)) if m.group(3) else lo
        if lo is not None and hi < lo:
            hi = lo
        out.append((path, lo, hi))
    return out


def resolve(path, files):
    """The repository paths a cited path names: itself, or every file it is a suffix of."""
    if path in files:
        return [path]
    suffix = "/" + path.lstrip("./")
    return [f for f in files if f.endswith(suffix)]


def lang(path):
    return LANG.get(path.rsplit(".", 1)[-1])


class Repo:
    def __init__(self, path, scratch):
        self.path = path
        objects = git(path, "rev-parse", "--path-format=absolute", "--git-common-dir")[1].strip()
        os.makedirs(scratch, exist_ok=True)
        GIT_ENV["GIT_OBJECT_DIRECTORY"] = os.path.abspath(scratch)
        GIT_ENV["GIT_ALTERNATE_OBJECT_DIRECTORIES"] = os.path.join(objects, "objects")
        self._files = {}
        self._defs = {}

    def files(self, rev):
        if rev not in self._files:
            self._files[rev] = set(git(self.path, "ls-tree", "-r", "--name-only", rev)[1].split("\n")) - {""}
        return self._files[rev]

    def defs(self, rev, path):
        """The line numbers that open a function in the file at rev, sorted."""
        key = (rev, path)
        if key not in self._defs:
            pat = DEF.get(lang(path) or "")
            lines = []
            if pat:
                code, text = git(self.path, "show", f"{rev}:{path}", ok=(0, 128))
                if code == 0:
                    lines = [i + 1 for i, l in enumerate(text.split("\n")) if pat.match(l)]
            self._defs[key] = lines
        return self._defs[key]

    def function(self, rev, path, line):
        """The span of the function holding a line: from its opening line to the line before the
        next one opens. A file with no function found, or a line before the first, is one span of
        50 lines around the line."""
        d = self.defs(rev, path)
        i = bisect.bisect_right(d, line) - 1
        if not d or i < 0:
            return (max(1, line - 25), line + 25)
        end = d[i + 1] - 1 if i + 1 < len(d) else 10**9
        return (d[i], end)

    def change(self, base, tip):
        """{path: [(old_start, old_end, added, removed)]} for the change base..tip, with no context."""
        out = defaultdict(list)
        text = git(self.path, "diff", "-U0", "--no-color", "--no-renames", base, tip)[1]
        path = None
        for line in text.split("\n"):
            if line.startswith("+++ ") or line.startswith("--- "):
                name = line[4:]
                if name != "/dev/null":
                    path = name[2:]
                continue
            m = re.match(r"@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@", line)
            if m and path:
                start, count = int(m.group(1)), int(m.group(2) or 1)
                added = int(m.group(4) or 1)
                lo = start if count else start + 1
                hi = start + count - 1 if count else start
                out[path].append([lo, max(lo, hi), added, count])
        return dict(out)


def builds(dump, project):
    """Each build that landed through `docket land`: item, branch, claim and close times, the job's
    run, the sha it closed under and its place in its batch."""
    ev = [e for e in dump["events"] if e["project"] == project]
    by_branch = defaultdict(list)
    for e in ev:
        if e.get("branch"):
            by_branch[(e["item"], e["branch"])].append(e)
    out = []
    for e in ev:
        if e["kind"] != "closed" or data(e).get("gates") != "passed":
            continue
        own = by_branch.get((e["item"], e["branch"]), [])
        claim = [x for x in own if x["kind"] == "claimed" and x["at"] <= e["at"]]
        gating = [x for x in own if x["kind"] == "land_gating" and x["at"] <= e["at"]]
        if not claim or not gating:
            continue
        claimed = claim[-1]
        if data(claimed).get("role", "build") != "build":
            continue
        job = [data(x) for x in own if x["kind"] == "job_reported"]
        out.append({
            "item": e["item"], "branch": e["branch"], "sha": (e["note"] or "").split()[0],
            "claim": claimed["at"], "close": e["at"],
            "job_start": job[-1].get("start") if job else None,
            "job_end": job[-1].get("end") if job else None,
            "members": data(gating[-1]).get("members", []),
        })
    return out, ev


def map_merges(repo, rows):
    """Each build's land merge: the closes under one sha are that batch's members, merged in the
    order the gate run listed them, so the last N merges on the first-parent line below the sha
    are theirs, oldest first."""
    groups = defaultdict(list)
    for r in rows:
        groups[r["sha"]].append(r)
    mapped = []
    for sha, members in groups.items():
        members.sort(key=lambda r: r["members"].index(r["item"]) if r["item"] in r["members"] else 99)
        code, text = git(repo.path, "rev-list", "--first-parent", "--parents", "-n",
                         str(len(members) + 8), sha, ok=(0, 128))
        if code:
            continue
        commits = text.strip().split("\n")
        # The merges at the top of the line, allowing for a commit the gate made after them.
        top = []
        for l in commits:
            parts = l.split()
            if len(parts) == 3:
                top.append(parts)
                if len(top) == len(members):
                    break
            elif top:
                break
        if len(top) != len(members):
            continue
        for r, m in zip(members, reversed(top)):
            r["merge"], r["first"], r["tip"] = m
            mapped.append(r)
    for r in mapped:
        r["base"] = git(repo.path, "merge-base", r["first"], r["tip"])[1].strip()
    return mapped


def overlaps(a, b):
    return a[0] <= b[1] and b[0] <= a[1]


def regions(repo, r, cites):
    """The cited regions of a build at its base: {path: [(lo, hi, kind)]}, a cite with no line
    being the whole file."""
    files = repo.files(r["base"])
    out = defaultdict(list)
    for path, lo, hi in cites:
        for p in resolve(path, files) or ([path] if "/" in path else []):
            out[p].append((lo, hi))
    return dict(out)


def pair_conflict(repo, a, b):
    """Whether the two changes conflict when both are made on one base: A's change is carried onto
    B's base, then merged with B's. Falls back to carrying B onto A's base. None when neither
    change carries onto the other's base cleanly."""
    for x, y in ((a, b), (b, a)):
        code, out = git(repo.path, "merge-tree", "--write-tree", "--name-only", "--no-messages",
                        f"--merge-base={x['base']}", y["base"], x["tip"], ok=(0, 1))
        if code:
            continue
        tree = out.split("\n")[0].strip()
        carried = git(repo.path, "commit-tree", tree, "-p", y["base"], "-m", "carried")[1].strip()
        code, out = git(repo.path, "merge-tree", "--write-tree", "--name-only", "--no-messages",
                        f"--merge-base={y['base']}", carried, y["tip"], ok=(0, 1))
        lines = [l for l in out.split("\n")[1:] if l.strip()]
        return (code == 1, lines)
    return (None, [])


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("dump")
    ap.add_argument("project")
    ap.add_argument("repo")
    ap.add_argument("--strip", default="")
    ap.add_argument("--out", default=None)
    ap.add_argument("--jobs", type=int, default=16)
    ap.add_argument("--scratch", default=".edit-regions-scratch")
    args = ap.parse_args()

    dump = json.load(open(args.dump))
    items = {i["id"]: i for i in dump["items"] if i["project"] == args.project}
    repo = Repo(args.repo, os.path.join(args.scratch, "objects"))
    rows, ev = builds(dump, args.project)
    mapped = map_merges(repo, rows)
    print(f"{args.project}: {len(rows)} builds closed by a gate run, {len(mapped)} mapped to their land merge",
          file=sys.stderr)

    def prepare(r):
        body = body_at_claim(items.get(r["item"], {}).get("body"), r["claim"][:10])
        r["cites"] = citations(body, args.strip)
        r["regions"] = regions(repo, r, r["cites"])
        r["change"] = repo.change(r["base"], r["tip"])
        fn = defaultdict(list)
        for p, spans in r["regions"].items():
            for lo, hi in spans:
                if lo is None:
                    fn[p].append((1, 10**9))
                else:
                    a = repo.function(r["base"], p, lo)
                    b = repo.function(r["base"], p, hi)
                    fn[p].append((min(a[0], b[0]), max(a[1], b[1])))
        r["functions"] = dict(fn)
        return r

    with ThreadPoolExecutor(args.jobs) as pool:
        mapped = list(pool.map(prepare, mapped))
    mapped = [r for r in mapped if r["change"]]

    report = {"project": args.project, "builds_closed": len(rows), "builds_mapped": len(mapped)}

    # Recall of cites.
    with_cites = [r for r in mapped if r["regions"]]
    file_share, hunk = [], Counter()
    changed_total = cited_changed = 0
    for r in with_cites:
        changed = set(r["change"])
        hit = changed & set(r["regions"])
        file_share.append(len(hit) / len(changed))
        changed_total += len(changed)
        cited_changed += len(hit)
        for p, hunks in r["change"].items():
            spans = r["regions"].get(p)
            lined = [s for s in (spans or []) if s[0] is not None]
            for h in hunks:
                hunk["all"] += 1
                if spans is None:
                    continue
                hunk["in_cited_file"] += 1
                if not lined:
                    hunk["cited_file_no_line"] += 1
                    continue
                hunk["in_file_cited_with_line"] += 1
                if any(overlaps((lo, hi), h) for lo, hi in lined):
                    hunk["on_cited_line"] += 1
                for w in WINDOWS:
                    if any(overlaps((lo - w, hi + w), h) for lo, hi in lined):
                        hunk[f"within_{w}"] += 1
                if any(overlaps(f, h) for f in r["functions"][p] if f != (1, 10**9)):
                    hunk["in_cited_function"] += 1
    file_share.sort()
    report["recall"] = {
        "builds_with_cites": len(with_cites),
        "builds_without_cites": len(mapped) - len(with_cites),
        "files_changed": changed_total,
        "files_changed_and_cited": cited_changed,
        "file_recall_micro": round(cited_changed / max(1, changed_total), 3),
        "file_recall_median_build": round(file_share[len(file_share) // 2], 3) if file_share else None,
        "builds_citing_every_file": sum(1 for s in file_share if s == 1.0),
        "hunks": dict(hunk),
    }

    # Pairs in flight at once.
    mapped.sort(key=lambda r: r["claim"])
    pairs = []
    for i, a in enumerate(mapped):
        for b in mapped[i + 1:]:
            if b["claim"] >= a["close"]:
                break
            pairs.append((a, b))
    report["pairs_in_flight"] = len(pairs)

    def predicates(a, b):
        shared = set(a["regions"]) & set(b["regions"])
        out = {"file": bool(shared), "function": False}
        for w in WINDOWS:
            out[f"window_{w}"] = False
        for p in shared:
            fa, fb = a["functions"][p], b["functions"][p]
            if any(overlaps(x, y) for x in fa for y in fb):
                out["function"] = True
            sa = [(1, 10**9) if lo is None else (lo, hi) for lo, hi in a["regions"][p]]
            sb = [(1, 10**9) if lo is None else (lo, hi) for lo, hi in b["regions"][p]]
            for w in WINDOWS:
                if any(overlaps((x[0] - w, x[1] + w), (y[0] - w, y[1] + w)) for x in sa for y in sb):
                    out[f"window_{w}"] = True
        out["file_not_test"] = any(not TEST_PATH.search(p) for p in shared)
        out["changed_same_file"] = bool(set(a["change"]) & set(b["change"]))
        return out

    candidates = []
    for a, b in pairs:
        pr = predicates(a, b)
        candidates.append([a, b, pr, None, []])

    def judge(c):
        a, b, pr = c[0], c[1], c[2]
        if not pr["changed_same_file"]:
            c[3] = False
            return c
        c[3], c[4] = pair_conflict(repo, a, b)
        return c

    with ThreadPoolExecutor(args.jobs) as pool:
        candidates = list(pool.map(judge, candidates))

    judged = [c for c in candidates if c[3] is not None]
    conflicts = [c for c in judged if c[3]]
    table = {}
    for key in ["file", "file_not_test", "function"] + [f"window_{w}" for w in WINDOWS] + ["changed_same_file"]:
        tp = sum(1 for c in judged if c[2][key] and c[3])
        fp = sum(1 for c in judged if c[2][key] and not c[3])
        fn = sum(1 for c in judged if not c[2][key] and c[3])
        table[key] = {"flagged": tp + fp, "conflicting_flagged": tp, "conflicting_missed": fn,
                      "precision": round(tp / (tp + fp), 3) if tp + fp else None,
                      "recall": round(tp / (tp + fn), 3) if tp + fn else None}
    both_cite = [c for c in judged if c[0]["regions"] and c[1]["regions"]]
    report["overlap_vs_conflict"] = {
        "pairs_judged": len(judged),
        "pairs_undetermined": len(candidates) - len(judged),
        "pairs_conflicting": len(conflicts),
        "pairs_both_citing": len(both_cite),
        "conflicting_both_citing": sum(1 for c in both_cite if c[3]),
        "by_granularity": table,
    }

    # Test files in conflicting pairs.
    tests = Counter()
    examples = []
    for a, b, pr, conflict, files in conflicts:
        tests["pairs"] += 1
        tfiles = [f for f in files if TEST_PATH.search(f)]
        if files and len(tfiles) == len(files):
            tests["only_test_files"] += 1
        elif tfiles:
            tests["test_and_other_files"] += 1
        else:
            tests["no_test_file"] += 1
        for f in files:
            ha, hb = a["change"].get(f, []), b["change"].get(f, [])
            additions = all(h[3] == 0 for h in ha + hb)
            kind = "test" if TEST_PATH.search(f) else "code"
            tests[f"{kind}_file_conflicts"] += 1
            if additions:
                tests[f"{kind}_file_both_only_added"] += 1
        if len(examples) < 30:
            examples.append({"a": a["item"], "b": b["item"], "files": files, "pred": pr})
    only_add_pairs = 0
    for a, b, pr, conflict, files in judged:
        common = set(a["change"]) & set(b["change"])
        if common and all(TEST_PATH.search(f) for f in common) and all(
                h[3] == 0 for f in common for h in a["change"][f] + b["change"][f]):
            only_add_pairs += 1
            tests["append_only_test_pairs_conflicting"] += 1 if conflict else 0
    tests["append_only_test_pairs"] = only_add_pairs
    for a, b, pr, conflict, files in conflicts:
        if files and all(h[3] == 0 for f in files for h in a["change"].get(f, []) + b["change"].get(f, [])):
            tests["pairs_every_conflict_file_only_added"] += 1
            if all(TEST_PATH.search(f) for f in files):
                tests["pairs_only_test_files_only_added"] += 1
    report["tests"] = dict(tests)
    report["conflict_examples"] = examples

    # Observed land conflicts, for comparison with the pair merges.
    observed = [e for e in ev if e["kind"] == "land_conflict"]
    report["observed_land_conflicts"] = {"events": len(observed),
                                         "items": len({e["item"] for e in observed})}

    # Cost: hold a build's claim while an earlier build it overlaps with is in flight.
    def simulate(key, until):
        """Hold each build's start while an earlier build it is flagged with runs, in claim order.
        `until` is what a hold lasts: "land" holds from claim to close (a hold until the earlier
        build lands), "job" from the job's start to its end (a hold only while it is built)."""
        flagged = defaultdict(set)
        for c in candidates:
            if key and c[2][key]:
                flagged[id(c[1])].add(id(c[0]))
                flagged[id(c[0])].add(id(c[1]))
        def span(r):
            if until == "job" and r["job_start"] and r["job_end"]:
                return ts(r["job_start"]), ts(r["job_end"]) - ts(r["job_start"])
            return ts(r["claim"]), ts(r["close"]) - ts(r["claim"])
        start, end, delays, live = {}, {}, [], []
        for r in sorted(mapped, key=lambda r: span(r)[0]):
            s, d = span(r)
            t = s
            while True:
                block = [end[id(x)] for x in live if id(x) in flagged[id(r)] and start[id(x)] <= t < end[id(x)]]
                if not block:
                    break
                t = max(block)
            if t > s:
                delays.append(t - s)
            start[id(r)], end[id(r)] = t, t + d
            live.append(r)
        delays.sort()
        return {"builds_held": len(delays), "added_delay_hours": round(sum(delays) / 3600, 1),
                "median_delay_per_held_build_min": round(delays[len(delays) // 2] / 60, 1) if delays else 0}

    cost = {}
    in_flight = sorted(ts(r["close"]) - ts(r["claim"]) for r in mapped)
    runs = sorted(ts(r["job_end"]) - ts(r["job_start"]) for r in mapped if r["job_start"] and r["job_end"])
    for key in ["file", "function", "window_50", "window_10", "file_not_test", "changed_same_file"]:
        cost[key] = {
            "conflicting_pairs_serialised": sum(1 for c in conflicts if c[2][key]),
            "hold_until_landed": simulate(key, "land"),
            "hold_while_job_runs": simulate(key, "job"),
        }
    report["cost"] = cost
    report["median_claim_to_close_min"] = round(in_flight[len(in_flight) // 2] / 60, 1) if in_flight else None
    report["median_job_run_min"] = round(runs[len(runs) // 2] / 60, 1) if runs else None

    # What a conflict at landing cost: from the first conflict on an item to its close.
    closes = {r["item"]: ts(r["close"]) for r in mapped}
    waits = sorted(closes[e["item"]] - ts(e["at"]) for e in observed if e["item"] in closes
                   and closes[e["item"]] >= ts(e["at"]))
    report["observed_conflict_to_close_min"] = {
        "n": len(waits),
        "median": round(waits[len(waits) // 2] / 60, 1) if waits else None,
    }

    # Why the cites missed a conflicting pair: the files the pair conflicted in, and whether each
    # side had cited anything at all.
    missed = [c for c in conflicts if not c[2]["file"]]
    why = Counter()
    files = Counter()
    for a, b, pr, conflict, fs in missed:
        if not a["regions"] or not b["regions"]:
            why["a side cites no file"] += 1
        elif not any(f in a["regions"] or f in b["regions"] for f in fs):
            why["neither side cites a conflicting file"] += 1
        else:
            why["one side cites a conflicting file"] += 1
        for f in fs:
            files[f] += 1
    report["missed_conflicts"] = {"pairs": len(missed), "why": dict(why),
                                  "top_files": files.most_common(15)}
    classes = Counter()
    for c in conflicts:
        kinds = set()
        for f in c[4]:
            if TEST_PATH.search(f):
                kinds.add("test")
            elif DERIVED.search(f):
                kinds.add("derived")
            elif "." not in f.rsplit("/", 1)[-1]:
                kinds.add("submodule or extensionless")
            else:
                kinds.add("source")
        classes[" + ".join(sorted(kinds)) or "unknown"] += 1
    report["conflict_pair_file_classes"] = dict(classes.most_common())
    report["conflict_files_top"] = Counter(f for c in conflicts for f in c[4]).most_common(15)

    # File recall without test files.
    changed = cited = 0
    for r in with_cites:
        for p in r["change"]:
            if TEST_PATH.search(p):
                continue
            changed += 1
            cited += p in r["regions"]
    report["recall"]["file_recall_micro_not_tests"] = round(cited / max(1, changed), 3)

    # Observed land conflicts against the pairs: a build that landed between the conflicting
    # attempt's claim and its conflict, and changed a file the conflict names.
    by_item = {r["item"]: r for r in mapped}
    claims = defaultdict(list)
    for e in ev:
        if e["kind"] == "claimed" and e.get("branch"):
            claims[(e["item"], e["branch"])].append(e["at"])
    pair_set = {frozenset((c[0]["item"], c[1]["item"])): c for c in judged}
    seen = Counter()
    for e in observed:
        fs = data(e).get("files") or []
        since = min(claims.get((e["item"], e["branch"]), [e["at"]]))
        partners = [r for r in mapped if since <= r["close"] <= e["at"] and r["item"] != e["item"]
                    and set(fs) & set(r["change"])]
        seen["events"] += 1
        if not partners:
            seen["no landed partner changed a conflicting file"] += 1
            continue
        seen["a landed partner changed a conflicting file"] += 1
        flagged = False
        x = by_item.get(e["item"])
        if x:
            for y in partners:
                c = pair_set.get(frozenset((x["item"], y["item"])))
                if c and c[2]["file"]:
                    flagged = True
        if flagged:
            seen["cites shared a file with that partner"] += 1
    report["observed_land_conflicts"].update(dict(seen))

    # Gate send-backs: whether a build whose item shares a cited file with a build that landed
    # while it ran is sent back by the gate more often than one with no such neighbour.
    attempts = defaultdict(dict)
    for e in ev:
        if not e.get("branch") or not e.get("item"):
            continue
        a = attempts[(e["item"], e["branch"])]
        if e["kind"] == "claimed" and data(e).get("role", "build") == "build":
            a.setdefault("claim", e["at"])
        elif e["kind"] == "land_gating":
            a.setdefault("gate", e["at"])
        elif e["kind"] == "released" and data(e).get("outcome") == "gate":
            a["outcome"] = "sent back"
        elif e["kind"] == "closed" and data(e).get("gates") == "passed":
            a.setdefault("outcome", "landed")
    cite_files = {}
    for iid, it in items.items():
        cite_files[iid] = {p for p, lo, hi in citations(body_at_claim(it.get("body"), "9999"), args.strip)}
    closes_sorted = sorted(mapped, key=lambda r: r["close"])
    rate = defaultdict(Counter)
    for (iid, br), a in attempts.items():
        if "claim" not in a or "gate" not in a or "outcome" not in a:
            continue
        mine = cite_files.get(iid, set())
        near = [r for r in closes_sorted if a["claim"] <= r["close"] <= a["gate"] and r["item"] != iid]
        shared = any(mine & {p for p, lo, hi in r["cites"]} for r in near) if mine else False
        group = "shares a cited file with a build landed while it ran" if shared else "shares none"
        rate[group][a["outcome"]] += 1
    report["gate_sendbacks"] = {k: dict(v) | {"sendback_rate": round(v["sent back"] / max(1, sum(v.values())), 3)}
                                for k, v in rate.items()}

    text = json.dumps(report, indent=2, default=str)
    if args.out:
        open(args.out, "w").write(text)
    print(text)


if __name__ == "__main__":
    main()
