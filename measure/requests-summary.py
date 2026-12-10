#!/usr/bin/env python3
"""Sums one command's lines of the logging proxy's log (measure/requests.py).

    python3 -I measure/requests-summary.py LOG NAME [--each]

Prints the requests, the connections they came on, the rounds (requests that waited on the one
before: a request overlapping another is one round with it), the bytes up and down, and the
server's time summed. With --each, every request on a line of its own.
"""

import json
import sys
import urllib.parse

log, name = sys.argv[1], sys.argv[2]
rows = [json.loads(line) for line in open(log) if line.strip()]
rows.sort(key=lambda r: r["start"])
rounds, end = 0, -1.0
for r in rows:
    if r["start"] >= end:
        rounds += 1
        end = r["end"]
    else:
        end = max(end, r["end"])
ports = {r["port"] for r in rows}
down = sum(r["down"] for r in rows)
up = sum(r["up"] for r in rows)
served = sum(r["served_ms"] for r in rows)
print(f"{name:<28} {len(rows):>4} req {len(ports):>3} conn {rounds:>4} rounds "
      f"{down:>10} B down {up:>7} B up {served:>9.1f} ms served")
if "--each" in sys.argv:
    for r in rows:
        path = urllib.parse.unquote(r["path"])
        print(f"    {r['start']:>9.3f} {r['method']:<4} {r['status']} {r['down']:>9} B "
              f"{r['served_ms']:>8.1f} ms  {path[:150]}")
