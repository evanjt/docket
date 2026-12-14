//! The docket schema as migrations, applied by the server before it listens, and the statements every
//! raw query is sent as.

pub mod assignments;
pub mod item_types;
mod m20261001_000001_schema;
mod m20261002_000001_machines_and_leads;
mod m20261005_000001_owner_facts;
mod m20261005_000002_runner_limits;
mod m20261005_000003_machine_path;
mod m20261005_000004_assignments;
mod m20261006_000001_dependencies;
mod m20261006_000002_condition_waits;
mod m20261006_000003_ask_need;
mod m20261006_000004_job_reports;
mod m20261006_000005_releases;
mod m20261006_000006_parents;
mod m20261006_000007_assignee;
mod m20261006_000008_areas;
mod m20261006_000009_job_times;
mod m20261006_000010_plan_gates;
pub(crate) mod m20261006_000011_area_places;
mod m20261006_162014_item_types;
mod m20261006_163830_labels;
mod m20261006_164713_area_placements;
mod m20261006_174229_publications;
mod m20261006_202103_column_labels;
mod m20261006_210713_open_assignments;
mod m20261006_213453_drop_old_columns;
mod m20261006_220000_remapped_events;
mod m20261006_233349_items_area_not_null;
mod m20261006_235900_outcome_ended;
mod m20261007_073521_events_close_index;
mod m20261009_073000_project_rename;
mod m20261029_090535_job_report;
mod m20261029_092904_assignment_land;
mod m20261210_021341_search_vector_only;
mod m20261210_040000_drop_unread_state;
mod m20261210_043000_read_indexes;
mod m20261210_044500_principle_links;
mod m20261210_044920_board_versions;
mod m20261210_045000_links_path_lower;
mod m20261210_045005_item_bodies;
mod m20261210_050000_related_both_ways;
mod m20261210_211810_canary_runs;
mod m20261214_030333_proposals;
mod m20261214_030959_squash_map_behind;
pub mod parents;
#[cfg(any(test, feature = "scratch"))]
pub mod scratch;

use sea_orm::{
    ConnectionTrait, DatabaseConnection, DbBackend, DbErr, Statement, TransactionTrait, Value,
};
use sea_orm_migration::{MigrationTrait, MigratorTrait};

/// The identity columns, by table. Rows written with their own keys leave each to be moved past them.
pub const IDENTITIES: &[(&str, &str)] = &[
    ("items", "rid"),
    ("events", "seq"),
    ("links", "id"),
    ("releases", "id"),
    ("areas", "id"),
    ("labels", "id"),
    ("publications", "id"),
];

/// The advisory lock held while migrating, so two servers starting together migrate one at a time.
const MIGRATING: i64 = 0x646f_636b_6574;

/// The search vector of an item as SQL over four expressions: title, id, files, then body weighted
/// A to D. The characters the text parser would join into a path, address, URL or markup tag are read
/// as spaces, so each part of `src/a.rs:4` is found on its own.
#[must_use]
pub fn search_vector(title: &str, id: &str, files: &str, body: &str) -> String {
    let part =
        |text: &str, weight: &str| format!("setweight(to_tsvector('simple', {text}), '{weight}')");
    let read = |column: &str| format!("translate({column}, '/:<>@?=&#%~+', '            ')");
    [
        part(&read(title), "A"),
        part(id, "B"),
        part(&read(files), "C"),
        part(&read(body), "D"),
    ]
    .join(" || ")
}

/// Writes one item's search row from its `items` row and its body, the cited files bound as the
/// first value and the rid as the second.
#[must_use]
pub fn index_item() -> String {
    format!(
        "INSERT INTO search (rid, files, doc) SELECT rid, files, {} \
         FROM (SELECT items.rid, ? AS files, id, title, COALESCE(b.body, '') AS body \
         FROM items LEFT JOIN item_bodies b ON b.rid = items.rid WHERE items.rid = ?) i \
         ON CONFLICT (rid) DO UPDATE SET files = EXCLUDED.files, doc = EXCLUDED.doc",
        search_vector("title", "id", "files", "body")
    )
}

/// Writes or replaces one item's body in `item_bodies`, the rid bound as the first value and the body
/// as the second. Every write of a body goes through it.
pub const WRITE_BODY: &str = "INSERT INTO item_bodies (rid, body) VALUES (?, ?) \
    ON CONFLICT (rid) DO UPDATE SET body = EXCLUDED.body";

pub struct Migrator;

impl MigratorTrait for Migrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![
            Box::new(m20261001_000001_schema::Migration),
            Box::new(m20261002_000001_machines_and_leads::Migration),
            Box::new(m20261005_000001_owner_facts::Migration),
            Box::new(m20261005_000002_runner_limits::Migration),
            Box::new(m20261005_000003_machine_path::Migration),
            Box::new(m20261005_000004_assignments::Migration),
            Box::new(m20261006_000001_dependencies::Migration),
            Box::new(m20261006_000002_condition_waits::Migration),
            Box::new(m20261006_000003_ask_need::Migration),
            Box::new(m20261006_000004_job_reports::Migration),
            Box::new(m20261006_000005_releases::Migration),
            Box::new(m20261006_000006_parents::Migration),
            Box::new(m20261006_000007_assignee::Migration),
            Box::new(m20261006_000008_areas::Migration),
            Box::new(m20261006_000009_job_times::Migration),
            Box::new(m20261006_000010_plan_gates::Migration),
            Box::new(m20261006_000011_area_places::Migration),
            Box::new(m20261006_162014_item_types::Migration),
            Box::new(m20261006_163830_labels::Migration),
            Box::new(m20261006_164713_area_placements::Migration),
            Box::new(m20261006_174229_publications::Migration),
            Box::new(m20261006_202103_column_labels::Migration),
            Box::new(m20261006_210713_open_assignments::Migration),
            Box::new(m20261006_213453_drop_old_columns::Migration),
            Box::new(m20261006_220000_remapped_events::Migration),
            Box::new(m20261006_233349_items_area_not_null::Migration),
            Box::new(m20261006_235900_outcome_ended::Migration),
            Box::new(m20261007_073521_events_close_index::Migration),
            Box::new(m20261009_073000_project_rename::Migration),
            Box::new(m20261029_090535_job_report::Migration),
            Box::new(m20261029_092904_assignment_land::Migration),
            Box::new(m20261210_021341_search_vector_only::Migration),
            Box::new(m20261210_040000_drop_unread_state::Migration),
            Box::new(m20261210_043000_read_indexes::Migration),
            Box::new(m20261210_044500_principle_links::Migration),
            Box::new(m20261210_044920_board_versions::Migration),
            Box::new(m20261210_045000_links_path_lower::Migration),
            Box::new(m20261210_045005_item_bodies::Migration),
            Box::new(m20261210_050000_related_both_ways::Migration),
            Box::new(m20261210_211810_canary_runs::Migration),
            Box::new(m20261214_030333_proposals::Migration),
            Box::new(m20261214_030959_squash_map_behind::Migration),
        ]
    }
}

/// The migrations that leave a table to be rewritten once they commit, with the statement that
/// rewrites it: `VACUUM` refuses to run inside the transaction that migrates.
const COMPACT_AFTER: &[(&str, &str)] = &[("m20261210_045005_item_bodies", "VACUUM FULL items")];

/// Applies every migration not yet applied, in one transaction, and names those it applied. A table a
/// migration it applied left to be rewritten is compacted after the commit.
///
/// # Errors
/// The database refuses a migration; none of them is kept. Or it refuses the compaction that
/// follows, and the migrations stand.
pub async fn migrate(db: &DatabaseConnection) -> Result<Vec<String>, DbErr> {
    let tx = db.begin().await?;
    tx.execute_unprepared(&format!("SELECT pg_advisory_xact_lock({MIGRATING})"))
        .await?;
    let pending: Vec<String> = Migrator::get_pending_migrations(&tx)
        .await?
        .iter()
        .map(|m| m.name().to_string())
        .collect();
    Migrator::up(&tx, None).await?;
    tx.commit().await?;
    for (name, statement) in COMPACT_AFTER {
        if pending.iter().any(|p| p == name) {
            db.execute_unprepared(statement).await?;
        }
    }
    Ok(pending)
}

/// Moves the board version of each project in `slugs`, or of every project when `slugs` is empty,
/// inside the writing transaction, so a read that follows the commit builds its boards again.
///
/// # Errors
/// The database refuses.
pub async fn bump_boards<C: ConnectionTrait>(c: &C, slugs: &[String]) -> Result<(), DbErr> {
    let (filter, values) = if slugs.is_empty() {
        ("", vec![])
    } else {
        (" WHERE slug = ANY(?)", vec![slugs.to_vec().into()])
    };
    c.execute_raw(statement(
        &format!("UPDATE projects SET board_version=nextval('board_versions'){filter}"),
        values,
    ))
    .await?;
    Ok(())
}

/// Moves each identity past the highest key its table holds, so the next row written gets a new one.
/// A table a partial migration has not made yet is left alone.
///
/// # Errors
/// The database refuses.
pub async fn reset_identities<C: ConnectionTrait>(c: &C) -> Result<(), DbErr> {
    for (table, column) in IDENTITIES.iter().copied() {
        let made = c
            .query_one_raw(statement(
                "SELECT to_regclass(?) IS NOT NULL",
                vec![table.into()],
            ))
            .await?
            .map(|r| r.try_get_by_index::<bool>(0))
            .transpose()?
            .unwrap_or(false);
        if !made {
            continue;
        }
        c.execute_unprepared(&format!(
            "SELECT setval(pg_get_serial_sequence('{table}', '{column}'), \
             COALESCE((SELECT MAX({column}) FROM {table}), 0) + 1, false)"
        ))
        .await?;
    }
    Ok(())
}

/// The URL as sea-orm reads a Postgres one: `postgresql://`, the scheme a cluster operator's secret
/// writes, becomes `postgres://`.
#[must_use]
pub fn postgres_url(url: &str) -> String {
    match url.strip_prefix("postgresql://") {
        Some(rest) => format!("postgres://{rest}"),
        None => url.to_string(),
    }
}

/// A Postgres statement from text written with `?` for each value, numbered `$1`, `$2` in order.
#[must_use]
pub fn statement(text: &str, values: Vec<Value>) -> Statement {
    Statement::from_sql_and_values(DbBackend::Postgres, numbered(text), values)
}

/// Each `?` outside a quoted literal or identifier as `$n`, counting from one.
#[must_use]
pub fn numbered(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    let mut quote: Option<char> = None;
    let mut n = 0;
    for c in text.chars() {
        match (quote, c) {
            (None, '\'' | '"') => quote = Some(c),
            (Some(q), _) if q == c => quote = None,
            (None, '?') => {
                n += 1;
                out.push('$');
                out.push_str(&n.to_string());
                continue;
            }
            _ => {}
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
#[path = "tests/lib.rs"]
mod tests;
