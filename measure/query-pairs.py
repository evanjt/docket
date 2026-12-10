#!/usr/bin/env python3
"""Times each statement of a pairs file on a scratch database: the median of REPEAT runs after one
warm run, read from psql's \\timing, with the rows it returns.

A pairs file holds blocks headed `-- NAME`; each statement of a block is timed alone. Lines
starting `-- setup:` run once before the block's statements and `-- teardown:` once after, untimed.

    query-pairs.py PGURL PAIRS [REPEAT] [NAME=VALUE ...]

Each NAME=VALUE sets a psql variable the pairs file reads as :NAME or :'NAME'.
"""

import re
import statistics
import subprocess
import sys


VARS = []


def psql(url, text, *flags):
    return subprocess.run(
        ["psql", url, "-X", "-q", "-v", "ON_ERROR_STOP=1", *flags, *VARS],
        input=text, capture_output=True, text=True, check=True,
    ).stdout


def timed(url, stmt, repeat):
    script = "\\timing on\n\\o /dev/null\n" + (stmt + ";\n") * (repeat + 1)
    out = psql(url, script)
    times = [float(t) for t in re.findall(r"Time: ([\d.]+) ms", out)][1:]
    rows = "-"
    if stmt.lstrip().upper().startswith(("SELECT", "WITH")):
        rows = psql(url, f"SELECT count(*) FROM ({stmt}) t;", "-At").strip()
    return statistics.median(times), min(times), rows


def main():
    url, path = sys.argv[1], sys.argv[2]
    repeat = int(sys.argv[3]) if len(sys.argv) > 3 else 5
    for pair in sys.argv[4:]:
        VARS.extend(["-v", pair])
    blocks = re.split(r"^-- (?!setup:|teardown:)(.+)$", open(path).read(), flags=re.M)[1:]
    for name, body in zip(blocks[::2], blocks[1::2]):
        setup = [l[len("-- setup:"):] for l in body.splitlines() if l.startswith("-- setup:")]
        teardown = [l[len("-- teardown:"):] for l in body.splitlines() if l.startswith("-- teardown:")]
        stmts = [s.strip() for s in re.sub(r"^--.*$", "", body, flags=re.M).split(";") if s.strip()]
        if setup:
            psql(url, "\n".join(setup))
        for i, stmt in enumerate(stmts):
            med, low, rows = timed(url, stmt, repeat)
            print(f"{name} [{i + 1}] median {med:.2f} ms, min {low:.2f} ms, rows {rows}")
        if teardown:
            psql(url, "\n".join(teardown))


if __name__ == "__main__":
    main()
