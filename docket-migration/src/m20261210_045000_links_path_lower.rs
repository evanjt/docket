//! An index that serves a case-insensitive path prefix match on the links.

use sea_orm_migration::prelude::*;

const UP: &str = r#"
CREATE INDEX links_path_lower ON links (lower(to_path) COLLATE "C");
"#;

const DOWN: &str = "DROP INDEX IF EXISTS links_path_lower;";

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
