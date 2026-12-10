#!/usr/bin/env python3
"""The write verbs a fleet runs most, timed alone and under concurrent writers, with reads beside them.

    python3 -I measure/writes.py SERVER KEY PROJECT AREA [WRITERS] [ROUNDS] [READERS]

Seeds WRITERS tickets in AREA, then runs each ticket through one fleet cycle per round: claim,
job report, an appended note, the three landing steps, unclaim, wait and its removal, a fact
write, close and reopen. It runs the cycle first one verb at a time (solo), then with every
writer at once (storm) while READERS threads read /status, /next and /show beside them.
PGURL, when set, names the database as a superuser with pg_stat_statements loaded: each verb's
statements and database time are then read in the solo pass. PID, when set, names the server's
process, for its CPU time per verb. Only a clone is ever written to.
"""

import http.client
import json
import os
import statistics
import subprocess
import sys
import threading
import time
from urllib.parse import urlparse

SERVER, KEY, PROJECT, AREA = sys.argv[1:5]
WRITERS = int(sys.argv[5]) if len(sys.argv) > 5 else 20
ROUNDS = int(sys.argv[6]) if len(sys.argv) > 6 else 3
READERS = int(sys.argv[7]) if len(sys.argv) > 7 else 4
PGURL = os.environ.get("PGURL")
PID = os.environ.get("PID")
TICK = os.sysconf("SC_CLK_TCK")
U = urlparse(SERVER)

BODY = (
    "**Evidence.** The sync loop reads every row twice: `src/sync/loop.rs:120` loads the page and "
    "`src/sync/loop.rs:188` loads it again for the cursor. `src/store/rows.rs:44` holds the query. "
    "`tests/sync_loop.rs:12` covers the first read only.\n\n"
    "**Fix.** Read the page once in `src/sync/page.rs:30` and hand the cursor to the caller. "
    "Touches `src/sync/loop.rs`, `src/sync/page.rs`.\n\n"
    "**Failing case.** `tests/sync_loop.rs` counts the reads of one page and expects one.\n\n"
    + ("Context paragraph with words that the search index tokenises and weighs. " * 30)
)


class Client:
    def __init__(self):
        self.c = http.client.HTTPConnection(U.hostname, U.port, timeout=300)

    def call(self, method, path, body=None):
        data = json.dumps(body).encode() if body is not None else None
        headers = {"Authorization": f"Bearer {KEY}", "Content-Type": "application/json"}
        t0 = time.perf_counter()
        self.c.request(method, path, body=data, headers=headers)
        r = self.c.getresponse()
        raw = r.read()
        ms = (time.perf_counter() - t0) * 1000
        return r.status, raw, ms

    def do(self, verb, body):
        body = {"project": PROJECT, **body}
        st, raw, ms = self.call("POST", f"/do/{verb}", body)
        if st >= 400:
            raise RuntimeError(f"{verb} {body.get('id', '')}: {st} {raw[:300]!r}")
        return ms, len(raw)


def cycle(item, other, branch, n):
    """One fleet cycle on item, as (name, verb, body) steps."""
    b = {"branch": branch}
    return [
        ("claim", "start", {**b, "id": item, "runner": "claude", "job": f"job-{branch}",
                            "model": "m", "on": "host1", "role": "build"}),
        ("job-report", "job-report", {**b, "id": item, "start": "2026-12-10T00:00:00Z",
                                      "tokens_in": 1000, "tokens_out": 200}),
        ("edit-append", "edit", {**b, "id": item, "append": f"Round {n}: progress noted."}),
        ("land-queue", "land", {**b, "action": "queue", "ids": [item]}),
        ("land-gating", "land", {**b, "action": "gating", "ids": [item], "batch": f"b{n}",
                                 "base": "abc123"}),
        ("land-failed", "land", {**b, "action": "failed", "ids": [item], "log": "gate log"}),
        ("unclaim", "release", {**b, "id": item, "outcome": "ended", "note": "back"}),
        ("wait", "wait", {**b, "id": item, "on": other}),
        ("unwait", "dep", {**b, "id": item, "on": [other], "remove": True}),
        ("fact", "fact", {"key": "stall_after", "value": str(15 + n % 2)}),
        ("close", "close", {**b, "id": item, "resolution": f"sha{n}"}),
        ("reopen", "reopen", {**b, "id": item, "why": "measure again"}),
    ]


def psql(sql):
    return subprocess.run(["psql", PGURL, "-qAt", "-F", " ", "-c", sql],
                          capture_output=True, text=True, check=True).stdout.strip()


def cpu():
    with open(f"/proc/{PID}/stat") as f:
        s = f.read().rsplit(")", 1)[1].split()
    return int(s[11]) + int(s[12])


def pct(xs, p):
    xs = sorted(xs)
    return xs[min(len(xs) - 1, int(round(p / 100 * (len(xs) - 1))))]


def seed(c):
    ids, ms = [], []
    for i in range(WRITERS + 1):
        st, raw, t = c.call("POST", "/do/new", {
            "project": PROJECT, "key": "T", "title": f"Measured write path ticket {i}",
            "body": BODY, "area": AREA, "priority": "normal"})
        if st >= 400:
            raise RuntimeError(f"new: {st} {raw[:300]!r}")
        ids.append(json.loads(raw)["item"]["id"])
        ms.append(t)
    return ids[:-1], ids[-1], ms


def solo(c, items, other):
    rows = {}
    for n in range(ROUNDS):
        for k, item in enumerate(items[:4]):
            for name, verb, body in cycle(item, other, f"solo-{k}", n):
                if PGURL:
                    psql("SELECT pg_stat_statements_reset()")
                c0 = cpu() if PID else 0
                ms, size = c.do(verb, body)
                c1 = cpu() if PID else 0
                stmts = dbms = None
                if PGURL:
                    out = psql("SELECT sum(calls), round(sum(total_exec_time)::numeric, 2) "
                               "FROM pg_stat_statements WHERE query NOT ILIKE '%pg_stat_statements%'")
                    a, b = out.split()
                    stmts, dbms = int(a), float(b)
                rows.setdefault(name, []).append((ms, size, (c1 - c0) * 1000 / TICK, stmts, dbms))
    print(f"solo, one request at a time, {ROUNDS} rounds x 4 items")
    print(f"{'verb':<12} {'p50_ms':>7} {'max_ms':>7} {'cpu_ms':>7} {'stmts':>6} {'db_ms':>7} {'bytes':>7}")
    for name, rs in rows.items():
        w = [r[0] for r in rs]
        cp = statistics.mean(r[2] for r in rs)
        st = statistics.median(r[3] for r in rs) if PGURL else "-"
        db = round(statistics.median(r[4] for r in rs), 2) if PGURL else "-"
        print(f"{name:<12} {statistics.median(w):7.1f} {max(w):7.1f} {cp:7.1f} {st!s:>6} "
              f"{db!s:>7} {int(statistics.median(r[1] for r in rs)):>7}")


def reads(stop, lat):
    c = Client()
    paths = [f"/status?project={PROJECT}", f"/next?project={PROJECT}&n=8", None]
    k = 0
    while not stop.is_set():
        p = paths[k % 3] or f"/show/{lat['show_id']}?project={PROJECT}"
        st, raw, ms = c.call("GET", p)
        lat["reads"].setdefault(p.split("?")[0].split("/")[1], []).append(ms)
        k += 1


def storm(items, other):
    lat, errs = {}, []
    lock = threading.Lock()
    start = threading.Barrier(len(items) + 1)

    def writer(k, item):
        c = Client()
        start.wait()
        for n in range(ROUNDS):
            for name, verb, body in cycle(item, other, f"storm-{k}", 100 + n):
                try:
                    ms, _ = c.do(verb, body)
                except Exception as e:
                    with lock:
                        errs.append(str(e)[:200])
                    continue
                with lock:
                    lat.setdefault(name, []).append(ms)

    rl = {"reads": {}, "show_id": other}
    stop = threading.Event()
    rts = [threading.Thread(target=reads, args=(stop, rl)) for _ in range(READERS)]
    wts = [threading.Thread(target=writer, args=(k, it)) for k, it in enumerate(items)]
    for t in rts + wts:
        t.start()
    c0 = cpu() if PID else 0
    t0 = time.perf_counter()
    start.wait()
    for t in wts:
        t.join()
    wall = time.perf_counter() - t0
    c1 = cpu() if PID else 0
    stop.set()
    for t in rts:
        t.join()
    total = sum(len(v) for v in lat.values())
    print(f"\nstorm, {len(items)} writers x {ROUNDS} rounds, {READERS} readers beside them")
    print(f"writes {total} in {wall:.2f}s: {total / wall:.1f}/s, {wall * 1000 / max(total, 1):.1f} ms "
          f"of wall per write, server cpu {(c1 - c0) * 1000 / TICK / max(total, 1):.1f} ms per write")
    print(f"{'verb':<12} {'n':>4} {'p50_ms':>8} {'p95_ms':>8} {'max_ms':>8}")
    for name, xs in lat.items():
        print(f"{name:<12} {len(xs):>4} {pct(xs, 50):8.1f} {pct(xs, 95):8.1f} {max(xs):8.1f}")
    for name, xs in rl["reads"].items():
        print(f"read {name:<7} {len(xs):>4} {pct(xs, 50):8.1f} {pct(xs, 95):8.1f} {max(xs):8.1f}")
    if errs:
        print(f"{len(errs)} refused or failed, first: {errs[0]}")


def quiet_reads():
    rl = {"reads": {}, "show_id": None}
    c = Client()
    for p in [f"/status?project={PROJECT}", f"/next?project={PROJECT}&n=8"] * 10:
        st, raw, ms = c.call("GET", p)
        rl["reads"].setdefault(p.split("?")[0], []).append(ms)
    print("\nreads with no writers")
    for name, xs in rl["reads"].items():
        print(f"read {name:<7} {len(xs):>4} {pct(xs, 50):8.1f} {pct(xs, 95):8.1f} {max(xs):8.1f}")


def main():
    c = Client()
    items, other, new_ms = seed(c)
    print(f"seeded {len(items) + 1} tickets: new p50 {statistics.median(new_ms):.1f} ms, "
          f"max {max(new_ms):.1f} ms")
    solo(c, items, other)
    quiet_reads()
    storm(items, other)


if __name__ == "__main__":
    main()
