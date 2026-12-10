#!/bin/sh
# Each CLI command run once through the logging proxy (measure/requests.py), its requests summed.
#   LOG      the proxy's log, emptied before each command
#   MACHINES the stand-in machines' directory, whose ssh.log counts the ssh calls
#   EACH     set to print every request of each command
# Run from the lead's checkout with the client pointed at the proxy, and the stand-in ssh and agent
# of docket/tests/dispatch.rs on DOCKET_SSH and DOCKET_JOB_RUNNER_CLAUDE, so no real job starts.
# Arguments are commands, one per argument, each "NAME|docket args".
set -u
here=$(dirname "$0")
for spec in "$@"; do
  name=${spec%%|*}
  args=${spec#*|}
  : > "$LOG"
  : > "$MACHINES/ssh.log"
  t0=$(date +%s.%N)
  # shellcheck disable=SC2086
  docket $args > "/tmp/requests-$name.out" 2>&1
  code=$?
  t1=$(date +%s.%N)
  sleep 0.3
  ssh=$(wc -l < "$MACHINES/ssh.log")
  python3 -I "$here/requests-summary.py" "$LOG" "$name" ${EACH:+--each}
  echo "    exit $code, $ssh ssh, $(echo "$t1 - $t0" | bc) s wall"
  if [ -n "${EACH:-}" ] && [ "$ssh" -gt 0 ]; then sed 's/^/    ssh /' "$MACHINES/ssh.log" | cut -c1-200; fi
done
