#!/usr/bin/env python3
"""Fills an invented project on a test server to the shape of a large one, for request counts.

    SERVER=http://127.0.0.1:PORT KEY=owner-key PROJECT=acme/orchard python3 -I measure/seed-requests.py

The project must exist with a release 1.0.0 and an area `pruning`. It gets PLANS plans of EACH
tickets apiece (150 and 66 by default, about ten thousand items), every one with a body of BODY
bytes; all but OPEN of them closed, a related link for every fifth ticket, and a wait between
neighbouring open tickets. The words are invented and say nothing.
"""

import json
import os
import urllib.request
from concurrent.futures import ThreadPoolExecutor

SERVER, KEY, PROJECT = os.environ["SERVER"], os.environ["KEY"], os.environ["PROJECT"]
PLANS = int(os.environ.get("PLANS", 150))
EACH = int(os.environ.get("EACH", 66))
OPEN = int(os.environ.get("OPEN", 190))
BODY = int(os.environ.get("BODY", 1500))
FILLER = ("Prune the lower limbs before the sap rises and mark each cut. " * 40)[:BODY]


def do(verb, **fields):
    fields["project"] = PROJECT
    fields.setdefault("branch", "main")
    req = urllib.request.Request(
        f"{SERVER}/do/{verb}",
        data=json.dumps(fields).encode(),
        headers={"Authorization": f"Bearer {KEY}", "content-type": "application/json"},
    )
    try:
        with urllib.request.urlopen(req) as r:
            return json.loads(r.read() or b"null")
    except urllib.error.HTTPError as e:
        raise SystemExit(f"{verb} {fields.get('id', '')}: {e.code} {e.read()[:200]!r}")


def new(key, title, **more):
    got = do("new", key=key, title=title, body=FILLER, release="1.0.0", **more)
    return got["item"]["id"]


pool = ThreadPoolExecutor(8)
plans = list(pool.map(lambda n: new("A", f"Orchard row {n}", area="pruning"), range(PLANS)))
tickets = list(
    pool.map(
        lambda pn: new("T", f"Tend tree {pn[1]} of {pn[0]}", parent=pn[0]),
        [(p, n) for p in plans for n in range(EACH)],
    )
)
list(pool.map(lambda i: do("link", a=[tickets[i]], kind="related", b=tickets[i - 1]),
              range(5, len(tickets), 5)))
open_tail = set(tickets[-OPEN:])
closing = [t for t in tickets if t not in open_tail]
list(pool.map(lambda t: do("close", id=t, resolution="tended"), closing))
open_plans = {tickets.index(t) // EACH for t in open_tail}
list(pool.map(lambda i: do("close", id=plans[i], resolution="row tended"),
              [i for i in range(PLANS) if i not in open_plans]))
tail = sorted(open_tail, key=tickets.index)
list(pool.map(lambda i: do("wait", id=tail[i], on=tail[i - 1]), range(1, len(tail), 3)))
print(f"{len(plans)} plans, {len(tickets)} tickets, {len(open_tail)} open")
