//! Gives each project the version of its boards: a value from one sequence, moved by every commit
//! that writes the project, so a read reuses a board built at the version it reads. The values come
//! from one sequence across projects, so no two states of any project share one.

use sea_orm_migration::prelude::*;

const UP: &str = r"
CREATE SEQUENCE IF NOT EXISTS board_versions;
ALTER TABLE projects ADD COLUMN IF NOT EXISTS board_version BIGINT NOT NULL DEFAULT nextval('board_versions');
";

const DOWN: &str = r"
ALTER TABLE projects DROP COLUMN IF EXISTS board_version;
DROP SEQUENCE IF EXISTS board_versions;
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
