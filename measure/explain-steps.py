#!/usr/bin/env python3
"""Prints the steps explain-routes.sh runs for one project: every read as the web, CLI and TUI send
it, then the writes through the CLI and the lead's land and job-report posts. The items, plan,
labels and releases the steps name are picked from the database.

    explain-steps.py PGURL PROJECT > steps.txt
"""

import json
import subprocess
import sys
import urllib.parse as u


def one(url, sql, *args):
    out = subprocess.run(
        ["psql", url, "-X", "-At", "-F", "\t", "-v", "ON_ERROR_STOP=1"]
        + [a for i, v in enumerate(args) for a in ("-v", f"a{i}={v}")],
        input=sql, capture_output=True, text=True, check=True,
    ).stdout.strip()
    return out.splitlines()[0].split("\t") if out else [""]


def main():
    url, p = sys.argv[1], sys.argv[2]
    busy = one(url, "SELECT i.id, i.rid FROM events e JOIN items i USING (rid) WHERE i.project=:'a0' GROUP BY 1, 2 ORDER BY count(*) DESC LIMIT 1", p)
    plan = one(url, "SELECT p.id FROM items c JOIN items p ON p.rid=c.parent_rid WHERE p.project=:'a0' GROUP BY 1 ORDER BY count(*) DESC LIMIT 1", p)[0]
    plan2 = one(url, "SELECT id FROM items WHERE project=:'a0' AND type='plan' AND state='open' ORDER BY release_id IS NULL DESC, rid DESC LIMIT 1", p)[0]
    area = one(url, "SELECT name FROM areas WHERE project=:'a0' ORDER BY position LIMIT 1", p)[0]
    label = one(url, "SELECT l.name FROM labels l JOIN item_labels il ON il.label_id=l.id WHERE l.project=:'a0' GROUP BY 1 ORDER BY count(*) DESC LIMIT 1", p)[0]
    shipped = one(url, "SELECT name FROM releases WHERE project=:'a0' ORDER BY (SELECT count(*) FROM items WHERE release_id=releases.id) DESC LIMIT 1", p)
    current = one(url, "SELECT name FROM releases WHERE project=:'a0' AND shipped_at IS NULL ORDER BY position LIMIT 1", p)[0]
    questions = [one(url, f"SELECT id FROM items WHERE project=:'a0' AND type='question' AND state='open' ORDER BY rid OFFSET {n} LIMIT 1", p)[0] for n in (0, 1)]
    asked = one(url, "SELECT i.id FROM items i JOIN assignments a ON a.rid=i.rid AND a.ended_at IS NULL AND a.kind='ask' WHERE i.project=:'a0' AND i.type<>'question' LIMIT 1", p)[0]
    ready = [one(url, f"SELECT i.id FROM items i WHERE i.project=:'a0' AND i.state='open' AND i.type IN ('task','bug') AND NOT EXISTS (SELECT 1 FROM assignments a WHERE a.rid=i.rid AND a.ended_at IS NULL) AND NOT EXISTS (SELECT 1 FROM dependencies d JOIN items o ON o.rid=d.on_rid WHERE d.rid=i.rid AND o.state='open') ORDER BY i.rid DESC OFFSET {n} LIMIT 1", p)[0] for n in range(3)]
    path = one(url, "SELECT l.to_path FROM links l JOIN items i ON i.rid=l.rid WHERE i.project=:'a0' AND l.kind='cites_file' GROUP BY 1 ORDER BY count(*) DESC LIMIT 1", p)[0]
    word = one(url, "SELECT word FROM ts_stat($$SELECT s.doc FROM search s JOIN items i USING (rid) WHERE i.project='" + p.replace("'", "''") + "'$$) ORDER BY ndoc DESC OFFSET 40 LIMIT 1")[0]
    item, rid = busy

    def q(route, **kw):
        return route + "?" + u.urlencode(kw)

    def res(route, flt, sort, rng):
        return q(route, filter=json.dumps(flt), sort=json.dumps(sort), range=json.dumps(rng))

    kinds = ["opened", "reopened", "closed", "dropped", "claimed", "released", "claim_lost",
             "asked", "replied", "decided", "waited", "resumed"]
    reads = [
        ("whoami", "/whoami"), ("counts", "/counts"), ("projects", res("/projects", {}, ["slug", "ASC"], [0, 999])),
        ("status", q("/status", project=p)), ("summary", q("/summary", project=p)), ("check", q("/check", project=p)),
        ("graph", q("/graph", project=p)), ("next", q("/next", project=p, n=100)), ("next8", q("/next", project=p, n=8)),
        ("next-release", q("/next", project=p, n=100, current_release="true")), ("next-under", q("/next", project=p, n=100, under=plan)),
        ("halt", q("/next/halt", project=p)), ("stalls", q("/next/stalls", project=p)),
        ("metrics-releases", q("/metrics", project=p, scope="releases")), ("metrics-project", q("/metrics", project=p, scope="project", days=14)),
        ("metrics-project-365", q("/metrics", project=p, scope="project", days=365)), ("metrics-plan", q("/metrics", project=p, scope="plan", plan=plan)),
        ("releases", q("/releases", project=p, all="true")), ("areas", q("/areas", project=p)), ("labels", q("/labels", project=p)),
        ("changelog", q("/changelog", project=p, release=shipped[0])), ("todo", q("/todo", project=p)), ("todo-waiting", q("/todo/waiting", project=p)),
        ("wip", q("/wip", project=p)), ("open", q("/open", project=p)), ("waiting", q("/waiting", project=p)), ("questions", q("/questions", project=p)),
        ("research", q("/research", project=p)), ("derived", q("/derived", project=p)), ("done", q("/done", project=p, n=100)),
        ("done-release", q("/done", project=p, n=100, release=shipped[0])), ("dropped", q("/dropped", project=p, n=100)), ("groups", q("/groups", project=p)),
        ("under", q("/under", project=p, under=plan)), ("search", q("/search", project=p, q=word, n=200, state="any")),
        ("search-prefix", q("/search", project=p, q=word[:3], n=200, state="any")), ("similar", q(f"/similar/{item}", project=p)),
        ("held", q("/held", project=p)), ("shares", q("/shares", project=p)), ("log", q(f"/log/{item}", project=p)), ("deps", q(f"/deps/{item}", project=p)),
        ("context", q(f"/context/{item}", project=p)), ("files", q("/files", project=p, prefix=path)), ("citations", q("/citations", project=p)),
        ("open-bodies", q("/open_bodies", project=p)), ("audit", q("/audit", project=p, id=plan)), ("audit-area", q("/audit", project=p, area=area)),
        ("show", q(f"/show/{item}", project=p)), ("show-plan", q(f"/show/{plan}", project=p)), ("offers", q(f"/offers/{ready[0]}", project=p)),
        ("facts", q("/facts", project=p)), ("machines", "/machines"), ("lead", q("/lead", project=p)), ("private", q("/private", project=p)),
        ("publications", q("/publications", project=p)), ("dump", "/dump"),
        ("events-recent", res("/events", {"project": p, "kind": kinds}, ["seq", "DESC"], [0, 299])),
        ("events-all", res("/events", {"project": p}, ["seq", "DESC"], [0, 299])),
        ("events-since", res("/events", {"project": p, "kind": ["closed", "opened"], "at_gte": "2026-01-01"}, ["seq", "DESC"], [0, 999])),
        ("events-item", res("/events", {"rid": int(rid)}, ["seq", "ASC"], [0, 999])),
        ("items", res("/items", {"project": p}, ["rid", "ASC"], [0, 999])),
        ("links-from", res("/links", {"rid": list(range(1, 1000)), "kind": "cites_file"}, ["id", "ASC"], [0, 999])),
        ("links-to", res("/links", {"to_rid": list(range(1, 1000)), "kind": "origin"}, ["id", "ASC"], [0, 999])),
        ("assignments", res("/assignments", {"rid": int(rid)}, ["id", "ASC"], [0, 999])),
    ]
    work, other, third = ready
    post = lambda verb, body: f"{verb} {json.dumps({'project': p, 'branch': 'measure/one', **body}, separators=(',', ':'))}"
    writes = [
        ("cli-status", "status"), ("cli-list", "list"), ("cli-show", f"show {item}"),
        ("cli-new", f"new T measured-write --area {area} --release {current}"),
        ("cli-add", f"add measured-side-finding --area {area}"),
        ("cli-start", f"start {work} --branch measure/one"), ("cli-edit", f"edit {work} --append measured-note"),
        ("cli-priority", f"priority {work} high"), ("cli-rate", f"rate {work} medium"),
        ("cli-label", f"label add {work} {label}"), ("cli-link", f"link {work} related {third}"),
        ("cli-parent", f"parent {work} {plan2}"), ("cli-wait", f"wait {third} --on {work}"),
        ("cli-dep", f"dep add {other} {work}"), ("cli-resume", f"resume {third}"),
        ("cli-ask", f"ask {asked} measured-ask"), ("cli-reply", f"reply {asked} measured-reply"),
        ("cli-decide", f"decide {other} measured-choice --basis measured-basis"),
        ("cli-answer", f"answer {questions[1]} measured-answer"),
    ]
    posts = [
        ("post-job-report", post("job-report", {"id": work, "start": "2026-01-01T00:00:00Z", "exit": 0, "tokens_in": 10, "tokens_out": 10})),
        ("post-land-queue", post("land", {"action": "queue", "ids": [work]})),
        ("post-land-gating", post("land", {"action": "gating", "ids": [work], "batch": "b1", "base": "abc1234"})),
    ]
    after = [
        ("cli-close", f"close {work} abc1234 --branch measure/one"),
        ("cli-start2", f"start {other} --branch measure/two"),
        ("cli-release", f"unclaim {other} --outcome ended --branch measure/two"),
        ("cli-reopen", f"reopen {work} measured-reopen"), ("cli-drop", f"drop {third} measured-drop"),
        ("cli-fact", "skills set provision true"), ("cli-releases-add", "releases add 9.9.8"),
        ("cli-areas-add", "areas add measured-area"), ("cli-lead", "lead take --branch measure/lead"),
    ]
    print("# Reads as the clients send them, then the writes.")
    for name, route in reads:
        print(f"{name} get {route}")
    for name, args in writes:
        print(f"{name} cli {args}")
    for name, body in posts:
        print(f"{name} post {body}")
    for name, args in after:
        print(f"{name} cli {args}")


if __name__ == "__main__":
    main()
