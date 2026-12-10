//! Drops the tables and `meta` keys nothing reads: the dump marks, the roots and the chores.

use sea_orm_migration::prelude::*;

const UP: &str = r"
DROP TABLE IF EXISTS pending_dump, roots, chores;
DELETE FROM meta WHERE k <> 'templates_applied';
";

const DOWN: &str = r"
CREATE TABLE IF NOT EXISTS roots (
    host TEXT NOT NULL,
    path TEXT NOT NULL,
    project TEXT NOT NULL REFERENCES projects (slug),
    bound_at TEXT NOT NULL,
    how TEXT NOT NULL,
    PRIMARY KEY (host, path)
);
CREATE TABLE IF NOT EXISTS pending_dump (
    rid BIGINT PRIMARY KEY,
    project TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS chores (
    name TEXT NOT NULL,
    project TEXT NOT NULL,
    PRIMARY KEY (name, project)
);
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
