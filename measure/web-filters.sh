#!/bin/sh
# The reads the web client narrows, sorts or pages in the browser: for each, the rows the server sends
# against the rows the page shows, the bytes as sent and under gzip, and the server's CPU per read.
# Where a route already takes the filter, the same read narrowed by the server follows it.
#   SERVER   the server's address, e.g. http://127.0.0.1:7878
#   KEY      a key the server accepts
#   PROJECT  OWNER/REPO, the project with the most items
#   OPEN     OWNER/REPO, the project with the most open items, for the queue's filters
#   PID      the server's process id, for its CPU time from /proc
#   REPEAT   times each read is made for the CPU figure, 10 by default
# Prints one tab-separated line per read: name, rows sent, rows shown, bytes, gzip -6, server CPU ms.
set -eu
REPEAT=${REPEAT:-10}
TCK=$(getconf CLK_TCK)
P=$(printf %s "$PROJECT" | sed 's|/|%2F|g')
O=$(printf %s "$OPEN" | sed 's|/|%2F|g')
KINDS='%5B%22opened%22%2C%22reopened%22%2C%22closed%22%2C%22dropped%22%2C%22claimed%22%2C%22released%22%2C%22claim_lost%22%2C%22asked%22%2C%22replied%22%2C%22decided%22%2C%22waited%22%2C%22resumed%22%5D'
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

cpu() { awk '{print $14 + $15}' "/proc/$PID/stat"; }
fetch() { curl -gs -H 'Accept-Encoding: identity' -H "Authorization: Bearer $KEY" "$SERVER$1"; }

# name, path, jq counting the rows sent, jq counting the rows the page shows of them
read_one() {
  name=$1 path=$2 sent=$3 shown=$4
  fetch "$path" >"$tmp/b"
  before=$(cpu)
  i=0
  while [ "$i" -lt "$REPEAT" ]; do
    fetch "$path" >/dev/null
    i=$((i + 1))
  done
  after=$(cpu)
  server=$(awk -v a="$before" -v b="$after" -v t="$TCK" -v n="$REPEAT" 'BEGIN{printf "%.1f", (b - a) * 1000 / t / n}')
  printf '%s\t%s\t%s\t%s\t%s\t%s\n' "$name" "$(jq "$sent" "$tmp/b")" "$(jq "$shown" "$tmp/b")" \
    "$(wc -c <"$tmp/b")" "$(gzip -6c "$tmp/b" | wc -c)" "$server"
}

printf 'read\tsent\tshown\tbytes\tgzip6\tserver_ms\n'

# The project's board, read whole: each page below keeps a few of its nodes.
read_one graph "/graph?project=$P" '.nodes | length' '.nodes | length'
read_one graph.plans_page "/graph?project=$P" '.nodes | length' \
  '[.nodes[] | select(.kind=="audit" or .kind=="story" or .kind=="package") | select(.state=="open")] | length'
read_one graph.palette "/graph?project=$P" '.nodes | length' '[.nodes[:7][]] | length'
read_one graph.word_parked "/graph?project=$P" '.nodes | length' '[.nodes[] | select(.word=="parked")] | length'
read_one graph.overview_plans "/graph?project=$P" '.nodes | length' \
  '[.nodes[] | select(.kind=="audit" and .state=="open")][:6] | length'
read_one graph.edges "/graph?project=$P" '.edges | length' '.edges | length'

# Work, Done with a key chosen: the page reads 5000 rows and keeps that key's.
read_one done.key_web "/done?project=$P&n=5000" 'length' '[.[] | select(.id | test("^B[0-9]"))] | length'
read_one done.key_server "/done?project=$P&n=5000&key=B" 'length' 'length'
# Work, Done with an area chosen, which /done does not take.
read_one done.area_web "/done?project=$P&n=5000" 'length' '[.[] | select(.area=="speed")] | length'
read_one done.priority_web "/done?project=$P&n=5000" 'length' \
  '[.[] | select(.priority=="critical" or .priority=="high")] | length'
# Work, Done with nothing chosen: each Show more reads every earlier row again.
for n in 100 200 300 400 500; do
  read_one "done.more_n$n" "/done?project=$P&n=$n" 'length' 'length'
done
read_one done.page_100 "/done?project=$P&n=100" 'length' 'length'

# Work, Next with an area or release chosen: the page reads 5000 rows and keeps the area's.
read_one next.area_web "/next?project=$O&n=5000" 'length' '[.[] | select(.area=="parity")] | length'
read_one next.area_server "/next?project=$O&n=5000&area=parity" 'length' 'length'
read_one next.release_web "/next?project=$O&n=5000" 'length' '[.[] | select(.release=="0.3.0")] | length'
read_one next.release_server "/next?project=$O&n=5000&release=0.3.0" 'length' 'length'

# Overview: 300 move events for the six newest minutes of moves.
read_one events.overview "/events?filter=%7B%22project%22%3A%22$P%22%2C%22kind%22%3A$KINDS%7D&sort=%5B%22seq%22%2C%22DESC%22%5D&range=%5B0%2C299%5D" \
  'length' '[.[] | .at[0:16]] | unique | .[-6:] | length'

# Overview, Yours and the project header: both owner lists whole, for a count and six rows.
read_one todo "/todo?project=$P" 'length' '[.[:6][]] | length'
read_one questions "/questions?project=$P" 'length' '0'

# An open item: every check problem of the project, for that item's inversions.
read_one check.item "/check?project=$P" 'length' '[.[] | select(.kind=="held_later")] | length'

# Home: one /status per project for the waiting-on-owner total, beside /counts.
read_one counts "/counts" 'length' 'length'
fetch "/projects?filter=%7B%7D&sort=%5B%22slug%22%2C%22ASC%22%5D&range=%5B0%2C999%5D" | jq -r '.[].slug' >"$tmp/slugs"
bytes=0 before=$(cpu)
while read -r slug; do
  s=$(printf %s "$slug" | sed 's|/|%2F|g')
  b=$(fetch "/status?project=$s" | wc -c)
  bytes=$((bytes + b))
done <"$tmp/slugs"
after=$(cpu)
printf 'home.statuses\t%s\t%s\t%s\t-\t%s\n' "$(wc -l <"$tmp/slugs")" "$(wc -l <"$tmp/slugs")" "$bytes" \
  "$(awk -v a="$before" -v b="$after" -v t="$TCK" 'BEGIN{printf "%.1f", (b - a) * 1000 / t}')"
