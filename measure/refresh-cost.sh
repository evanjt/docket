#!/bin/sh
# What one web Overview refresh costs the server: the fifteen reads a change makes the page repeat
# (the project frame's todo, questions and facts, Overview's eleven, which repeat todo and questions,
# the rail's counts), all at once, COUNT pages at a time, REPS times in a row. Prints, per round,
# the server's CPU seconds (utime+stime from /proc), the wall time, and the bytes as sent with and
# without gzip.
#   SERVER   the server's address, e.g. http://127.0.0.1:7878
#   KEY      a key the server accepts
#   PROJECT  OWNER/REPO
#   PID      the server's process id
#   COUNT    pages refreshing at once, 1 by default
#   REPS     rounds, 5 by default
#   GRAPH    1 to add the graph and areas reads the page repeats at most once a minute
#   HOMEPAGE 1 for the web Home page instead: the counts and every project's status
set -eu
COUNT=${COUNT:-1}
REPS=${REPS:-5}
GRAPH=${GRAPH:-0}
HOMEPAGE=${HOMEPAGE:-0}
TICK=$(getconf CLK_TCK)
OUT=$(mktemp)
trap 'rm -f "$OUT"' EXIT
KINDS='%5B%22opened%22%2C%22reopened%22%2C%22closed%22%2C%22dropped%22%2C%22claimed%22%2C%22released%22%2C%22claim_lost%22%2C%22asked%22%2C%22replied%22%2C%22decided%22%2C%22waited%22%2C%22resumed%22%5D'
EVENTS="/events?filter=%7B%22project%22%3A%22$PROJECT%22%2C%22kind%22%3A$KINDS%7D&sort=%5B%22seq%22%2C%22DESC%22%5D&range=%5B0%2C299%5D"
READS="/todo?project=$PROJECT
/questions?project=$PROJECT
/facts?project=$PROJECT
/status?project=$PROJECT
/wip?project=$PROJECT
/todo?project=$PROJECT
/questions?project=$PROJECT
/next?project=$PROJECT&n=8
$EVENTS
/lead?project=$PROJECT
/machines
/metrics?project=$PROJECT&scope=project&days=14
/metrics?project=$PROJECT&scope=releases
/summary?project=$PROJECT
/counts"
if [ "$GRAPH" = 1 ]; then
  READS="$READS
/graph?project=$PROJECT
/areas?project=$PROJECT"
fi
if [ "$HOMEPAGE" = 1 ]; then
  READS="/counts
$(curl -s -H "Authorization: Bearer $KEY" "$SERVER/projects?range=%5B0%2C999%5D" | python3 -Ic 'import json, sys; [print("/status?project=" + p["slug"]) for p in json.load(sys.stdin)]')"
fi
cpu() { awk '{print $14 + $15}' "/proc/$PID/stat"; }
read_one() {
  curl -gs -o /dev/null -w "%{http_code} %{size_download}\n" -H "Authorization: Bearer $KEY" $2 "$SERVER$1" >>"$OUT"
}
refresh() {
  echo "$READS" | {
    while read -r path; do read_one "$path" "$1" & done
    wait
  }
}
round() {
  : >"$OUT"
  c0=$(cpu); t0=$(date +%s.%N)
  n=0
  while [ "$n" -lt "$COUNT" ]; do
    refresh "$1" &
    n=$((n + 1))
  done
  wait
  t1=$(date +%s.%N); c1=$(cpu)
  awk -v c="$((c1 - c0))" -v tick="$TICK" -v w="$(echo "$t1 - $t0" | bc)" -v enc="$2" '
    { n++; b += $2; if ($1 != 200) bad++ }
    END { printf "%s reads=%d not200=%d bytes=%d cpu=%.2fs wall=%.2fs\n", enc, n, bad, b, c / tick, w }' "$OUT"
}
i=0
while [ "$i" -lt "$REPS" ]; do
  round "" raw
  round "-H Accept-Encoding:gzip" gzip
  i=$((i + 1))
done
