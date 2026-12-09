#!/usr/bin/env python3
# Where landing time goes, from a docket-dump checkout: per project, closes per week, the time
# from a job's DONE to its item closing split into its stages, and the gate runs' batches.
#   usage: landing.py DUMP_DIR SLUG [SLUG ...]
# Make the dump with: docket-dump --repo DIR --once --full --no-push (DIR a fresh git init).
import json
import statistics as st
import sys
from collections import defaultdict
from datetime import datetime, timedelta


def at(s):
    return datetime.fromisoformat(s.replace("Z", "+00:00"))


def week(t):
    return (t - timedelta(days=t.weekday())).strftime("%Y-%m-%d")


def q(xs, p):
    if not xs:
        return float("nan")
    xs = sorted(xs)
    return xs[min(len(xs) - 1, int(p * len(xs)))]


def mins(xs):
    return f"n={len(xs):4d} p50={q(xs, .5):6.1f} p90={q(xs, .9):6.1f} mean={st.mean(xs) if xs else 0:6.1f}"


def load(path):
    evs = [json.loads(line) for line in open(path)]
    evs.sort(key=lambda e: e["at"])
    return evs


def project(dump, slug):
    evs = load(f"{dump}/{slug}/events.jsonl")
    by_item = defaultdict(list)
    for e in evs:
        if e.get("item"):
            by_item[e["item"]].append(e)

    print(f"\n######## {slug}")
    closes = defaultdict(int)
    gated = defaultdict(int)
    for e in evs:
        if e["kind"] == "closed" and e["at"] >= "2026-09-01":
            closes[week(at(e["at"]))] += 1
            if (e.get("data") or {}).get("gates") == "passed":
                gated[week(at(e["at"]))] += 1

    # One landing: a DONE report, then queue, gate, close or send-back, per item claim.
    stages = defaultdict(lambda: defaultdict(list))
    outcomes = defaultdict(lambda: defaultdict(int))
    for item, es in by_item.items():
        done = queued = gating = None
        for e in es:
            k, t = e["kind"], at(e["at"])
            d = e.get("data") or {}
            if k == "job_reported" and str(d.get("report", "")).startswith("DONE"):
                done, queued, gating = t, None, None
            elif k == "land_queued":
                queued = queued or t
            elif k == "land_gating":
                gating = t
            elif k == "closed" and done:
                w = week(done)
                s = stages[w]
                s["done_close"].append((t - done).total_seconds() / 60)
                if queued:
                    s["done_queue"].append((queued - done).total_seconds() / 60)
                if queued and gating:
                    s["queue_gate"].append((gating - queued).total_seconds() / 60)
                if gating:
                    s["gate_close"].append((t - gating).total_seconds() / 60)
                outcomes[w]["closed"] += 1
                done = queued = gating = None
            elif k == "released" and done and d.get("outcome") == "gate":
                outcomes[week(done)]["sent_back"] += 1
                if gating:
                    stages[week(done)]["gate_fail"].append((t - gating).total_seconds() / 60)
                done = queued = gating = None

    print("week        closes gated  builds sentback | DONE->close p50/p90 | DONE->queue p50 | queue->gate p50/p90 | gate->close p50/p90 | gate->fail p50")
    for w in sorted(set(closes) | set(stages)):
        s, o = stages[w], outcomes[w]
        print(
            f"{w}  {closes[w]:5d} {gated[w]:5d}  {o['closed']:6d} {o['sent_back']:8d} |"
            f" {q(s['done_close'], .5):7.1f} {q(s['done_close'], .9):7.1f} |"
            f" {q(s['done_queue'], .5):10.1f} |"
            f" {q(s['queue_gate'], .5):7.1f} {q(s['queue_gate'], .9):7.1f} |"
            f" {q(s['gate_close'], .5):7.1f} {q(s['gate_close'], .9):7.1f} |"
            f" {q(s['gate_fail'], .5):7.1f}"
        )

    # Gate runs: one lock per checkout runs them one at a time, so a run ends where the next one
    # starts, or at the last close or send-back of its members when the gate then went idle.
    runs = {}
    for e in evs:
        d = e.get("data") or {}
        if e["kind"] == "land_gating" and d.get("batch"):
            r = runs.setdefault(d["batch"], {"name": d["batch"], "start": at(e["at"]), "members": set(), "outcome": None, "back": 0, "ok": 0})
            r["members"] |= set(d.get("members") or [])
    last_run = {}
    order = sorted(runs.values(), key=lambda r: r["start"])
    for r in order:
        for m in r["members"]:
            last_run.setdefault(m, []).append(r)
    for e in evs:
        d = e.get("data") or {}
        gated = e["kind"] == "closed" and d.get("gates") == "passed"
        back = e["kind"] == "released" and d.get("outcome") == "gate"
        if not (gated or back):
            continue
        t = at(e["at"])
        cands = [r for r in last_run.get(e["item"], []) if r["start"] <= t]
        if cands:
            r = cands[-1]
            r["outcome"] = max(r["outcome"] or t, t)
            r["ok" if gated else "back"] += 1
    for i, r in enumerate(order):
        nxt = order[i + 1]["start"] if i + 1 < len(order) else None
        ends = [x for x in (nxt, r["outcome"]) if x]
        r["end"] = min(ends) if ends else None
        if r["end"] and (r["end"] - r["start"]).total_seconds() > 7200:
            r["end"] = r["start"] + timedelta(hours=2) if not r["outcome"] or r["outcome"] > r["start"] + timedelta(hours=2) else r["outcome"]
        r["failed"] = r["back"] > 0 or (nxt is not None and "." in order[i + 1]["name"] and order[i + 1]["name"].startswith(r["name"] + "."))

    per = defaultdict(list)
    for r in order:
        if r["end"]:
            per[week(r["start"])].append(r)
    print("\nweek        top-runs builds/top  top-failed%  bisect-runs | gate-h top-pass top-fail bisect | wall-min top p50 p90")
    for w in sorted(per):
        rs = per[w]
        top = [r for r in rs if "." not in r["name"]]
        sub = [r for r in rs if "." in r["name"]]
        h = lambda xs: sum((r["end"] - r["start"]).total_seconds() for r in xs) / 3600
        walls = [(r["end"] - r["start"]).total_seconds() / 60 for r in top]
        if not top:
            continue
        print(
            f"{w}  {len(top):7d} {st.mean(len(r['members']) for r in top):10.2f}"
            f"  {100 * sum(r['failed'] for r in top) / len(top):10.0f}  {len(sub):11d} |"
            f" {h([r for r in top if not r['failed']]):14.1f} {h([r for r in top if r['failed']]):8.1f} {h(sub):6.1f} |"
            f" {q(walls, .5):12.1f} {q(walls, .9):5.1f}"
        )
    return runs


if __name__ == "__main__":
    for slug in sys.argv[2:]:
        project(sys.argv[1], slug)
