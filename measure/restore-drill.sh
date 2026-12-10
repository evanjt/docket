#!/bin/sh
# A restore drill: a pg_dump file restored into a throwaway Postgres container, timed, and served.
#   DUMP       a custom-format pg_dump of the docket database
#   SERVER     a built docket-server binary
#   PORT       a free local port for the container, 55515 by default; the server takes PORT+1
#   JOBS       pg_restore jobs, 1 by default
#   REFERENCE  optional URL of a newer copy, whose row counts are printed beside the restored ones
#   GIT_DUMP   optional docket-dump binary: a full dump of the restored copy is written to a git
#              checkout and restored into a second empty database, each timed, and its counts printed
# The container is removed on exit, so the drill leaves nothing behind.
set -eu
PORT=${PORT:-55515}
JOBS=${JOBS:-1}
NAME=restore-drill-$$
WORK=$(mktemp -d)
trap 'docker rm -f "$NAME" >/dev/null 2>&1; [ -n "${PID:-}" ] && kill "$PID" 2>/dev/null; rm -rf "$WORK"' EXIT
TIMEFORMAT='wall %R s, user %U s, sys %S s'

docker run -d --name "$NAME" -e POSTGRES_PASSWORD=pg -p "127.0.0.1:$PORT:5432" postgres:18 >/dev/null
until docker exec "$NAME" psql -U postgres -tAc 'select 1' >/dev/null 2>&1; do sleep 1; done
docker exec "$NAME" psql -U postgres -qc 'create role docket' -c 'create database docket owner docket'
docker cp "$DUMP" "$NAME:/tmp/restore.dump"
echo "restore, $JOBS job(s):"
docker exec -e TIMEFORMAT="$TIMEFORMAT" "$NAME" bash -c \
  "time pg_restore -U postgres -d docket -j $JOBS --no-owner --role=docket --exit-on-error /tmp/restore.dump"

COUNTS="select string_agg(format('select %L t, count(*) c from %I', tablename, tablename), ' union all ')
  from pg_tables where schemaname = 'public'"
counts() {
  q=$(psql "$1" -tAc "$COUNTS")
  psql "$1" -tA -F' ' -c "$q order by 1"
}
URL=postgres://postgres:pg@127.0.0.1:$PORT/docket
counts "$URL" >"$WORK/restored"
echo "size: $(psql "$URL" -tAc "select pg_size_pretty(pg_database_size('docket'))")"

KEY=drill-$$
echo "drill owner $KEY" >"$WORK/keys"
start=$(date +%s.%N)
DATABASE_URL=$URL DOCKET_KEYS=$WORK/keys DOCKET_LISTEN=127.0.0.1:$((PORT + 1)) "$SERVER" >"$WORK/server.log" 2>&1 &
PID=$!
until curl -sf -o /dev/null "http://127.0.0.1:$((PORT + 1))/health"; do sleep 0.05; done
echo "server healthy after $(echo "$(date +%s.%N) - $start" | bc) s: $(head -1 "$WORK/server.log")"

if [ -n "${GIT_DUMP:-}" ]; then
  git init -q "$WORK/dump"
  echo "git dump, full:"
  time env GIT_CONFIG_GLOBAL=/dev/null GIT_AUTHOR_NAME=drill GIT_AUTHOR_EMAIL=drill@localhost \
    GIT_COMMITTER_NAME=drill GIT_COMMITTER_EMAIL=drill@localhost \
    DOCKET_SERVER="http://127.0.0.1:$((PORT + 1))" DOCKET_KEY=$KEY \
    "$GIT_DUMP" --repo "$WORK/dump" --full --no-push
  psql "$URL" -qc 'create database fromgit owner docket'
  echo "git restore:"
  time "$GIT_DUMP" --repo "$WORK/dump" --restore \
    --database-url "postgres://postgres:pg@127.0.0.1:$PORT/fromgit"
  counts "postgres://postgres:pg@127.0.0.1:$PORT/fromgit" >"$WORK/fromgit"
  echo "table, restored, from git:"
  join "$WORK/restored" "$WORK/fromgit"
fi

if [ -n "${REFERENCE:-}" ]; then
  counts "$REFERENCE" >"$WORK/reference"
  echo "table, restored, reference, rows the restore lacks:"
  join "$WORK/restored" "$WORK/reference" | awk '{ print $1, $2, $3, $3 - $2 }'
fi
