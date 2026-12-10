#!/usr/bin/env python3
"""Reads the auto_explain slices explain-routes.sh wrote and lists, per route and per statement, the
time spent and each plan's sequential scans over many rows, sorts on disk, nested loops over large
sets, scans that discard most of what they read, and plans over the time limit.

    explain-report.py OUT [--ms 5] [--rows 2000]
"""

import argparse
import json
import re
import sys
from collections import defaultdict
from pathlib import Path

HEAD = re.compile(r"^\S+ \S+ \S+ \[\d+\] \S* ?LOG:  duration: ([\d.]+) ms  plan:$")


def entries(path):
    """Each logged plan in a slice as (ms, plan json)."""
    cur, ms = None, None
    for line in path.read_text(errors="replace").splitlines():
        m = HEAD.match(line)
        if m:
            if cur is not None:
                yield ms, "\n".join(cur)
            cur, ms = [], float(m.group(1))
        elif cur is not None and line.startswith("\t"):
            cur.append(line[1:])
        elif cur is not None:
            yield ms, "\n".join(cur)
            cur = None
    if cur is not None:
        yield ms, "\n".join(cur)


def shape(sql):
    """The statement with its literal lists and numbers folded, so repeats group together."""
    s = re.sub(r"\s+", " ", sql)
    s = re.sub(r"\$\d+(, \$\d+)+", "$n…", s)
    s = re.sub(r"\b\d+\b", "N", s)
    return s


def flags(node, rows_limit, out, loops=1):
    """The findings under one plan node."""
    kind = node.get("Node Type", "")
    rel = node.get("Relation Name") or node.get("Index Name") or ""
    n_loops = node.get("Actual Loops", 1) or 1
    rows = node.get("Actual Rows", 0) * n_loops
    removed = node.get("Rows Removed by Filter", 0) * n_loops
    removed += node.get("Rows Removed by Index Recheck", 0) * n_loops
    if kind == "Seq Scan" and rows + removed >= rows_limit:
        out.append(f"seq scan {rel} read {int(rows + removed)} kept {int(rows)} x{n_loops}")
    elif "Scan" in kind and removed >= rows_limit and removed > 4 * rows:
        out.append(f"{kind.lower()} {rel} discarded {int(removed)} kept {int(rows)}")
    if kind in ("Sort", "Incremental Sort") and node.get("Sort Space Type") == "Disk":
        out.append(f"sort on disk {node.get('Sort Space Used')}kB {node.get('Sort Key')}")
    if kind in ("Hash", "HashAggregate") and node.get("Temp Written Blocks", 0) > 0:
        out.append(f"{kind.lower()} spilled {node.get('Temp Written Blocks')} blocks")
    if kind == "Nested Loop":
        inner = [c for c in node.get("Plans", []) if c.get("Parent Relationship") == "Inner"]
        for c in inner:
            if (c.get("Actual Loops", 0) or 0) >= rows_limit:
                out.append(
                    f"nested loop {c.get('Actual Loops')} inner loops on "
                    f"{c.get('Relation Name') or c.get('Index Name') or c.get('Node Type')}"
                )
    for c in node.get("Plans", []):
        flags(c, rows_limit, out, loops * n_loops)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("out")
    ap.add_argument("--ms", type=float, default=5.0)
    ap.add_argument("--rows", type=int, default=2000)
    args = ap.parse_args()
    by_shape = defaultdict(lambda: {"calls": 0, "ms": 0.0, "max": 0.0, "routes": set(), "flags": set(), "hit": 0, "read": 0})
    print("route | statements | db ms | statements over limit | flagged")
    for path in sorted(Path(args.out).glob("*.log")):
        route = path.stem.split("-", 1)[1]
        count, total, slow, flagged = 0, 0.0, 0, 0
        for ms, text in entries(path):
            try:
                doc = json.loads(text)
            except json.JSONDecodeError:
                continue
            sql = doc.get("Query Text", "")
            if "pg_stat" in sql or sql.startswith(("BEGIN", "COMMIT", "SET ")):
                continue
            plan = doc.get("Plan", {})
            found = []
            flags(plan, args.rows, found)
            if ms >= args.ms:
                found.append(f"plan {ms:.1f} ms")
            count += 1
            total += ms
            slow += ms >= args.ms
            flagged += bool(found)
            s = by_shape[shape(sql)]
            s["calls"] += 1
            s["ms"] += ms
            s["max"] = max(s["max"], ms)
            s["routes"].add(route)
            s["flags"].update(f for f in found if not f.startswith("plan "))
            s["hit"] += plan.get("Shared Hit Blocks", 0)
            s["read"] += plan.get("Shared Read Blocks", 0)
        print(f"{route} | {count} | {total:.1f} | {slow} | {flagged}")
    print()
    print("statement shapes by total time, those flagged or over the limit")
    ranked = sorted(by_shape.items(), key=lambda kv: -kv[1]["ms"])
    for sql, s in ranked:
        if not s["flags"] and s["max"] < args.ms:
            continue
        print(f"\n{s['ms']:.1f} ms total, {s['calls']} calls, max {s['max']:.1f} ms, buffers hit {s['hit']} read {s['read']}")
        print(f"  routes: {', '.join(sorted(s['routes']))}")
        for f in sorted(s["flags"]):
            print(f"  - {f}")
        print(f"  sql: {sql[:600]}")


if __name__ == "__main__":
    sys.exit(main())
