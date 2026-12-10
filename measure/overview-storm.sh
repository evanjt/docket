#!/bin/sh
# The eleven reads one overview refresh makes, all at once, each printing its status and time.
#   SERVER   the server's address, e.g. http://127.0.0.1:7878
#   KEY      a key the server accepts
#   PROJECT  OWNER/REPO
#   COUNT    refreshes at once, 1 by default, 20 for the storm
# For the storm's memory, read VmHWM from /proc/<server pid>/status afterwards.
set -eu
COUNT=${COUNT:-1}
KINDS='%5B%22opened%22%2C%22reopened%22%2C%22closed%22%2C%22dropped%22%2C%22claimed%22%2C%22released%22%2C%22claim_lost%22%2C%22asked%22%2C%22replied%22%2C%22decided%22%2C%22waited%22%2C%22resumed%22%5D'
EVENTS="/events?filter=%7B%22project%22%3A%22$PROJECT%22%2C%22kind%22%3A$KINDS%7D&sort=%5B%22seq%22%2C%22DESC%22%5D&range=%5B0%2C299%5D"
read_one() {
  curl -gs -o /dev/null -w "$1 %{http_code} %{time_total}s\n" -H "Authorization: Bearer $KEY" "$SERVER$2"
}
refresh() {
  read_one status "/status?project=$PROJECT" &
  read_one wip "/wip?project=$PROJECT" &
  read_one next "/next?project=$PROJECT&n=8" &
  read_one todo "/todo?project=$PROJECT" &
  read_one questions "/questions?project=$PROJECT" &
  read_one events "$EVENTS" &
  read_one lead "/lead?project=$PROJECT" &
  read_one machines "/machines" &
  read_one whole "/metrics?project=$PROJECT&scope=project&days=14" &
  read_one releases "/metrics?project=$PROJECT&scope=releases" &
  read_one summary "/summary?project=$PROJECT" &
  wait
}
n=0
while [ "$n" -lt "$COUNT" ]; do
  refresh &
  n=$((n + 1))
done
wait
