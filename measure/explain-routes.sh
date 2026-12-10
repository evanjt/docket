#!/bin/sh
# Every statement each read and write route runs, with its plan: the server's database must load
# auto_explain (log_min_duration 0, analyze and buffers on, json format) and log to LOG inside
# CONTAINER. Each step's slice of the log is written to OUT/NN-name.log for explain-report.py.
# Run on a scratch copy only: the writes change it.
#   CONTAINER  the database's container, e.g. scratch-pg
#   LOG        the log file inside it, e.g. /var/lib/postgresql/log/pg.log
#   SERVER     the server's address, e.g. http://127.0.0.1:7878
#   KEY        an owner key the server accepts
#   PROJECT    OWNER/REPO, the largest project
#   OUT        a directory for the slices
#   DOCKET     the client built from the tree, e.g. target/release/docket
#   STEPS      a file of steps, one per line: NAME get PATH, NAME post VERB JSON, or NAME cli ARGS...
set -eu
mkdir -p "$OUT"
size() { docker exec "$CONTAINER" stat -c %s "$LOG"; }
n=0
while IFS= read -r line; do
  case "$line" in ''|'#'*) continue ;; esac
  name=${line%% *}
  rest=${line#* }
  kind=${rest%% *}
  arg=${rest#* }
  n=$((n + 1))
  slice=$(printf '%s/%02d-%s.log' "$OUT" "$n" "$name")
  sleep 0.3
  before=$(size)
  start=$(date +%s%N)
  if [ "$kind" = get ]; then
    code=$(curl -gs -o /dev/null -w '%{http_code} %{size_download}' -H "Authorization: Bearer $KEY" "$SERVER$arg")
  elif [ "$kind" = post ]; then
    code=$(curl -s -o "$slice.err" -w '%{http_code}' -H "Authorization: Bearer $KEY" -H 'Content-Type: application/json' \
      -d "${arg#* }" "$SERVER/do/${arg%% *}")
  else
    # shellcheck disable=SC2086
    env -u DOCKET_JOB DOCKET_SERVER="$SERVER" DOCKET_KEY="$KEY" DOCKET_PROJECT="$PROJECT" "$DOCKET" $arg >/dev/null 2>"$slice.err" && code=ok || code="exit $?"
  fi
  end=$(date +%s%N)
  sleep 0.3
  after=$(size)
  docker exec "$CONTAINER" tail -c +"$((before + 1))" "$LOG" | head -c "$((after - before))" > "$slice"
  echo "$name $kind $code $(( (end - start) / 1000000 ))ms"
done < "$STEPS"
