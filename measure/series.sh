#!/bin/sh
# Execution time, rows and buffers of each progress and cadence series query, read from EXPLAIN ANALYZE.
#   PGURL    the database to read, a clone of the local copy set to the cluster planner values
#            (ALTER DATABASE ... SET jit = off, work_mem = '8MB', random_page_cost = 1.1)
#   PROJECT  OWNER/REPO
#   SINCE    the window's first stamp, e.g. 2025-12-10T00:00:00Z
#   BUCKET   13 for hours, 10 for days
#   RUNS     timings per query, 3 by default; the median is printed
#   SERIES   the queries by name, all by default
set -eu
RUNS=${RUNS:-3}
BUCKET=${BUCKET:-10}
ALL='closes closes_split claim_close done_close gate sendback depth waiting claimed slots'
SERIES=${SERIES:-$ALL}
p="'$PROJECT'"
s="'$SINCE'"
b=$BUCKET
unit=hour
[ "$b" = 10 ] && unit=day
sql_of() {
  case $1 in
    closes) echo "SELECT left(at, $b) AS t, kind, count(*) FROM events
      WHERE project = $p AND kind IN ('closed', 'dropped') AND at >= $s GROUP BY 1, 2" ;;
    closes_split) echo "SELECT left(e.at, $b) AS t, e.kind, i.release_id, i.area_id, count(*)
      FROM events e JOIN items i ON i.rid = e.rid
      WHERE e.project = $p AND e.kind IN ('closed', 'dropped') AND e.at >= $s GROUP BY 1, 2, 3, 4" ;;
    claim_close) echo "SELECT left(a.ended_at, $b) AS t, count(*),
        percentile_cont(0.5) WITHIN GROUP (ORDER BY extract(epoch FROM a.ended_at::timestamptz - a.started_at::timestamptz)),
        percentile_cont(0.9) WITHIN GROUP (ORDER BY extract(epoch FROM a.ended_at::timestamptz - a.started_at::timestamptz))
      FROM assignments a JOIN items i ON i.rid = a.rid
      WHERE i.project = $p AND a.kind = 'claim' AND a.outcome = 'landed' AND a.ended_at >= $s GROUP BY 1" ;;
    done_close) echo "SELECT left(a.ended_at, $b) AS t, count(*),
        percentile_cont(0.5) WITHIN GROUP (ORDER BY extract(epoch FROM a.ended_at::timestamptz - a.job_ended_at::timestamptz))
      FROM assignments a JOIN items i ON i.rid = a.rid
      WHERE i.project = $p AND a.kind = 'claim' AND a.outcome = 'landed' AND a.job_report LIKE 'DONE%'
        AND a.job_ended_at IS NOT NULL AND a.ended_at >= $s GROUP BY 1" ;;
    gate) echo "WITH s AS (
        SELECT rid, at, kind, data->>'batch' AS batch,
          lead(at) OVER (PARTITION BY rid ORDER BY at, seq) AS next_at
        FROM events WHERE project = $p AND rid IS NOT NULL
          AND kind IN ('land_gating', 'closed', 'released', 'land_failed', 'land_conflict')),
      g AS (
        SELECT batch, min(at) AS start, min(next_at) AS stop FROM s
        WHERE kind = 'land_gating' AND at >= $s GROUP BY batch)
      SELECT left(start, $b) AS t, count(*),
        percentile_cont(0.5) WITHIN GROUP (ORDER BY extract(epoch FROM stop::timestamptz - start::timestamptz))
      FROM g WHERE stop IS NOT NULL GROUP BY 1" ;;
    sendback) echo "SELECT left(a.ended_at, $b) AS t,
        count(*) FILTER (WHERE a.outcome = 'landed') AS landed,
        count(*) FILTER (WHERE a.outcome = 'gate') AS gate,
        count(*) FILTER (WHERE a.outcome IN ('failed', 'blocked', 'conflict', 'ended')) AS other
      FROM assignments a JOIN items i ON i.rid = a.rid
      WHERE i.project = $p AND a.kind = 'claim' AND a.ended_at >= $s GROUP BY 1" ;;
    depth) echo "WITH s AS (
        SELECT rid, max(at) AS at FROM events
        WHERE project = $p AND kind IN ('closed', 'dropped') AND rid IS NOT NULL GROUP BY rid),
      d AS (
        SELECT left(opened_at, $b) AS t, 1 AS n FROM items WHERE project = $p
        UNION ALL
        SELECT left(coalesce(s.at, i.updated_at), $b), -1 FROM items i LEFT JOIN s ON s.rid = i.rid
        WHERE i.project = $p AND i.state <> 'open'),
      c AS (SELECT t, sum(n) AS n FROM d GROUP BY t)
      SELECT t, sum(n) OVER (ORDER BY t) AS open FROM c" ;;
    waiting) echo "WITH s AS (
        SELECT rid, max(at) AS at FROM events
        WHERE project = $p AND kind IN ('closed', 'dropped') AND rid IS NOT NULL GROUP BY rid),
      w AS (
        SELECT d.rid, min(d.created_at) AS a,
          max(CASE WHEN o.state = 'open' THEN '9' ELSE coalesce(s.at, o.updated_at) END) AS b
        FROM dependencies d JOIN items i ON i.rid = d.rid JOIN items o ON o.rid = d.on_rid
          LEFT JOIN s ON s.rid = d.on_rid
        WHERE i.project = $p GROUP BY d.rid),
      x AS (SELECT left(a, $b) AS t, 1 AS n FROM w UNION ALL SELECT left(b, $b), -1 FROM w WHERE b <> '9'),
      y AS (SELECT t, sum(n) AS n FROM x GROUP BY t)
      SELECT t, sum(n) OVER (ORDER BY t) AS waiting FROM y" ;;
    claimed) echo "SELECT h, count(*) FROM (
        SELECT a.started_at::timestamptz AS s, coalesce(a.ended_at::timestamptz, now()) AS e
        FROM assignments a JOIN items i ON i.rid = a.rid
        WHERE i.project = $p AND a.kind = 'claim' AND coalesce(a.ended_at, '9') >= $s) j
      CROSS JOIN LATERAL generate_series(date_trunc('$unit', s), e, interval '1 $unit') AS h GROUP BY 1" ;;
    slots) echo "WITH j AS (
        SELECT a.machine, a.job_started_at::timestamptz AS s, a.job_ended_at::timestamptz AS e
        FROM assignments a JOIN items i ON i.rid = a.rid
        WHERE i.project = $p AND a.kind = 'claim' AND a.job_started_at IS NOT NULL
          AND coalesce(a.job_ended_at, a.ended_at) >= $s AND a.job_ended_at IS NOT NULL)
      SELECT h, machine, sum(extract(epoch FROM least(e, h + interval '1 hour') - greatest(s, h))) / 3600 AS busy
      FROM j CROSS JOIN LATERAL generate_series(date_trunc('hour', s), e, interval '1 hour') AS h
      GROUP BY 1, 2" ;;
  esac
}
printf '%-13s %9s %8s %9s\n' series exec_ms rows buffers
for q in $SERIES; do
  sql=$(sql_of "$q")
  times=''
  n=0
  while [ "$n" -lt "$RUNS" ]; do
    out=$(psql "$PGURL" -qAt -c "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) $sql" | python3 -c '
import json, sys
j = json.load(sys.stdin)[0]
p = j["Plan"]
b = p.get("Shared Hit Blocks", 0) + p.get("Shared Read Blocks", 0)
print(round(j["Execution Time"], 1), int(p["Actual Rows"]), b)')
    set -- $out
    times="$times $1"
    rows=$2
    bufs=$3
    n=$((n + 1))
  done
  med=$(echo "$times" | tr ' ' '\n' | sed '/^$/d' | sort -n | awk '{a[NR]=$1} END {print a[int((NR+1)/2)]}')
  printf '%-13s %9s %8s %9s\n' "$q" "$med" "$rows" "$bufs"
done
