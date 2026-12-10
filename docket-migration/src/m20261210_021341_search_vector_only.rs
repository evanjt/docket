//! The search table keeps the rid, the cited files and the vector; the id, title and body it built the
//! vector from are read from `items`.

use sea_orm_migration::prelude::*;

const UP: &str = r#"
LOCK TABLE search IN ACCESS EXCLUSIVE MODE;
CREATE TABLE search_new (
  rid BIGINT PRIMARY KEY REFERENCES items(rid) ON DELETE CASCADE,
  files TEXT COLLATE "C" NOT NULL DEFAULT '',
  doc TSVECTOR NOT NULL
);
INSERT INTO search_new (rid, files, doc) SELECT rid, files, doc FROM search;
DROP TABLE search;
ALTER TABLE search_new RENAME TO search;
ALTER INDEX search_new_pkey RENAME TO search_pkey;
ALTER TABLE search RENAME CONSTRAINT search_new_rid_fkey TO search_rid_fkey;
CREATE INDEX search_doc ON search USING GIN (doc);
"#;

const DOWN: &str = r#"
LOCK TABLE search IN ACCESS EXCLUSIVE MODE;
CREATE TABLE search_old (
  rid BIGINT PRIMARY KEY REFERENCES items(rid) ON DELETE CASCADE,
  id TEXT COLLATE "C" NOT NULL,
  title TEXT COLLATE "C" NOT NULL,
  body TEXT COLLATE "C" NOT NULL,
  files TEXT COLLATE "C" NOT NULL DEFAULT '',
  doc TSVECTOR GENERATED ALWAYS AS (
    setweight(to_tsvector('simple', translate(title, '/:<>@?=&#%~+', '            ')), 'A') ||
    setweight(to_tsvector('simple', id), 'B') ||
    setweight(to_tsvector('simple', translate(files, '/:<>@?=&#%~+', '            ')), 'C') ||
    setweight(to_tsvector('simple', translate(body, '/:<>@?=&#%~+', '            ')), 'D')
  ) STORED
);
INSERT INTO search_old (rid, id, title, body, files)
  SELECT s.rid, i.key || i.num::text, i.title, i.body, s.files FROM search s JOIN items i ON i.rid = s.rid;
DROP TABLE search;
ALTER TABLE search_old RENAME TO search;
ALTER INDEX search_old_pkey RENAME TO search_pkey;
ALTER TABLE search RENAME CONSTRAINT search_old_rid_fkey TO search_rid_fkey;
CREATE INDEX search_doc ON search USING GIN (doc);
"#;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.get_connection().execute_unprepared(UP).await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.get_connection().execute_unprepared(DOWN).await?;
        Ok(())
    }
}
