//! A related link is two rows, one each way. A row left alone by an unlink that removed one
//! direction is dropped; any other one-way row gains its reverse.

use sea_orm_migration::prelude::*;

const UP: &str = r"
DELETE FROM links l
 WHERE l.kind = 'related'
   AND NOT EXISTS (SELECT 1 FROM links r WHERE r.kind = 'related' AND r.rid = l.to_rid AND r.to_rid = l.rid)
   AND EXISTS (
     SELECT 1 FROM events e
       JOIN items a ON a.rid = e.rid
       JOIN items b ON b.project = a.project
      WHERE e.note = 'unlink related ' || b.id
        AND ((a.rid = l.rid AND b.rid = l.to_rid) OR (a.rid = l.to_rid AND b.rid = l.rid)));
INSERT INTO links (rid, kind, to_rid)
SELECT l.to_rid, 'related', l.rid FROM links l
 WHERE l.kind = 'related' AND l.to_rid IS NOT NULL
   AND NOT EXISTS (SELECT 1 FROM links r WHERE r.kind = 'related' AND r.rid = l.to_rid AND r.to_rid = l.rid);
";

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.get_connection().execute_unprepared(UP).await?;
        Ok(())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
        Ok(())
    }
}
