//! Index-only reads of a project's item tree, origin links by target, and the items a given item supersedes.

use sea_orm_migration::prelude::*;

const UP: &str = r"
CREATE INDEX items_project_rid ON items (project, rid) INCLUDE (parent_rid, state);
CREATE INDEX links_kind_to ON links (kind, to_rid) INCLUDE (rid, id);
CREATE INDEX items_superseded ON items (superseded_by) WHERE superseded_by IS NOT NULL;
";

const DOWN: &str = r"
DROP INDEX items_superseded;
DROP INDEX links_kind_to;
DROP INDEX items_project_rid;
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
