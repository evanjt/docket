#!/usr/bin/env python3
"""Replays a window of commits through the clients' change handling: how often a page left open reads again.

    docker exec docket-copy-pg psql -U postgres -d DB -tAF' ' -c \
      "select distinct at, project from events where at >= 'FROM' and at < 'TO' order by 1" \
      | python3 -I measure/change-cadence.py PROJECT [TUI_READ_S]

Each distinct (second, project) of the events is taken as one commit. The web page waits for one quiet
second and at most five after the first change, then reads again; the graph at most once a minute; the
rail's counts at most every three seconds on any change. The TUI reads once a second at most, a read
taking TUI_READ_S (1.74 by default, the largest project's page). Each is replayed twice: with every
commit taken as news to the page, and with only the page's own project's commits taken as news.
"""

import sys
from datetime import datetime

PAGE = sys.argv[1]
TUI_READ = float(sys.argv[2]) if len(sys.argv) > 2 else 1.74


def stamp(s):
    return datetime.strptime(s, "%Y-%m-%dT%H:%M:%SZ").timestamp()


commits = []
for line in sys.stdin:
    parts = line.split()
    if len(parts) == 2:
        commits.append((stamp(parts[0]), parts[1]))


def settled(times, quiet=1.0, ceiling=5.0):
    fires, q, c = [], None, None
    for t in times:
        due = min(x for x in (q, c) if x is not None) if q is not None else None
        while due is not None and due <= t:
            fires.append(due)
            q = c = None
            due = None
        q = t + quiet
        c = c if c is not None else t + ceiling
    if q is not None:
        fires.append(min(q, c))
    return fires


def paced(times, interval):
    fires, last, pending = [], -1e18, None
    for t in times:
        if pending is not None and pending <= t:
            fires.append(pending)
            last, pending = pending, None
        if pending is None:
            pending = max(t, last + interval)
    if pending is not None:
        fires.append(pending)
    return fires


def tui(times, settle=1.0, read=TUI_READ):
    reads, last, busy_until, moved = 0, -1e18, -1e18, False
    seconds = []
    i = 0
    t = times[0] if times else 0
    end = times[-1] + settle + read if times else 0
    while t <= end:
        while i < len(times) and times[i] <= t:
            moved = True
            i += 1
        if moved and t >= busy_until and t - last >= settle:
            reads += 1
            seconds.append(read)
            last, busy_until, moved = t, t + read, False
        t += 0.1
    return reads, sum(seconds)


span_days = (commits[-1][0] - commits[0][0]) / 86400 if commits else 1
print(f"page {PAGE}: {len(commits)} commits over {span_days:.2f} days, "
      f"{sum(1 for _, p in commits if p == PAGE)} of them the page's own")
for label, keep in (("every commit", lambda p: True), ("own project only", lambda p: p == PAGE)):
    times = [t for t, p in commits if keep(p)]
    web = settled(times)
    graph = paced(web, 60.0)
    counts = paced([t for t, _ in commits], 3.0)
    hours = {}
    for f in web:
        h = int(f // 3600)
        hours[h] = hours.get(h, 0) + 1
    busiest = max(hours.values()) if hours else 0
    reads, busy = tui(times)
    print(f"  {label}: web refreshes {len(web) / span_days:.0f}/day (busiest hour {busiest}), "
          f"graph {len(graph) / span_days:.0f}/day, rail counts {len(counts) / span_days:.0f}/day; "
          f"TUI reads {reads / span_days:.0f}/day, {busy / span_days / 3600:.1f} h of reading a day")
