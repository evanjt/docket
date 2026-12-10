//! A canary run recorded on the server: a project event of kind `canary` for each head queued after
//! a landing and each run's verdict, and the index its reads walk.

use sea_orm_migration::prelude::*;

const UP: &str = r"
ALTER TABLE events DROP CONSTRAINT events_kind_check;
ALTER TABLE events ADD CONSTRAINT events_kind_check CHECK (kind IN ('opened', 'claimed', 'released',
  'waited', 'resumed', 'asked', 'replied', 'decided', 'closed', 'dropped', 'reopened', 'edited',
  'renumbered', 'claim_lost', 'queue', 'legacy', 'audited', 'lead', 'job_reported', 'remapped',
  'renamed', 'land_queued', 'land_gating', 'land_failed', 'land_conflict', 'canary'));
CREATE INDEX events_canary ON events (project, at) WHERE kind = 'canary';
";

const DOWN: &str = r"
DROP INDEX IF EXISTS events_canary;
DELETE FROM events WHERE kind = 'canary';
ALTER TABLE events DROP CONSTRAINT events_kind_check;
ALTER TABLE events ADD CONSTRAINT events_kind_check CHECK (kind IN ('opened', 'claimed', 'released',
  'waited', 'resumed', 'asked', 'replied', 'decided', 'closed', 'dropped', 'reopened', 'edited',
  'renumbered', 'claim_lost', 'queue', 'legacy', 'audited', 'lead', 'job_reported', 'remapped',
  'renamed', 'land_queued', 'land_gating', 'land_failed', 'land_conflict'));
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
