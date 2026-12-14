//! The squash map's distance: how many commits after a replaced commit its group's end came, 0 when
//! its tree is the one the new commit carries, so a resolved sha says whether it is exact or inside
//! a group. A row a writer could not measure holds none.

use sea_orm_migration::prelude::*;

const UP: &str = "ALTER TABLE squash_map ADD COLUMN behind BIGINT CHECK (behind >= 0)";
const DOWN: &str = "ALTER TABLE squash_map DROP COLUMN behind";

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
