#!/bin/sh
# Each read's median wall time over REPEAT requests, with the statements it issues, their execution
# time in the database and the server's CPU time, per request. The database must load
# pg_stat_statements and have no other client.
#   PGURL    the database the server reads, as a superuser
#   SERVER   the server's address, e.g. http://127.0.0.1:7878
#   KEY      a key the server accepts
#   PID      the server's process id, for its CPU time
#   STEPS    the steps file of explain-routes.sh; only its get lines are read
#   REPEAT   requests per read, 5 by default
set -eu
REPEAT=${REPEAT:-5}
tick=$(getconf CLK_TCK)
cpu() { awk -v t="$tick" '{ print ($14 + $15) * 1000 / t }' "/proc/$PID/stat"; }
printf '%-22s %9s %9s %11s %9s %11s\n' read median_ms bytes statements db_ms server_cpu_ms
grep -E '^[^#][^ ]* get ' "$STEPS" | while read -r name _ path; do
  curl -gs -o /dev/null -H "Authorization: Bearer $KEY" "$SERVER$path"
  psql "$PGURL" -qAt -c "SELECT pg_stat_statements_reset()" >/dev/null
  c0=$(cpu)
  times=""
  i=0
  while [ "$i" -lt "$REPEAT" ]; do
    out=$(curl -gs -o /dev/null -w '%{time_total} %{size_download}' -H "Authorization: Bearer $KEY" "$SERVER$path")
    times="$times ${out%% *}"
    bytes=${out#* }
    i=$((i + 1))
  done
  c1=$(cpu)
  stats=$(psql "$PGURL" -qAt -F ' ' -c "SELECT coalesce(sum(calls), 0), round(coalesce(sum(total_exec_time), 0)::numeric, 1)
    FROM pg_stat_statements WHERE query NOT ILIKE '%pg_stat_statements%'")
  median=$(printf '%s\n' $times | sort -n | awk '{ a[NR] = $1 } END { printf "%.1f", a[int((NR + 1) / 2)] * 1000 }')
  echo "$name $median $bytes $stats $c0 $c1" | awk -v r="$REPEAT" \
    '{ printf "%-22s %9s %9s %11d %9.1f %11.1f\n", $1, $2, $3, $4 / r, $5 / r, ($7 - $6) / r }'
done
