//! One write's transaction: the rows, their events and links, the index and the dump mark.

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};

use sea_orm::{
    ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbErr, FromQueryResult, Statement,
    TransactionTrait, Value,
};
use serde_json::Value as Json;
use tokio::sync::{Mutex, OwnedMutexGuard};

use docket_core::assignment::{self, Ask, Claim, Held};
use docket_core::clock;
use docket_core::item::{Field, Item, Project, Refused};
use docket_core::text::{citations, split_id};
use docket_core::word::ItemType;
use docket_migration::assignments;

use crate::changes::CHANNEL;
use crate::entities::{item, project};
use crate::verbs::Failure;

/// A project row, with the columns a verb reads.
#[derive(Clone, Debug)]
pub struct ProjectRow {
    pub rules: Project,
    pub worktree_hint: Option<String>,
}

/// The item as stored, its open assignment not yet read.
pub fn to_item(m: item::Model) -> Item {
    Item {
        rid: m.rid,
        project: m.project,
        key: m.key,
        num: m.num,
        id: m.id,
        title: m.title,
        state: m.state,
        held: None,
        decision: m.decision,
        decided_at: m.decided_at,
        resolution: m.resolution,
        superseded_by: m.superseded_by,
        parent_rid: m.parent_rid,
        complexity: m.complexity,
        release_id: m.release_id,
        area_id: Some(m.area_id),
        item_type: ItemType::parse(&m.item_type).unwrap_or_default(),
        priority: m.priority,
        body: m.body,
        opened_at: m.opened_at,
        updated_at: m.updated_at,
    }
}

/// The project as a verb reads it.
pub fn project_row(m: project::Model) -> ProjectRow {
    ProjectRow {
        rules: Project { slug: m.slug },
        worktree_hint: m.worktree_hint,
    }
}

/// The advisory lock every write transaction holds, so writes commit one at a time and their events
/// become visible in `seq` order.
pub(crate) const WRITES: i64 = 0x0064_6f63_6b65_7401;

/// Events written by this process. A uid carries the count after its moment, so a log ordered by
/// `(at, uid)` keeps the order events were written in within one second, and the rows rebuilt from
/// it, such as assignments, come out as they were written.
static WRITTEN: AtomicU64 = AtomicU64::new(0);

/// A statement for text written with `?` marks.
pub fn sql(text: &str, values: Vec<Value>) -> Statement {
    docket_migration::statement(text, values)
}

/// A JSON value to bind to a `jsonb` column.
pub fn json(value: Json) -> Value {
    Value::Json(Some(Box::new(value)))
}

/// The open assignment rows: who holds each item now. Every read of a claim or of the owner's turn
/// goes through it.
const HELD: &str = "SELECT rid, kind, branch, host, started_at, runner, job, machine, note, \
                    job_report, job_ended_at, land FROM assignments WHERE ended_at IS NULL";

/// A condition on `items.rid`: an open claim holds the item.
pub const CLAIMED: &str =
    "rid IN (SELECT rid FROM assignments WHERE ended_at IS NULL AND kind='claim')";

/// A condition on `items.rid`: an open claim made for a job holds the item.
pub const JOB_CLAIMED: &str = "rid IN (SELECT rid FROM assignments WHERE ended_at IS NULL AND kind='claim' AND job IS NOT NULL)";

/// A condition on `items.rid`: an open ask holds the item, so it is the owner's turn.
pub const ASKED: &str =
    "rid IN (SELECT rid FROM assignments WHERE ended_at IS NULL AND kind='ask')";

/// A condition on `items.rid`: an open claim made on the host bound to it holds the item.
pub const CLAIMED_ON: &str =
    "rid IN (SELECT rid FROM assignments WHERE ended_at IS NULL AND kind='claim' AND host=?)";

/// When the item's open assignment began, to order a query of `items` by.
pub const HELD_SINCE: &str =
    "(SELECT a.started_at FROM assignments a WHERE a.rid=items.rid AND a.ended_at IS NULL)";

/// The open items of a project that a claim holds, on one host when one is named, oldest claim first.
pub async fn claimed<C: ConnectionTrait>(
    c: &C,
    slug: &str,
    host: Option<&str>,
) -> Result<Vec<Item>, DbErr> {
    let mut values: Vec<Value> = vec![slug.into()];
    let on = match host {
        Some(host) => {
            values.push(host.into());
            format!(" AND {CLAIMED_ON}")
        }
        None => String::new(),
    };
    let text = format!(
        "SELECT * FROM {ITEMS_WITH_BODY} items WHERE project=? AND state='open' AND {CLAIMED}{on} \
         ORDER BY {HELD_SINCE}, rid"
    );
    items(c, &text, values).await
}

/// How many rids one read of the open rows names.
const HELD_PAGE: usize = 1000;

#[derive(FromQueryResult)]
struct HeldRow {
    rid: i64,
    kind: String,
    branch: Option<String>,
    host: String,
    started_at: String,
    runner: Option<String>,
    job: Option<String>,
    machine: Option<String>,
    note: Option<String>,
    job_report: Option<String>,
    job_ended_at: Option<String>,
    land: Option<Json>,
}

impl HeldRow {
    fn held(self) -> Option<(i64, Held)> {
        let held = match assignment::Kind::parse(&self.kind)? {
            assignment::Kind::Claim => Held::Claim(Box::new(Claim {
                branch: self.branch.unwrap_or_default(),
                host: self.host,
                since: self.started_at,
                runner: self.runner,
                job: self.job,
                on: self.machine,
                report: self.job_report,
                ended_at: self.job_ended_at,
                land: self.land.and_then(|l| serde_json::from_value(l).ok()),
            })),
            assignment::Kind::Ask => Held::Ask(Ask {
                since: self.started_at,
                note: self.note,
            }),
        };
        Some((self.rid, held))
    }
}

async fn held_where<C: ConnectionTrait>(
    c: &C,
    tail: &str,
    values: Vec<Value>,
) -> Result<HashMap<i64, Held>, DbErr> {
    Ok(
        HeldRow::find_by_statement(sql(&format!("{HELD} {tail}"), values))
            .all(c)
            .await?
            .into_iter()
            .filter_map(HeldRow::held)
            .collect(),
    )
}

/// The open assignment of each of the rids that has one.
pub async fn held<C: ConnectionTrait>(c: &C, rids: &[i64]) -> Result<HashMap<i64, Held>, DbErr> {
    let mut out = HashMap::new();
    for page in rids.chunks(HELD_PAGE) {
        let marks = vec!["?"; page.len()].join(", ");
        let values = page.iter().map(|r| (*r).into()).collect();
        out.extend(held_where(c, &format!("AND rid IN ({marks})"), values).await?);
    }
    Ok(out)
}

/// The open assignment of each item of a project that has one.
pub async fn held_in<C: ConnectionTrait>(c: &C, slug: &str) -> Result<HashMap<i64, Held>, DbErr> {
    held_where(
        c,
        "AND rid IN (SELECT rid FROM items WHERE project=?)",
        vec![slug.into()],
    )
    .await
}

#[derive(FromQueryResult)]
struct ProposalRow {
    rid: i64,
    shelved_until: Option<String>,
    lodged_at: Option<String>,
}

#[derive(FromQueryResult)]
struct Placed {
    rid: i64,
    parent_rid: Option<i64>,
    open: bool,
}

/// The proposal that holds each open item of a project, as `docket_core::proposal::holds` reads
/// it: the one place the server reads the proposals, the explored investigations and the parent
/// edges the rule needs. Nothing past the proposals is read while none is unlodged.
///
/// # Errors
/// The database.
pub async fn holds_in<C: ConnectionTrait>(
    c: &C,
    slug: &str,
) -> Result<HashMap<i64, docket_core::proposal::Hold>, DbErr> {
    use docket_core::proposal::{Proposal, holds, holds_any};
    let proposals: HashMap<i64, Proposal> = ProposalRow::find_by_statement(sql(
        "SELECT p.rid, p.shelved_until, p.lodged_at FROM proposals p JOIN items i ON i.rid=p.rid \
         WHERE i.project=?",
        vec![slug.into()],
    ))
    .all(c)
    .await?
    .into_iter()
    .map(|p| {
        (
            p.rid,
            Proposal {
                rid: p.rid,
                shelved_until: p.shelved_until,
                lodged_at: p.lodged_at,
            },
        )
    })
    .collect();
    if !holds_any(&proposals) {
        return Ok(HashMap::new());
    }
    let explored: std::collections::HashSet<i64> = column::<_, i64>(
        c,
        "SELECT e.rid FROM explorations e JOIN items i ON i.rid=e.rid WHERE i.project=?",
        vec![slug.into()],
    )
    .await?
    .into_iter()
    .collect();
    let placed = Placed::find_by_statement(sql(
        "SELECT rid, parent_rid, state='open' AS open FROM items WHERE project=?",
        vec![slug.into()],
    ))
    .all(c)
    .await?;
    let ties: Vec<docket_core::member::Tie> = placed
        .iter()
        .filter_map(|p| {
            Some(docket_core::member::Tie {
                rid: p.rid,
                edge: docket_core::member::Edge::Parent,
                to: p.parent_rid?,
            })
        })
        .collect();
    let open = placed.iter().filter(|p| p.open).map(|p| p.rid);
    Ok(holds(open, &ties, &proposals, &explored))
}

/// The proposal that holds each of `rids` that one holds, by [`holds_in`] over their projects.
///
/// # Errors
/// The database.
pub async fn holds<C: ConnectionTrait>(
    c: &C,
    rids: &[i64],
) -> Result<HashMap<i64, docket_core::proposal::Hold>, DbErr> {
    if rids.is_empty() {
        return Ok(HashMap::new());
    }
    let projects: Vec<String> = column(
        c,
        "SELECT DISTINCT project FROM items WHERE rid = ANY(?)",
        vec![rids.to_vec().into()],
    )
    .await?;
    let mut out = HashMap::new();
    for slug in projects {
        out.extend(
            holds_in(c, &slug)
                .await?
                .into_iter()
                .filter(|(rid, _)| rids.contains(rid)),
        );
    }
    Ok(out)
}

/// An item row as read: its body is the row's `body` column when the query selected one, as a read
/// from `ITEMS_WITH_BODY` does, and empty otherwise. Every raw read of an item row goes through it.
///
/// # Errors
/// The row lacks a column of `items`.
pub fn item_model(row: &sea_orm::QueryResult) -> Result<item::Model, DbErr> {
    let mut m = item::Model::from_query_result(row, "")?;
    if let Ok(body) = row.try_get::<String>("", "body") {
        m.body = body;
    }
    Ok(m)
}

/// Item rows for a query, each as the rules read it, with its open assignment.
pub async fn items<C: ConnectionTrait>(
    c: &C,
    text: &str,
    values: Vec<Value>,
) -> Result<Vec<Item>, DbErr> {
    let rows = c.query_all_raw(sql(text, values)).await?;
    let mut out = rows
        .iter()
        .map(|r| item_model(r).map(to_item))
        .collect::<Result<Vec<Item>, DbErr>>()?;
    let rids: Vec<i64> = out.iter().map(|i| i.rid).collect();
    let mut held = held(c, &rids).await?;
    for i in &mut out {
        i.held = held.remove(&i.rid);
    }
    Ok(out)
}

/// One item row for a query, or none.
pub async fn item_row<C: ConnectionTrait>(
    c: &C,
    text: &str,
    values: Vec<Value>,
) -> Result<Option<Item>, DbErr> {
    Ok(items(c, text, values).await?.into_iter().next())
}

/// One value, the first column of the first row.
pub async fn scalar<C: ConnectionTrait, T: sea_orm::TryGetable>(
    c: &C,
    text: &str,
    values: Vec<Value>,
) -> Result<Option<T>, DbErr> {
    match c.query_one_raw(sql(text, values)).await? {
        Some(row) => row.try_get_by_index::<T>(0).map(Some),
        None => Ok(None),
    }
}

/// Every value of the first column.
pub async fn column<C: ConnectionTrait, T: sea_orm::TryGetable>(
    c: &C,
    text: &str,
    values: Vec<Value>,
) -> Result<Vec<T>, DbErr> {
    let rows = c.query_all_raw(sql(text, values)).await?;
    rows.iter().map(|r| r.try_get_by_index::<T>(0)).collect()
}

pub async fn project<C: ConnectionTrait>(c: &C, slug: &str) -> Result<ProjectRow, Failure> {
    let rows = c
        .query_all_raw(sql(
            "SELECT * FROM projects WHERE slug=?",
            vec![slug.into()],
        ))
        .await?;
    let Some(row) = rows.first() else {
        return Err(Failure::NotFound(format!("no project {slug}")));
    };
    Ok(project_row(project::Model::from_query_result(row, "")?))
}

pub async fn by_rid<C: ConnectionTrait>(c: &C, rid: i64) -> Result<Option<Item>, DbErr> {
    item_row(
        c,
        &format!("SELECT * FROM {ITEMS_WITH_BODY} items WHERE rid=?"),
        vec![rid.into()],
    )
    .await
}

/// One item as `/items/{rid}` answers it, its body read with it.
///
/// # Errors
/// 404 for an unknown rid; the database.
pub async fn api_item<C: ConnectionTrait>(
    db: &C,
    rid: i64,
) -> Result<item::Item, crudcrate::ApiError> {
    let m = item_row_model(db, rid)
        .await
        .map_err(crudcrate::ApiError::database)?
        .ok_or_else(|| crudcrate::ApiError::not_found("item", Some(rid.to_string())))?;
    let body = m.body.clone();
    let mut out = item::Item::from(m);
    out.body = body;
    Ok(out)
}

async fn item_row_model<C: ConnectionTrait>(c: &C, rid: i64) -> Result<Option<item::Model>, DbErr> {
    c.query_one_raw(sql(
        &format!("SELECT * FROM {ITEMS_WITH_BODY} items WHERE rid=?"),
        vec![rid.into()],
    ))
    .await?
    .as_ref()
    .map(item_model)
    .transpose()
}

/// The items with their bodies, as a relation to read from in place of `items`: every column of
/// `items` and the body from `item_bodies`, empty when it has no row. Every read that returns a
/// body reads it from here; a read that never shows one reads `items` alone, and its rows carry an
/// empty body.
pub const ITEMS_WITH_BODY: &str = "(SELECT items.*, COALESCE(item_bodies.body, '') AS body \
    FROM items LEFT JOIN item_bodies ON item_bodies.rid = items.rid)";

/// Every column of `items`, named, for reads that only derive an item's state.
pub const STATE_COLUMNS: &str = "rid, project, key, num, id, title, state, decision, decided_at, \
    resolution, superseded_by, parent_rid, complexity, release_id, area_id, type, priority, \
    opened_at, updated_at";

pub async fn id_of<C: ConnectionTrait>(c: &C, rid: i64) -> Result<Option<String>, DbErr> {
    scalar(c, "SELECT id FROM items WHERE rid=?", vec![rid.into()]).await
}

/// An item by id within a project, or none.
pub async fn item_opt<C: ConnectionTrait>(
    c: &C,
    slug: &str,
    id: &str,
) -> Result<Option<Item>, Failure> {
    let (key, num) = split_id(id)?;
    Ok(item_row(
        c,
        &format!("SELECT * FROM {ITEMS_WITH_BODY} items WHERE project=? AND key=? AND num=?"),
        vec![slug.into(), key.into(), num.into()],
    )
    .await?)
}

/// An item by id within a project.
pub async fn item_of<C: ConnectionTrait>(c: &C, slug: &str, id: &str) -> Result<Item, Failure> {
    let (key, num) = split_id(id)?;
    item_opt(c, slug, id)
        .await?
        .ok_or_else(|| Failure::NotFound(format!("no item {key}{num} in {slug}")))
}

/// What one column of `items` a change sets is called and holds; none for the body, which is
/// written to `item_bodies`.
fn column_of(f: &Field) -> Option<(&'static str, Value)> {
    Some(match f.clone() {
        Field::Title(v) => ("title", v.into()),
        Field::State(v) => ("state", v.into()),
        Field::Decision(v) => ("decision", v.into()),
        Field::DecidedAt(v) => ("decided_at", v.into()),
        Field::Resolution(v) => ("resolution", v.into()),
        Field::SupersededBy(v) => ("superseded_by", v.into()),
        Field::ParentRid(v) => ("parent_rid", v.into()),
        Field::Complexity(v) => ("complexity", v.into()),
        Field::ReleaseId(v) => ("release_id", v.into()),
        Field::AreaId(v) => ("area_id", v.into()),
        Field::Priority(v) => ("priority", v.into()),
        Field::Body(_) => return None,
    })
}

/// Whether a change touches the text the search row and citation links are built from.
fn indexed_text(f: &Field) -> bool {
    matches!(f, Field::Title(_) | Field::Body(_))
}

/// The columns a new item is inserted with.
#[derive(Clone, Debug, Default)]
pub struct NewItem {
    pub project: String,
    pub key: String,
    pub num: i64,
    pub title: String,
    pub body: String,
    pub complexity: Option<String>,
    pub release_id: Option<i64>,
    pub area_id: i64,
    pub item_type: ItemType,
    pub priority: String,
    /// The labels it is given, by name.
    pub labels: Vec<String>,
}

/// One command's transaction: the write lock, the writes, the dump marks, the change notice, COMMIT.
pub struct Tx {
    pub conn: DatabaseTransaction,
    pub host: String,
    pub now: String,
    /// Whose key the writes are made with, owner or agent, recorded on the assignment rows they move.
    pub actor: Option<String>,
    touched: BTreeSet<i64>,
    touched_projects: std::sync::Mutex<BTreeSet<String>>,
    _queue: OwnedMutexGuard<()>,
}

/// Writers of this process queue here, holding no pool connection, so at most one of them waits on the
/// advisory lock and the pool keeps its connections for reads.
static QUEUE: LazyLock<Arc<Mutex<()>>> = LazyLock::new(|| Arc::new(Mutex::new(())));

impl Tx {
    pub async fn begin(db: &DatabaseConnection, host: &str) -> Result<Self, DbErr> {
        let queue = Arc::clone(&QUEUE).lock_owned().await;
        let tx = db.begin().await?;
        tx.execute_raw(sql(
            &format!("SELECT pg_advisory_xact_lock({WRITES})"),
            vec![],
        ))
        .await?;
        Ok(Self {
            conn: tx,
            host: host.to_string(),
            now: clock::now(),
            actor: None,
            touched: BTreeSet::new(),
            touched_projects: std::sync::Mutex::default(),
            _queue: queue,
        })
    }

    pub async fn project(&self, slug: &str) -> Result<ProjectRow, Failure> {
        project(&self.conn, slug).await
    }

    /// An item by id, its row locked until the transaction ends.
    pub async fn item(&self, slug: &str, id: &str) -> Result<Item, Failure> {
        let (key, num) = split_id(id)?;
        let missing = || Failure::NotFound(format!("no item {key}{num} in {slug}"));
        let rid = scalar::<_, i64>(
            &self.conn,
            "SELECT rid FROM items WHERE project=? AND key=? AND num=? FOR UPDATE",
            vec![slug.into(), key.clone().into(), num.into()],
        )
        .await?
        .ok_or_else(missing)?;
        self.by_rid(rid).await?.ok_or_else(missing)
    }

    pub async fn by_rid(&self, rid: i64) -> Result<Option<Item>, DbErr> {
        by_rid(&self.conn, rid).await
    }

    /// The row after the update, re-read.
    pub async fn fresh(&self, rid: i64) -> Result<Item, Failure> {
        self.by_rid(rid)
            .await?
            .ok_or_else(|| Failure::NotFound(format!("no item with rid {rid}")))
    }

    pub async fn execute(&self, text: &str, values: Vec<Value>) -> Result<u64, DbErr> {
        Ok(self
            .conn
            .execute_raw(sql(text, values))
            .await?
            .rows_affected())
    }

    fn projects(&self) -> std::sync::MutexGuard<'_, BTreeSet<String>> {
        self.touched_projects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn touch(&mut self, rid: i64) {
        self.touched.insert(rid);
    }

    pub fn touch_project(&self, slug: &str) {
        self.projects().insert(slug.to_string());
    }

    /// The columns set, and the index rebuilt when the title or body changed; the row as it reads after.
    pub async fn update(&mut self, rid: i64, changes: &[Field]) -> Result<Item, Failure> {
        let mut sets = Vec::new();
        let mut values = Vec::new();
        for (col, v) in changes.iter().filter_map(column_of) {
            sets.push(format!("{col}=?"));
            values.push(v);
        }
        sets.push("updated_at=?".to_string());
        values.push(self.now.clone().into());
        values.push(rid.into());
        let text = format!("UPDATE items SET {} WHERE rid=?", sets.join(", "));
        if self.execute(&text, values).await? == 0 {
            return Err(Failure::NotFound(format!("no item with rid {rid}")));
        }
        for f in changes {
            if let Field::Body(body) = f {
                self.write_body(rid, body).await?;
            }
        }
        let row = self.fresh(rid).await?;
        self.touch(rid);
        if changes.iter().any(indexed_text) {
            self.index(rid).await?;
        }
        Ok(row)
    }

    pub async fn insert(&mut self, cols: NewItem) -> Result<Item, Failure> {
        let text = "INSERT INTO items (project, key, num, title, state, complexity, \
                    release_id, area_id, type, priority, opened_at, updated_at) \
                    VALUES (?, ?, ?, ?, 'open', ?, ?, ?, ?, ?, ?, ?) RETURNING rid";
        let slug = cols.project.clone();
        let values: Vec<Value> = vec![
            cols.project.into(),
            cols.key.into(),
            cols.num.into(),
            cols.title.into(),
            cols.complexity.into(),
            cols.release_id.into(),
            cols.area_id.into(),
            cols.item_type.as_str().into(),
            cols.priority.into(),
            self.now.clone().into(),
            self.now.clone().into(),
        ];
        let rid = scalar::<_, i64>(&self.conn, text, values)
            .await?
            .ok_or(Failure::Db(DbErr::RecordNotInserted))?;
        self.write_body(rid, &cols.body).await?;
        let row = self.fresh(rid).await?;
        for name in &cols.labels {
            crate::verbs::labels::give(&self.conn, &slug, row.rid, name).await?;
        }
        self.touch(row.rid);
        self.index(row.rid).await?;
        Ok(row)
    }

    /// The body of one item, its row in `item_bodies` written or replaced.
    async fn write_body(&self, rid: i64, body: &str) -> Result<(), DbErr> {
        self.execute(docket_migration::WRITE_BODY, vec![rid.into(), body.into()])
            .await?;
        Ok(())
    }

    /// The next number under a key, the key locked until the transaction ends.
    pub async fn next_num(&self, slug: &str, key: &str) -> Result<i64, DbErr> {
        self.execute(
            "SELECT pg_advisory_xact_lock(hashtext(?), hashtext(?))",
            vec![slug.into(), key.into()],
        )
        .await?;
        Ok(scalar::<_, i64>(
            &self.conn,
            "SELECT COALESCE(MAX(num), 0) + 1 FROM items WHERE project=? AND key=?",
            vec![slug.into(), key.into()],
        )
        .await?
        .unwrap_or(1))
    }

    /// The search row and the citation links of one item, rebuilt from its body.
    pub async fn index(&self, rid: i64) -> Result<(), Failure> {
        let r = self.fresh(rid).await?;
        self.execute(
            "DELETE FROM links WHERE rid=? AND kind IN ('cites_file', 'cites_test', 'cites_principle')",
            vec![rid.into()],
        )
        .await?;
        let principles = docket_core::text::principle_cites(&r.body);
        if !principles.is_empty() {
            let ids: Vec<String> = principles.iter().map(|(id, _)| id.clone()).collect();
            let numbers: Vec<i64> = principles
                .iter()
                .map(|(_, n)| i64::try_from(*n).unwrap_or(0))
                .collect();
            self.execute(
                "INSERT INTO links (rid, kind, to_rid, to_line) \
                 SELECT ?, 'cites_principle', i.rid, t.n FROM unnest(?::text[], ?::bigint[]) AS t(id, n) \
                 JOIN items i ON i.project=? AND i.id=t.id \
                 ON CONFLICT DO NOTHING",
                vec![rid.into(), ids.into(), numbers.into(), r.project.clone().into()],
            )
            .await?;
        }
        let cites = citations(&r.body);
        if !cites.is_empty() {
            let kinds: Vec<String> = cites.iter().map(|c| c.kind.to_string()).collect();
            let paths: Vec<String> = cites.iter().map(|c| c.path.clone()).collect();
            // A missing line goes in as 0, which no citation has, and comes out NULL.
            let lines: Vec<i64> = cites.iter().map(|c| c.line.unwrap_or(0)).collect();
            self.execute(
                "INSERT INTO links (rid, kind, to_path, to_line) \
                 SELECT ?, k, p, NULLIF(l, 0) FROM unnest(?::text[], ?::text[], ?::bigint[]) AS t(k, p, l) \
                 ON CONFLICT DO NOTHING",
                vec![rid.into(), kinds.into(), paths.into(), lines.into()],
            )
            .await?;
        }
        let mut files: Vec<&str> = cites.iter().map(|c| c.path.as_str()).collect();
        files.sort_unstable();
        files.dedup();
        self.execute(
            &docket_migration::index_item(),
            vec![files.join(" ").into(), rid.into()],
        )
        .await?;
        Ok(())
    }

    /// An event on an item, or on the project when rid is None.
    pub async fn event(
        &self,
        project: &str,
        rid: Option<i64>,
        kind: &str,
        note: Option<&str>,
        branch: Option<&str>,
        data: Option<&Json>,
    ) -> Result<(), DbErr> {
        self.touch_project(project);
        let given = data.filter(|d| d.as_object().is_some_and(|m| !m.is_empty()));
        let data = given.map_or(Value::Json(None), |d| json(d.clone()));
        let uid = format!(
            "{}-{:012}-{}-{:06x}",
            self.now,
            WRITTEN.fetch_add(1, Ordering::Relaxed),
            self.host,
            rand::random::<u32>() & 0x00ff_ffff
        );
        self.execute(
            "INSERT INTO events (uid, project, rid, at, host, branch, kind, note, data) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            vec![
                uid.into(),
                project.into(),
                rid.into(),
                self.now.clone().into(),
                self.host.clone().into(),
                branch.map(str::to_string).into(),
                kind.into(),
                note.map(str::to_string).into(),
                data,
            ],
        )
        .await?;
        if let Some(rid) = rid {
            let e = assignment::Event {
                kind: kind.to_string(),
                at: self.now.clone(),
                host: self.host.clone(),
                branch: branch.map(str::to_string),
                note: note.map(str::to_string),
                data: given.cloned(),
            };
            self.assign(rid, &e).await?;
        }
        Ok(())
    }

    /// The note of the item's open ask set, what it needs of the owner; refused when the owner
    /// holds no ask on it.
    pub async fn note_ask(&mut self, rid: i64, note: Option<&str>) -> Result<(), Failure> {
        let set = self
            .execute(
                "UPDATE assignments SET note=? WHERE rid=? AND ended_at IS NULL AND kind='ask'",
                vec![note.map(str::to_string).into(), rid.into()],
            )
            .await?;
        if set == 0 {
            let id = id_of(&self.conn, rid).await?.unwrap_or_default();
            return Err(Failure::Refused(format!(
                "{id} is not the owner's turn, so it has no note for the owner: ask it to hand it over."
            )));
        }
        self.touch(rid);
        Ok(())
    }

    /// The item's assignment rows moved as the event says, in the event's transaction.
    async fn assign(&self, rid: i64, e: &assignment::Event) -> Result<(), DbErr> {
        let open = assignments::open(&self.conn, rid).await?;
        let step = assignment::step(e, open.map(|(_, kind)| kind));
        if let (Some(end), Some((id, _))) = (&step.end, open) {
            assignments::end(&self.conn, id, &e.at, end, self.actor.as_deref()).await?;
        }
        if let Some((id, assignment::Kind::Claim)) = open {
            let held = assignments::land_of(&self.conn, id).await?;
            if let Some(l) = assignment::land(e, Some(assignment::Kind::Claim), held.as_ref()) {
                assignments::set_land(&self.conn, id, &l).await?;
            }
        }
        if let (Some(u), Some((id, _))) = (&step.usage, open) {
            assignments::report(&self.conn, id, u).await?;
        }
        if let Some(mut row) = step.open {
            row.actor.clone_from(&self.actor);
            assignments::insert(&self.conn, rid, &row).await?;
        }
        Ok(())
    }

    /// An item link set or removed. A related link is two rows, one each way, and is set or removed
    /// as both. The unique index never collides on item links, so it is checked.
    pub async fn set_link(
        &mut self,
        rid: i64,
        kind: &str,
        to_rid: i64,
        remove: bool,
    ) -> Result<(), DbErr> {
        self.set_link_row(rid, kind, to_rid, remove).await?;
        if kind == "related" {
            self.set_link_row(to_rid, kind, rid, remove).await?;
        }
        Ok(())
    }

    async fn set_link_row(
        &mut self,
        rid: i64,
        kind: &str,
        to_rid: i64,
        remove: bool,
    ) -> Result<(), DbErr> {
        if remove {
            self.execute(
                "DELETE FROM links WHERE rid=? AND kind=? AND to_rid=?",
                vec![rid.into(), kind.into(), to_rid.into()],
            )
            .await?;
        } else {
            let have: Option<i64> = scalar(
                &self.conn,
                "SELECT COUNT(*) FROM links WHERE rid=? AND kind=? AND to_rid=?",
                vec![rid.into(), kind.into(), to_rid.into()],
            )
            .await?;
            if have.unwrap_or(0) == 0 {
                self.execute(
                    "INSERT INTO links (rid, kind, to_rid) VALUES (?, ?, ?)",
                    vec![rid.into(), kind.into(), to_rid.into()],
                )
                .await?;
            }
        }
        self.touch(rid);
        Ok(())
    }

    /// The board version of each project written moved, of every project when none is named, then the
    /// change notice, then COMMIT. A read that follows the commit sees the new version and builds its
    /// boards again.
    pub async fn commit(self) -> Result<(), DbErr> {
        if !self.touched.is_empty() {
            let rids: Vec<i64> = self.touched.iter().copied().collect();
            let named: Vec<String> = column(
                &self.conn,
                "SELECT DISTINCT project FROM items WHERE rid = ANY(?)",
                vec![rids.into()],
            )
            .await?;
            self.projects().extend(named);
        }
        let touched_projects = self.projects().clone();
        let slugs: Vec<String> = touched_projects.iter().cloned().collect();
        docket_migration::bump_boards(&self.conn, &slugs).await?;
        let payload = crate::changes::payload(&touched_projects).replace('\'', "''");
        self.execute(&format!("NOTIFY {CHANNEL}, '{payload}'"), vec![])
            .await?;
        self.conn.commit().await
    }
}

impl From<Refused> for Failure {
    fn from(r: Refused) -> Self {
        Failure::Refused(r.0)
    }
}

impl From<DbErr> for Failure {
    fn from(e: DbErr) -> Self {
        Failure::Db(e)
    }
}

#[cfg(test)]
#[path = "tests/store.rs"]
mod tests;
