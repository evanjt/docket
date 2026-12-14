//! Proposals, explorations, anchors and the squash map, and the event kinds that log a write to
//! each. A row exists only for the item type its verb enforces.

use sea_orm_migration::prelude::*;

const KINDS: &str = "'opened', 'claimed', 'released', 'waited', 'resumed', 'asked', 'replied', \
    'decided', 'closed', 'dropped', 'reopened', 'edited', 'renumbered', 'claim_lost', 'queue', \
    'legacy', 'audited', 'lead', 'job_reported', 'remapped', 'renamed', 'land_queued', \
    'land_gating', 'land_failed', 'land_conflict', 'canary'";

const NEW_KINDS: &str = "'proposed', 'lodged', 'explored', 'shelved', 'unshelved', 'anchored'";

fn up_sql() -> String {
    format!(
        r#"
CREATE TABLE proposals (
  rid BIGINT PRIMARY KEY REFERENCES items(rid) ON DELETE CASCADE,
  proposed_at TEXT COLLATE "C" NOT NULL,
  source TEXT COLLATE "C",
  shelved_until TEXT COLLATE "C",
  shelved_note TEXT COLLATE "C",
  lodged_at TEXT COLLATE "C"
);
CREATE TABLE explorations (
  rid BIGINT PRIMARY KEY REFERENCES items(rid) ON DELETE CASCADE,
  at TEXT COLLATE "C" NOT NULL,
  host TEXT COLLATE "C" NOT NULL
);
CREATE TABLE anchors (
  rid BIGINT NOT NULL REFERENCES items(rid) ON DELETE CASCADE,
  repo TEXT COLLATE "C" NOT NULL,
  sha TEXT COLLATE "C" NOT NULL CHECK (sha ~ '^[0-9a-f]{{40}}$'),
  at TEXT COLLATE "C" NOT NULL,
  cites JSONB NOT NULL DEFAULT '[]',
  checked_at TEXT COLLATE "C",
  checked_head TEXT COLLATE "C",
  drift JSONB,
  PRIMARY KEY (rid, repo)
);
CREATE TABLE squash_map (
  project TEXT COLLATE "C" NOT NULL REFERENCES projects(slug),
  repo TEXT COLLATE "C" NOT NULL,
  old_sha TEXT COLLATE "C" NOT NULL CHECK (old_sha ~ '^[0-9a-f]{{40}}([0-9a-f]{{24}})?$'),
  new_sha TEXT COLLATE "C" NOT NULL CHECK (new_sha ~ '^[0-9a-f]{{40}}([0-9a-f]{{24}})?$'),
  publication_id BIGINT REFERENCES publications(id) ON DELETE SET NULL,
  at TEXT COLLATE "C" NOT NULL,
  PRIMARY KEY (project, repo, old_sha)
);
ALTER TABLE events DROP CONSTRAINT events_kind_check;
ALTER TABLE events ADD CONSTRAINT events_kind_check CHECK (kind IN ({KINDS}, {NEW_KINDS}));
"#
    )
}

fn down_sql() -> String {
    format!(
        r"
DELETE FROM events WHERE kind IN ({NEW_KINDS});
DROP TABLE squash_map;
DROP TABLE anchors;
DROP TABLE explorations;
DROP TABLE proposals;
ALTER TABLE events DROP CONSTRAINT events_kind_check;
ALTER TABLE events ADD CONSTRAINT events_kind_check CHECK (kind IN ({KINDS}));
"
    )
}

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared(&up_sql())
            .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared(&down_sql())
            .await?;
        Ok(())
    }
}
