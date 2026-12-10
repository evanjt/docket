#!/bin/sh
# Dump size and the time to dump and restore one database, inside its container, into a scratch database
# that is dropped after.
#   CONTAINER  the Postgres container, e.g. docket-copy-pg
#   DB         the database to dump, a clone, never the copy itself
#   JOBS       pg_restore jobs, 1 by default
set -eu
JOBS=${JOBS:-1}
SCRATCH=${DB}_restore
TIMEFORMAT='%R'
x() { docker exec "$CONTAINER" "$@"; }
d=$( { time x pg_dump -U postgres -Fc -f "/tmp/$DB.dump" "$DB" >/dev/null; } 2>&1 )
size=$(x stat -c %s "/tmp/$DB.dump")
x createdb -U postgres "$SCRATCH"
r=$( { time x pg_restore -U postgres -d "$SCRATCH" -j "$JOBS" --no-owner "/tmp/$DB.dump" >/dev/null; } 2>&1 )
restored=$(x psql -U postgres -d "$SCRATCH" -tAc "select pg_database_size(current_database())")
x dropdb -U postgres "$SCRATCH"
x rm -f "/tmp/$DB.dump"
echo "$DB: dump ${size} B in ${d} s, restore with $JOBS job(s) in ${r} s, restored ${restored} B"
