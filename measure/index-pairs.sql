-- Each block: the statement a read runs now, then the rewrite or index that replaces it. Run with
-- query-pairs.py on a scratch copy, which changes its schema, setting each psql variable used here:
-- project, item, item2, key2, num2 (item2 split), release, cited (a body pattern like '%A1#%'),
-- prefix (a cited path), superseder (a rid), words and prefixword (tsquery text), labels (a pattern).

-- queue rows: per-row subqueries, then joins
SELECT rid, key, type AS item_type, state, decision IS NOT NULL AS decided, complexity, (SELECT r.name FROM releases r WHERE r.id=items.release_id) AS release, priority, opened_at, (SELECT a.priority FROM areas a WHERE a.id=items.area_id) AS area_priority, (SELECT a.name FROM areas a WHERE a.id=items.area_id) AS area FROM items WHERE project=:'project' ORDER BY rid;
SELECT i.rid, i.key, i.type AS item_type, i.state, i.decision IS NOT NULL AS decided, i.complexity, r.name AS release, i.priority, i.opened_at, a.priority AS area_priority, a.name AS area FROM items i LEFT JOIN releases r ON r.id=i.release_id LEFT JOIN areas a ON a.id=i.area_id WHERE i.project=:'project' ORDER BY i.rid;

-- item by id: the generated id column, then key and number
SELECT * FROM items WHERE project=:'project' AND id=:'item' LIMIT 1;
SELECT * FROM items WHERE project=:'project' AND id=:'item2' LIMIT 1;
SELECT * FROM items WHERE project=:'project' AND key=:'key2' AND num=:num2 LIMIT 1;

-- changelog: every item with its body, then the release's rows with their plan's title
SELECT * FROM items WHERE project=:'project' ORDER BY updated_at, rid;
SELECT i.id, i.title, i.state, i.type, i.area_id, p.title AS plan FROM items i LEFT JOIN items p ON p.rid=i.parent_rid WHERE i.project=:'project' AND i.release_id=(SELECT id FROM releases WHERE project=:'project' AND name=:'release') ORDER BY i.updated_at, i.rid;

-- events page: the resource route's substring filter and count, then equality
SELECT * FROM events WHERE kind IN ('opened','reopened','closed','dropped','claimed','released','claim_lost','asked','replied','decided','waited','resumed') AND UPPER(project) LIKE '%' || upper(:'project') || '%' ESCAPE '!' ORDER BY seq DESC LIMIT 300;
SELECT COUNT(*) FROM events WHERE kind IN ('opened','reopened','closed','dropped','claimed','released','claim_lost','asked','replied','decided','waited','resumed') AND UPPER(project) LIKE '%' || upper(:'project') || '%' ESCAPE '!';
SELECT * FROM events WHERE kind IN ('opened','reopened','closed','dropped','claimed','released','claim_lost','asked','replied','decided','waited','resumed') AND project=:'project' ORDER BY seq DESC LIMIT 300;

-- items page: the resource route's substring filter, then equality
SELECT * FROM items WHERE UPPER(project) LIKE '%' || upper(:'project') || '%' ESCAPE '!' ORDER BY rid LIMIT 1000;
SELECT COUNT(*) FROM items WHERE UPPER(project) LIKE '%' || upper(:'project') || '%' ESCAPE '!';
SELECT * FROM items WHERE project=:'project' ORDER BY rid LIMIT 1000;

-- audit citing: every body matched by ILIKE, then a trigram index
-- setup:CREATE EXTENSION IF NOT EXISTS pg_trgm;
SELECT * FROM items WHERE project=:'project' AND body ILIKE :'cited' ESCAPE '' ORDER BY state, rid;
-- teardown:SELECT 1;

-- audit citing with a trigram index
-- setup:CREATE INDEX items_body_trgm ON items USING gin (body gin_trgm_ops); ANALYZE items;
SELECT * FROM items WHERE project=:'project' AND body ILIKE :'cited' ESCAPE '' ORDER BY state, rid;
-- teardown:DROP INDEX items_body_trgm;

-- files prefix: ILIKE, then a case-sensitive prefix the path index serves
SELECT i.*, l.to_path AS path, l.to_line AS line FROM links l JOIN items i ON i.rid=l.rid WHERE i.project=:'project' AND l.kind IN ('cites_file','cites_test') AND l.to_path ILIKE :'prefix' || '%' ESCAPE '' ORDER BY l.to_path, l.to_line NULLS FIRST, i.num, i.state, i.rid;
SELECT i.*, l.to_path AS path, l.to_line AS line FROM links l JOIN items i ON i.rid=l.rid WHERE i.project=:'project' AND l.kind IN ('cites_file','cites_test') AND l.to_path LIKE :'prefix' || '%' ORDER BY l.to_path, l.to_line NULLS FIRST, i.num, i.state, i.rid;

-- superseded: no index, then a partial one
SELECT * FROM items WHERE superseded_by=:superseder ORDER BY rid;

-- superseded with a partial index
-- setup:CREATE INDEX items_superseded ON items (superseded_by) WHERE superseded_by IS NOT NULL;
SELECT * FROM items WHERE superseded_by=:superseder ORDER BY rid;
-- teardown:DROP INDEX items_superseded;

-- tree and ties: heap scans of items
SELECT rid, parent_rid, state FROM items WHERE project=:'project';
SELECT l.rid, l.kind, l.to_rid FROM links l JOIN items i ON i.rid=l.rid WHERE i.project=:'project' AND l.kind IN ('related', 'origin') AND l.to_rid IS NOT NULL UNION ALL SELECT rid, 'parent', parent_rid FROM items WHERE project=:'project' AND parent_rid IS NOT NULL ORDER BY 1, 2, 3;
SELECT l.rid, l.kind, l.to_rid FROM links l JOIN items i ON i.rid=l.rid WHERE i.project=:'project' AND l.to_rid IS NOT NULL AND l.kind='origin' ORDER BY l.id;

-- tree and ties with covering indexes
-- setup:CREATE INDEX items_project_rid ON items (project, rid) INCLUDE (parent_rid, state); CREATE INDEX links_kind_to ON links (kind, to_rid) INCLUDE (rid, id); VACUUM ANALYZE items; VACUUM ANALYZE links;
SELECT rid, parent_rid, state FROM items WHERE project=:'project';
SELECT l.rid, l.kind, l.to_rid FROM links l JOIN items i ON i.rid=l.rid WHERE i.project=:'project' AND l.kind IN ('related', 'origin') AND l.to_rid IS NOT NULL UNION ALL SELECT rid, 'parent', parent_rid FROM items WHERE project=:'project' AND parent_rid IS NOT NULL ORDER BY 1, 2, 3;
SELECT l.rid, l.kind, l.to_rid FROM links l JOIN items i ON i.rid=l.rid WHERE i.project=:'project' AND l.to_rid IS NOT NULL AND l.kind='origin' ORDER BY l.id;
-- teardown:DROP INDEX items_project_rid; DROP INDEX links_kind_to;

-- label carriers: the recursive walk
WITH RECURSIVE down(rid, name) AS ( SELECT il.rid, l.name FROM item_labels il JOIN labels l ON l.id=il.label_id WHERE l.project=:'project' AND lower(l.name) LIKE lower(:'labels') UNION SELECT i.rid, down.name FROM items i JOIN down ON i.parent_rid=down.rid) SELECT rid, name FROM down ORDER BY name, rid;

-- search snippets: the headline over each matched body, then the rows without it
SELECT ts_headline('simple', s.body, to_tsquery('simple', :'words'), 'StartSel=[, StopSel=], MaxWords=12, MinWords=4, MaxFragments=1') FROM search s JOIN items i USING (rid) WHERE i.project=:'project' AND s.doc @@ to_tsquery('simple', :'words');
SELECT s.body FROM search s JOIN items i USING (rid) WHERE i.project=:'project' AND s.doc @@ to_tsquery('simple', :'words');
SELECT ts_headline('simple', s.body, to_tsquery('simple', :'prefixword'), 'StartSel=[, StopSel=], MaxWords=12, MinWords=4, MaxFragments=1') FROM search s JOIN items i USING (rid) WHERE i.project=:'project' AND s.doc @@ to_tsquery('simple', :'prefixword') ORDER BY i.rid LIMIT 200;
SELECT s.body FROM search s JOIN items i USING (rid) WHERE i.project=:'project' AND s.doc @@ to_tsquery('simple', :'prefixword') ORDER BY i.rid LIMIT 200;
