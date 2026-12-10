//! A body's references to a plan's principles are links, so the items citing a principle are read
//! from the index on `links(to_rid)` and not by scanning every body.

use sea_orm_migration::prelude::*;

const UP: &str = r"
ALTER TABLE links DROP CONSTRAINT links_kind_check;
ALTER TABLE links ADD CONSTRAINT links_kind_check
  CHECK (kind IN ('related', 'origin', 'cites_file', 'cites_test', 'cites_principle'));
";

const DOWN: &str = r"
DELETE FROM links WHERE kind = 'cites_principle';
ALTER TABLE links DROP CONSTRAINT links_kind_check;
ALTER TABLE links ADD CONSTRAINT links_kind_check
  CHECK (kind IN ('related', 'origin', 'cites_file', 'cites_test'));
";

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
