//! Each item's body moves to `item_bodies`, one row per item, so the reads that derive state from
//! `items` page through rows without their bodies. `items` is compacted by `migrate` once the
//! transaction that drops the column commits, since `VACUUM` refuses to run inside one.

use sea_orm_migration::prelude::*;

const UP: &str = r#"
LOCK TABLE items IN ACCESS EXCLUSIVE MODE;
CREATE TABLE item_bodies (
  rid BIGINT PRIMARY KEY REFERENCES items(rid) ON DELETE CASCADE,
  body TEXT COLLATE "C" NOT NULL DEFAULT ''
);
INSERT INTO item_bodies (rid, body) SELECT rid, body FROM items;
ALTER TABLE items DROP COLUMN body;
"#;

const DOWN: &str = r#"
LOCK TABLE items IN ACCESS EXCLUSIVE MODE;
ALTER TABLE items ADD COLUMN body TEXT COLLATE "C" NOT NULL DEFAULT '';
UPDATE items i SET body = b.body FROM item_bodies b WHERE b.rid = i.rid;
DROP TABLE item_bodies;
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
