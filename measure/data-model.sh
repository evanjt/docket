#!/usr/bin/env bash
# The data model's costs on a clone of the local production copy: duplicated bytes, the write an
# item update pays for its search row and citations, the board read with and without the body on
# the row, and the trial migrations. Run on the machine that holds the copy.
#
#   CLONE=my_clone PROJECT=OWNER/REPO measure/data-model.sh
#
# PROJECT is the largest project in the copy: its items are the ones written and read.
#
# The clone is made from the copy and dropped at the end unless KEEP=1. Never point it at the copy.
set -euo pipefail

CONTAINER=${CONTAINER:-docket-copy-pg}
SOURCE=${SOURCE:-docket}
CLONE=${CLONE:?name a clone database}
PROJECT=${PROJECT:?name the largest project}
TX=${TX:-400}
[ "$CLONE" = "$SOURCE" ] && { echo "the clone must not be the copy" >&2; exit 1; }

psql() { docker exec -i "$CONTAINER" psql -U postgres -d "$CLONE" -v ON_ERROR_STOP=1 "$@"; }
bench() { # name, script text
    docker exec -i "$CONTAINER" sh -c "cat > /tmp/$CLONE-$1.sql" <<<"$2"
    for round in 1 2 3; do
        printf '%s round %s: ' "$1" "$round"
        docker exec "$CONTAINER" pgbench -U postgres -n -f "/tmp/$CLONE-$1.sql" -t "$TX" "$CLONE" 2>&1 \
            | grep -E 'latency average' | tr -d '\n'
        echo
    done
}

docker exec "$CONTAINER" dropdb -U postgres --if-exists "$CLONE"
docker exec "$CONTAINER" createdb -U postgres -T "$SOURCE" "$CLONE"
psql -qc "ANALYZE"

echo "== sizes"
psql <<'SQL'
SELECT c.relname, pg_size_pretty(pg_relation_size(c.oid)) AS heap,
       pg_size_pretty(pg_total_relation_size(c.oid)) AS total
  FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
 WHERE n.nspname = 'public' AND c.relkind = 'r'
 ORDER BY pg_total_relation_size(c.oid) DESC LIMIT 8;
SELECT pg_size_pretty(sum(pg_column_size(body))) AS search_body,
       pg_size_pretty(sum(pg_column_size(title))) AS search_title,
       pg_size_pretty(sum(pg_column_size(doc))) AS search_doc FROM search;
SELECT avg(pg_column_size(i.*))::int AS item_row_bytes, avg(pg_column_size(body))::int AS body_bytes FROM items i;
SQL

echo "== facts kept twice, and where they drifted"
psql <<'SQL'
SELECT count(*) FILTER (WHERE s.body <> i.body) AS search_body_drift,
       count(*) FILTER (WHERE s.title <> i.title) AS search_title_drift FROM search s JOIN items i USING (rid);
SELECT count(*) AS related_rows,
       count(*) FILTER (WHERE NOT EXISTS (SELECT 1 FROM links b WHERE b.kind = 'related'
                        AND b.rid = a.to_rid AND b.to_rid = a.rid)) AS related_one_way
  FROM links a WHERE a.kind = 'related';
SELECT (SELECT count(*) FROM pending_dump) AS pending_dump_rows, (SELECT count(*) FROM items) AS items,
       (SELECT count(*) FROM roots) AS roots, (SELECT count(*) FROM chores) AS chores,
       (SELECT count(*) FROM meta) AS meta_keys;
SQL

echo "== an item update, with and without the search row and citations rebuilt"
psql -q <<SQL
CREATE TABLE trial_cites AS SELECT rid, kind, to_path, to_line FROM links WHERE kind IN ('cites_file', 'cites_test');
CREATE INDEX ON trial_cites (rid);
CREATE TABLE trial_rids AS SELECT row_number() OVER (ORDER BY rid) AS n, rid FROM items WHERE project = '$PROJECT';
CREATE UNIQUE INDEX ON trial_rids (n);
SQL
N=$(psql -tAc "SELECT count(*) FROM trial_rids")
bench update "\\set n random(1, $N)
BEGIN;
SELECT pg_advisory_xact_lock(1);
SELECT rid AS r FROM trial_rids WHERE n = :n \\gset
UPDATE items SET priority = priority, updated_at = to_char(now(), 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') WHERE rid = :r RETURNING *;
INSERT INTO pending_dump (rid, project) SELECT rid, project FROM items WHERE rid = :r ON CONFLICT (rid) DO UPDATE SET project = EXCLUDED.project;
COMMIT;"
bench update_reindex "\\set n random(1, $N)
BEGIN;
SELECT pg_advisory_xact_lock(1);
SELECT rid AS r FROM trial_rids WHERE n = :n \\gset
UPDATE items SET priority = priority, updated_at = to_char(now(), 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') WHERE rid = :r RETURNING *;
SELECT * FROM items WHERE rid = :r;
DELETE FROM links WHERE rid = :r AND kind IN ('cites_file', 'cites_test');
INSERT INTO links (rid, kind, to_path, to_line) SELECT rid, kind, to_path, to_line FROM trial_cites WHERE rid = :r ON CONFLICT DO NOTHING;
INSERT INTO search (rid, id, title, body, files) SELECT rid, id, title, body, '' FROM items WHERE rid = :r
  ON CONFLICT (rid) DO UPDATE SET id = EXCLUDED.id, title = EXCLUDED.title, body = EXCLUDED.body, files = EXCLUDED.files;
INSERT INTO pending_dump (rid, project) SELECT rid, project FROM items WHERE rid = :r ON CONFLICT (rid) DO UPDATE SET project = EXCLUDED.project;
COMMIT;"
psql -c "SELECT n_tup_upd, n_tup_hot_upd, n_tup_ins, n_tup_del, relname FROM pg_stat_user_tables WHERE relname IN ('items', 'search', 'links') ORDER BY relname"

echo "== the board's item read, body on the row against a row without it"
psql -q <<'SQL'
CREATE TABLE trial_items_narrow AS SELECT rid, project, key, num, id, title, state, decision, decided_at, resolution,
  superseded_by, parent_rid, complexity, release_id, area_id, type, priority, opened_at, updated_at FROM items;
ALTER TABLE trial_items_narrow ADD PRIMARY KEY (rid);
CREATE INDEX ON trial_items_narrow (project, state);
VACUUM FULL items;
VACUUM ANALYZE items;
VACUUM ANALYZE trial_items_narrow;
SQL
psql -c "SELECT pg_size_pretty(pg_relation_size('items')) AS items_heap, pg_size_pretty(pg_relation_size('trial_items_narrow')) AS narrow_heap"
COLS="rid, project, key, num, id, title, state, decision, decided_at, resolution, superseded_by, parent_rid, complexity, release_id, area_id, type, priority, '' AS body, opened_at, updated_at"
bench board_wide "SELECT $COLS FROM items WHERE project = '$PROJECT' ORDER BY rid;"
bench board_narrow "SELECT $COLS FROM trial_items_narrow WHERE project = '$PROJECT' ORDER BY rid;"
psql -c "EXPLAIN (ANALYZE, BUFFERS, COSTS OFF) SELECT $COLS FROM items WHERE project = '$PROJECT' ORDER BY rid" | grep -E 'Buffers|Execution' | head -2
psql -c "EXPLAIN (ANALYZE, BUFFERS, COSTS OFF) SELECT $COLS FROM trial_items_narrow WHERE project = '$PROJECT' ORDER BY rid" | grep -E 'Buffers|Execution' | head -2

echo "== search read before the slim table"
psql -c "EXPLAIN (ANALYZE, BUFFERS, COSTS OFF) SELECT i.*, i.body AS matched, (-ts_rank('{0.125, 0.25, 0.5, 1}', s.doc, q))::float8 AS score
  FROM search s JOIN items i ON i.rid = s.rid, websearch_to_tsquery('simple', 'overview board') q
  WHERE s.doc @@ q AND i.project = '$PROJECT' ORDER BY score LIMIT 20" | grep -E 'Buffers|Execution' | head -2

echo "== trial migrations, each in its own transaction, timed"
psql <<'SQL'
\timing on
BEGIN;
LOCK TABLE search IN ACCESS EXCLUSIVE MODE;
CREATE TABLE search_slim (
  rid BIGINT PRIMARY KEY REFERENCES items(rid) ON DELETE CASCADE,
  files TEXT COLLATE "C" NOT NULL DEFAULT '',
  doc TSVECTOR NOT NULL
);
INSERT INTO search_slim (rid, files, doc) SELECT rid, files, doc FROM search;
DROP TABLE search;
ALTER TABLE search_slim RENAME TO search;
CREATE INDEX search_doc ON search USING GIN (doc);
COMMIT;
SELECT pg_size_pretty(pg_total_relation_size('search')) AS slim_search;

BEGIN;
CREATE TEMP TABLE one_way AS SELECT a.id, a.rid, a.to_rid FROM links a
 WHERE a.kind = 'related' AND NOT EXISTS (SELECT 1 FROM links b WHERE b.kind = 'related' AND b.rid = a.to_rid AND b.to_rid = a.rid);
DELETE FROM links l USING one_way o JOIN items x ON x.rid = o.to_rid JOIN items y ON y.rid = o.rid
 WHERE l.id = o.id AND (EXISTS (SELECT 1 FROM events e WHERE e.rid = o.rid AND e.note = 'unlink related ' || x.id)
                     OR EXISTS (SELECT 1 FROM events e WHERE e.rid = o.to_rid AND e.note = 'unlink related ' || y.id));
INSERT INTO links (rid, kind, to_rid)
SELECT o.to_rid, 'related', o.rid FROM one_way o WHERE EXISTS (SELECT 1 FROM links l WHERE l.id = o.id)
ON CONFLICT DO NOTHING;
COMMIT;
SELECT count(*) AS related_one_way_after FROM links a WHERE a.kind = 'related'
   AND NOT EXISTS (SELECT 1 FROM links b WHERE b.kind = 'related' AND b.rid = a.to_rid AND b.to_rid = a.rid);

BEGIN;
DROP TABLE pending_dump;
DROP TABLE roots;
DROP TABLE chores;
DELETE FROM meta WHERE k <> 'templates_applied';
COMMIT;
SQL

echo "== search reads before and after the slim table, joined to items for the snippet"
psql -c "EXPLAIN (ANALYZE, BUFFERS, COSTS OFF) SELECT i.*, i.body AS matched, (-ts_rank('{0.125, 0.25, 0.5, 1}', s.doc, q))::float8 AS score
  FROM search s JOIN items i ON i.rid = s.rid, websearch_to_tsquery('simple', 'overview board') q
  WHERE s.doc @@ q AND i.project = '$PROJECT' ORDER BY score LIMIT 20" | grep -E 'Buffers|Execution' | head -2

echo "== the body in its own table, on a second clone, and the board read before and after"
docker exec "$CONTAINER" dropdb -U postgres --if-exists "${CLONE}_split"
docker exec "$CONTAINER" createdb -U postgres -T "$SOURCE" "${CLONE}_split"
docker exec -i "$CONTAINER" psql -U postgres -d "${CLONE}_split" -v ON_ERROR_STOP=1 <<'SQL'
\timing on
BEGIN;
CREATE TABLE item_bodies (rid BIGINT PRIMARY KEY REFERENCES items(rid) ON DELETE CASCADE, body TEXT COLLATE "C" NOT NULL DEFAULT '');
INSERT INTO item_bodies (rid, body) SELECT rid, body FROM items;
ALTER TABLE items DROP COLUMN body;
COMMIT;
VACUUM FULL items;
ANALYZE items;
SELECT pg_size_pretty(pg_relation_size('items')) AS items_heap, pg_size_pretty(pg_total_relation_size('item_bodies')) AS bodies;
SELECT count(*) AS body_mismatch FROM item_bodies b JOIN search s USING (rid) WHERE b.body <> s.body;
SQL
SOURCE_CLONE="${CLONE}_source"
docker exec "$CONTAINER" dropdb -U postgres --if-exists "$SOURCE_CLONE"
docker exec "$CONTAINER" createdb -U postgres -T "$SOURCE" "$SOURCE_CLONE"
for round in 1 2 3 4 5 6; do
    for db in "$SOURCE_CLONE" "${CLONE}_split"; do
        printf '%s round %s: ' "$db" "$round"
        docker exec -i "$CONTAINER" psql -U postgres -d "$db" -tA -c "SET max_parallel_workers_per_gather = 0" \
            -c "EXPLAIN (ANALYZE, COSTS OFF) SELECT $COLS FROM items WHERE project = '$PROJECT' ORDER BY rid" | grep Execution
    done
done
docker exec "$CONTAINER" dropdb -U postgres "$SOURCE_CLONE"
docker exec "$CONTAINER" dropdb -U postgres "${CLONE}_split"

[ "${KEEP:-0}" = 1 ] || docker exec "$CONTAINER" dropdb -U postgres "$CLONE"
