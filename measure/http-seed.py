#!/usr/bin/env python3
"""Fill a scratch docket server with an invented project sized like a busy one, through the client.

    DOCKET=<a docket wrapper bound to the scratch project> python3 measure/http-seed.py [PLANS] [TICKETS]

The wrapper runs the built `docket` client against the scratch server, from a checkout bound to the
project, with the job environment removed. Plans default to 40 and tickets to 1200; bodies run about
1.2 kB, the length of a ticket with evidence, fix and failing case. About two thirds of the tickets are
closed, a few claimed, and each cites another, so the event and link tables grow as they do in use.
"""

import os
import random
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor

DOCKET = os.environ["DOCKET"]
PLANS = int(sys.argv[1]) if len(sys.argv) > 1 else 40
TICKETS = int(sys.argv[2]) if len(sys.argv) > 2 else 1200
AREAS = ["pruning", "irrigation", "harvest", "grafting", "storage", "pests"]
WORDS = (
    "row tree orchard ladder crate bin sprinkler valve frost bloom scion rootstock graft label "
    "picker tally sheet cold room humidity sensor drip line mulch canopy spur bud shoot trellis "
    "wire post windbreak hedge blossom thinning yield ledger season batch lot pallet forklift "
    "storage shed cider press juice sugar acidity firmness bruise sort grade pack ship"
).split()

rng = random.Random(7)


def run(*args, body=None):
    out = subprocess.run([DOCKET, *args], input=body, capture_output=True, text=True, check=False)
    if out.returncode != 0:
        print(" ".join(args[:3]), out.stderr.strip()[:200], file=sys.stderr)
    return out.stdout


def phrase(n):
    return " ".join(rng.choice(WORDS) for _ in range(n))


def body():
    para = lambda n: phrase(n).capitalize() + "."
    return (
        f"**Evidence.** `src/{rng.choice(WORDS)}/{rng.choice(WORDS)}.rs:{rng.randint(10, 900)}` "
        f"{para(40)} {para(30)}\n\n**Fix.** {para(45)} {para(25)}\n\n"
        f"**Failing case.** `{rng.choice(WORDS)}_{rng.choice(WORDS)}` {para(30)}\n\n"
        f"**Release.** current: {para(8)}"
    )


def new_id(out):
    return out.split()[0] if out.strip() else None


plans = []
for p in range(PLANS):
    area = AREAS[p % len(AREAS)]
    plans.append(new_id(run("new", "A", f"Plan the {phrase(4)}", "--area", area, "--release", "2.0.0" if p % 3 else "2.1.0",
                            "--body", "-", body=body())))


def ticket(n):
    kind = "B" if n % 5 == 0 else ("Q" if n % 23 == 0 else "T")
    plan = plans[n % len(plans)]
    tid = new_id(run("new", kind, f"Make the {phrase(6)}", "--parent", plan, "--body", "-", body=body()))
    if not tid:
        return
    run("rate", tid, rng.choice(["high", "medium", "low"]))
    run("priority", tid, rng.choice(["high", "normal", "normal", "low"]))
    if n % 3 != 0 and kind != "Q":
        run("start", tid, "--branch", f"work/{tid.lower()}")
        run("edit", tid, "--append", phrase(20))
        run("close", tid, f"{rng.getrandbits(40):010x}", "--branch", f"work/{tid.lower()}")
    elif n % 17 == 0:
        run("start", tid, "--branch", f"work/{tid.lower()}")
    return tid


with ThreadPoolExecutor(8) as pool:
    ids = [t for t in pool.map(ticket, range(1, TICKETS + 1)) if t]

with ThreadPoolExecutor(8) as pool:
    list(pool.map(lambda t: run("link", t, "related", rng.choice(ids)), ids[::2]))

print(f"{len(plans)} plans, {len(ids)} tickets")
