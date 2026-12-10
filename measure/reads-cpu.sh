#!/bin/sh
# Server CPU, wall time, statements and database time of each read, one request at a time.
#   SERVER   the server's address, e.g. http://127.0.0.1:7878
#   PID      the server's process id, for its CPU time from /proc
#   KEY      a key the server accepts
#   PROJECT  OWNER/REPO
#   PGURL    the database the server reads, as a superuser, with pg_stat_statements loaded; optional
#   RUNS     requests per read, 5 by default; the first warms and is left out
#   ROUTES   the reads by name, all by default
set -eu
RUNS=${RUNS:-5}
TICK=$(getconf CLK_TCK)
ALL='status questions todo next wip summary graph check releases whole lead events'
ROUTES=${ROUTES:-$ALL}
EVENTS="/events?filter=%7B%22project%22%3A%22$PROJECT%22%7D&sort=%5B%22seq%22%2C%22DESC%22%5D&range=%5B0%2C299%5D"
path_of() {
  case $1 in
    status) echo "/status?project=$PROJECT" ;;
    questions) echo "/questions?project=$PROJECT" ;;
    todo) echo "/todo?project=$PROJECT" ;;
    next) echo "/next?project=$PROJECT&n=8" ;;
    wip) echo "/wip?project=$PROJECT" ;;
    summary) echo "/summary?project=$PROJECT" ;;
    graph) echo "/graph?project=$PROJECT" ;;
    check) echo "/check?project=$PROJECT" ;;
    releases) echo "/metrics?project=$PROJECT&scope=releases" ;;
    whole) echo "/metrics?project=$PROJECT&scope=project&days=14" ;;
    lead) echo "/lead?project=$PROJECT" ;;
    events) echo "$EVENTS" ;;
  esac
}
cpu() { awk '{print $14 + $15}' "/proc/$PID/stat"; }
printf '%-10s %8s %8s %8s %6s %8s\n' read cpu_ms wall_ms bytes stmts db_ms
for r in $ROUTES; do
  p=$(path_of "$r")
  curl -gs -o /dev/null -H "Authorization: Bearer $KEY" "$SERVER$p"
  if [ -n "${PGURL:-}" ]; then
    psql "$PGURL" -qAt -c "SELECT pg_stat_statements_reset()" >/dev/null
  fi
  c0=$(cpu)
  t0=$(date +%s%N)
  n=1
  bytes=0
  while [ "$n" -lt "$RUNS" ]; do
    bytes=$(curl -gs -o /dev/null -w '%{size_download}' -H "Authorization: Bearer $KEY" "$SERVER$p")
    n=$((n + 1))
  done
  t1=$(date +%s%N)
  c1=$(cpu)
  k=$((RUNS - 1))
  stmts=-
  dbms=-
  if [ -n "${PGURL:-}" ]; then
    set -- $(psql "$PGURL" -qAt -F ' ' -c "SELECT sum(calls), round(sum(total_exec_time)::numeric, 1) FROM pg_stat_statements WHERE query NOT ILIKE '%pg_stat_statements%' AND query NOT ILIKE '%BEGIN%' AND query NOT ILIKE '%COMMIT%'")
    stmts=$(($1 / k))
    dbms=$(echo "$2 / $k" | bc -l | xargs printf '%.1f')
  fi
  printf '%-10s %8s %8s %8s %6s %8s\n' "$r" \
    "$(( (c1 - c0) * 1000 / TICK / k ))" "$(( (t1 - t0) / 1000000 / k ))" "$bytes" "$stmts" "$dbms"
done
