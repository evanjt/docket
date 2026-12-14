use std::collections::HashMap;

use axum::Json;
use axum::http::StatusCode;
use sea_orm::{
    ConnectionTrait, DatabaseConnection, DbErr, EntityTrait, FromQueryResult, Statement,
};
use serde_json::{Map, Value, json};

use docket_core::assignment::{Held, HeldFields};
use docket_core::item::turn_of;
use docket_core::proposal::Hold;
use docket_core::stall::Wait;
use docket_core::word::{ItemType, Kind, PRIORITIES, Standing, kind_of_type};

use crate::entities::{item, project};
use crate::store::ITEMS_WITH_BODY;

pub type Failure = (StatusCode, Json<Value>);

pub fn failure(status: StatusCode, message: &str) -> Failure {
    (status, Json(json!({ "error": message })))
}

/// The query a request to another route would carry, for calling its handler in-process.
pub fn asked<T: serde::de::DeserializeOwned>(
    query: &serde_json::Value,
) -> Result<axum::extract::Query<T>, Failure> {
    serde_json::from_value(query.clone())
        .map(axum::extract::Query)
        .map_err(|e| failure(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()))
}

pub fn internal(e: &DbErr) -> Failure {
    failure(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string())
}

/// A raw statement, written with `?` marks, with its bound values.
pub fn sql(text: &str, values: Vec<sea_orm::Value>) -> Statement {
    docket_migration::statement(text, values)
}

/// `?,?,?` for a list of values, `NULL` when there are none, so `x IN (...)` matches nothing.
pub fn marks(n: usize) -> String {
    if n == 0 {
        return "NULL".to_string();
    }
    vec!["?"; n].join(",")
}

/// The keys holding questions: the one key questions are filed under.
pub fn decision_keys() -> Vec<String> {
    vec![ItemType::Question.key().to_string()]
}

/// A project by its slug.
///
/// # Errors
/// 404 when the slug is unknown.
pub async fn project_of(db: &DatabaseConnection, slug: &str) -> Result<project::Model, Failure> {
    project::Entity::find_by_id(slug)
        .one(db)
        .await
        .map_err(|e| internal(&e))?
        .ok_or_else(|| failure(StatusCode::NOT_FOUND, &format!("no project {slug}")))
}

/// An item by its id within a project.
///
/// # Errors
/// 400 when the text is not an id, 404 when the project holds no such item.
pub async fn item_of(
    db: &DatabaseConnection,
    slug: &str,
    id: &str,
) -> Result<item::Model, Failure> {
    let id = id.trim().to_uppercase();
    if !docket_core::search::is_id(&id) {
        return Err(failure(
            StatusCode::BAD_REQUEST,
            &format!("{id:?} is not an id: a key of one to three capitals and a number, like B14"),
        ));
    }
    let (key, num) = docket_core::text::split_id(&id)
        .map_err(|_| failure(StatusCode::BAD_REQUEST, &format!("{id:?} is not an id")))?;
    db.query_one_raw(sql(
        &format!("SELECT * FROM {ITEMS_WITH_BODY} items WHERE project=? AND key=? AND num=?"),
        vec![slug.into(), key.into(), num.into()],
    ))
    .await
    .and_then(|row| row.as_ref().map(crate::store::item_model).transpose())
    .map_err(|e| internal(&e))?
    .ok_or_else(|| failure(StatusCode::NOT_FOUND, &format!("no item {id} in {slug}")))
}

pub async fn id_of<C: ConnectionTrait>(db: &C, rid: i64) -> Result<Option<String>, DbErr> {
    crate::store::id_of(db, rid).await
}

pub use docket_core::member::Members;

#[derive(FromQueryResult)]
struct Placed {
    rid: i64,
    parent_rid: Option<i64>,
    state: String,
}

/// `{plan rid: its members, at any depth}` for every item that holds some. One flat read walked in
/// memory: a recursive query here was estimated at millions of rows and JIT-compiled on every call.
pub async fn member_counts<C: ConnectionTrait>(
    db: &C,
    slug: &str,
) -> Result<HashMap<i64, Members>, DbErr> {
    totals(db, "project=?", slug.into()).await
}

/// How many items under rid, at any depth, are open and how many are closed.
pub async fn member_count<C: ConnectionTrait>(db: &C, rid: i64) -> Result<Members, DbErr> {
    let mut all = totals(
        db,
        "project=(SELECT project FROM items WHERE rid=?)",
        rid.into(),
    )
    .await?;
    Ok(all.remove(&rid).unwrap_or_default())
}

async fn totals<C: ConnectionTrait>(
    db: &C,
    filter: &str,
    value: sea_orm::Value,
) -> Result<HashMap<i64, Members>, DbErr> {
    let stmt = sql(
        &format!("SELECT rid, parent_rid, state FROM items WHERE {filter}"),
        vec![value],
    );
    let rows: Vec<(i64, Option<i64>, bool)> = Placed::find_by_statement(stmt)
        .all(db)
        .await?
        .into_iter()
        .map(|p| (p.rid, p.parent_rid, p.state == "open"))
        .collect();
    Ok(docket_core::member::member_totals(&rows))
}

/// The status word of a row, the same on every surface: an open claim is its open assignment, read
/// with its job's end, an open ask the owner's turn, `waiting` whether its dependencies hold it and
/// `proposal` the proposal that holds it, as `store::holds_in` reads it.
pub fn word_of(
    state: &str,
    held: Option<&Held>,
    proposal: Option<Hold>,
    waiting: bool,
    kind: Kind,
    members: Members,
) -> &'static str {
    let claim = match held {
        Some(Held::Claim(c)) => Some(c.job_end()),
        _ => None,
    };
    let asked = matches!(held, Some(Held::Ask(_)));
    Standing::of(state, claim, waiting, turn_of(state, asked))
        .holding(kind, members.open, members.closed)
        .held_by(proposal)
        .word()
}

/// One row to print: what `public` needs beside the stored row.
pub struct Shaped {
    pub kind: Kind,
    pub row: item::Model,
    pub members: Members,
    pub tier: Option<usize>,
}

impl Shaped {
    /// A row with the priority it carries, its kind read from its type.
    #[must_use]
    pub fn of(row: item::Model, members: Members) -> Self {
        Self {
            kind: kind_of_type(&row.item_type),
            row,
            members,
            tier: None,
        }
    }
}

/// A row as `--json` prints it: ids instead of rids, with its word, priority, labels and the group
/// they name. A plan's word reads its `members`; `tier` overrides the item's own priority.
pub async fn public<C: ConnectionTrait>(
    db: &C,
    kind: Kind,
    row: item::Model,
    members: Members,
    tier: Option<usize>,
) -> Result<Map<String, Value>, DbErr> {
    let one = Shaped {
        kind,
        row,
        members,
        tier,
    };
    Ok(public_many(db, vec![one]).await?.pop().unwrap_or_default())
}

/// What a batch of rows needs from the database, each fact read once for all of them.
struct Facts {
    /// The id of each item a row names by rid: what supersedes it, and the plan it is under.
    ids: HashMap<i64, String>,
    releases: HashMap<i64, String>,
    areas: HashMap<i64, String>,
    waits: std::collections::BTreeMap<i64, Wait>,
    held: HashMap<i64, Held>,
    /// The proposal holding each row that one holds.
    holds: HashMap<i64, Hold>,
    /// Each row's own label names, then those of each plan above it, nearest first, each once.
    labels: HashMap<i64, Vec<String>>,
    /// The repositories each row changes: the nearest set a repo label names, walking up.
    repos: HashMap<i64, Vec<String>>,
}

async fn names<C: ConnectionTrait>(
    db: &C,
    text: &str,
    ids: Vec<i64>,
) -> Result<HashMap<i64, String>, DbErr> {
    let mut out = HashMap::new();
    for r in db.query_all_raw(sql(text, vec![ids.into()])).await? {
        out.insert(r.try_get_by_index(0)?, r.try_get_by_index(1)?);
    }
    Ok(out)
}

async fn facts<C: ConnectionTrait>(db: &C, rows: &[Shaped]) -> Result<Facts, DbErr> {
    let rids: Vec<i64> = rows.iter().map(|s| s.row.rid).collect();
    let mut named: Vec<i64> = rows
        .iter()
        .flat_map(|s| [s.row.superseded_by, s.row.parent_rid])
        .flatten()
        .collect();
    let mut releases: Vec<i64> = rows.iter().filter_map(|s| s.row.release_id).collect();
    let mut areas: Vec<i64> = rows.iter().map(|s| s.row.area_id).collect();
    for ids in [&mut named, &mut releases, &mut areas] {
        ids.sort_unstable();
        ids.dedup();
    }
    let ids = names(db, "SELECT rid, id FROM items WHERE rid = ANY(?)", named).await?;
    let releases = names(
        db,
        "SELECT id, name FROM releases WHERE id = ANY(?)",
        releases,
    )
    .await?;
    let areas = names(db, "SELECT id, name FROM areas WHERE id = ANY(?)", areas).await?;
    let waits =
        crate::verbs::graph::waits_where(db, "d.rid = ANY(?)", vec![rids.clone().into()]).await?;
    let held = crate::store::held(db, &rids).await?;
    let holds = crate::store::holds(db, &rids).await?;
    let mut chains: HashMap<i64, Vec<i64>> = HashMap::new();
    for r in db
        .query_all_raw(sql(
            "WITH RECURSIVE up(start, rid, parent, depth) AS ( \
               SELECT rid, rid, parent_rid, 0 FROM items WHERE rid = ANY(?) \
               UNION ALL SELECT up.start, p.rid, p.parent_rid, up.depth + 1 FROM up \
                 JOIN items p ON p.rid=up.parent WHERE up.depth < 1000) \
             SELECT start, rid FROM up ORDER BY start, depth",
            vec![rids.into()],
        ))
        .await?
    {
        let chain = chains.entry(r.try_get_by_index(0)?).or_default();
        let at: i64 = r.try_get_by_index(1)?;
        if !chain.contains(&at) {
            chain.push(at);
        }
    }
    let mut above: Vec<i64> = chains.values().flatten().copied().collect();
    above.sort_unstable();
    above.dedup();
    let mut own: HashMap<i64, Vec<String>> = HashMap::new();
    if !above.is_empty() {
        for r in db
            .query_all_raw(sql(
                "SELECT il.rid, l.name FROM item_labels il JOIN labels l ON l.id=il.label_id \
                 WHERE il.rid = ANY(?) ORDER BY l.name",
                vec![above.into()],
            ))
            .await?
        {
            own.entry(r.try_get_by_index(0)?)
                .or_default()
                .push(r.try_get_by_index(1)?);
        }
    }
    let mut labels = HashMap::new();
    let mut repos = HashMap::new();
    for (start, chain) in &chains {
        let mut carried: Vec<String> = Vec::new();
        for name in chain.iter().filter_map(|at| own.get(at)).flatten() {
            if !carried.contains(name) {
                carried.push(name.clone());
            }
        }
        labels.insert(*start, carried);
        let nearest = chain.iter().find_map(|at| {
            let found = own
                .get(at)
                .map(|mine| docket_core::label::repos_of(mine))
                .unwrap_or_default();
            (!found.is_empty()).then(|| found.into_iter().map(str::to_string).collect())
        });
        repos.insert(*start, nearest.unwrap_or_default());
    }
    Ok(Facts {
        ids,
        releases,
        areas,
        waits,
        held,
        holds,
        labels,
        repos,
    })
}

/// Rows in the `--json` shape, in their order, from a number of statements that does not grow with
/// the number of rows: each fact is read once for all of them.
pub async fn public_many<C: ConnectionTrait>(
    db: &C,
    rows: Vec<Shaped>,
) -> Result<Vec<Map<String, Value>>, DbErr> {
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let mut facts = facts(db, &rows).await?;
    let mut shaped = Vec::with_capacity(rows.len());
    for Shaped {
        kind,
        row,
        members,
        tier,
    } in rows
    {
        let wait = facts.waits.remove(&row.rid);
        let held = facts.held.remove(&row.rid);
        let labels = facts.labels.remove(&row.rid).unwrap_or_default();
        let repos = facts.repos.remove(&row.rid).unwrap_or_default();
        let mut out = Map::new();
        out.insert(
            "word".into(),
            json!(word_of(
                &row.state,
                held.as_ref(),
                facts.holds.get(&row.rid).copied(),
                wait.is_some(),
                kind,
                members
            )),
        );
        out.insert(
            "release".into(),
            json!(row.release_id.and_then(|id| facts.releases.get(&id))),
        );
        out.insert("area".into(), json!(facts.areas.get(&row.area_id)));
        out.insert("group".into(), json!(docket_core::label::group_of(&labels)));
        out.insert("repo".into(), json!(repos.first()));
        out.insert("repos".into(), json!(repos));
        out.insert("labels".into(), json!(labels));
        out.insert(
            "priority".into(),
            json!(tier.map_or(row.priority.as_str(), |t| PRIORITIES[t])),
        );
        out.insert(
            "superseded_by".into(),
            json!(row.superseded_by.and_then(|rid| facts.ids.get(&rid))),
        );
        out.insert(
            "parent".into(),
            json!(row.parent_rid.and_then(|rid| facts.ids.get(&rid))),
        );
        let fields = HeldFields::of(&row.state, held.as_ref());
        if let Value::Object(stored) =
            serde_json::to_value(StoredFields::of(row, fields, wait.as_ref())).unwrap_or_default()
        {
            out.extend(stored);
        }
        shaped.push(out);
    }
    Ok(shaped)
}

/// Rows of one project in their given order, each in the `--json` shape.
///
/// # Errors
/// The database.
pub async fn public_rows<C: ConnectionTrait>(
    db: &C,
    project: &project::Model,
    rows: Vec<item::Model>,
) -> Result<Vec<Value>, Failure> {
    let counts = member_counts(db, &project.slug)
        .await
        .map_err(|e| internal(&e))?;
    let shaped = rows
        .into_iter()
        .map(|row| Shaped {
            kind: kind_of_type(&row.item_type),
            members: counts.get(&row.rid).copied().unwrap_or_default(),
            row,
            tier: None,
        })
        .collect();
    Ok(public_many(db, shaped)
        .await
        .map_err(|e| internal(&e))?
        .into_iter()
        .map(Value::Object)
        .collect())
}

/// Items of a project by a raw `SELECT * FROM items WHERE project=? ...` tail, bound after the slug,
/// each with an empty body.
///
/// # Errors
/// The database.
pub async fn items_where<C: ConnectionTrait>(
    db: &C,
    slug: &str,
    tail: &str,
    values: Vec<sea_orm::Value>,
) -> Result<Vec<item::Model>, Failure> {
    let mut bound: Vec<sea_orm::Value> = vec![slug.into()];
    bound.extend(values);
    item::Model::find_by_statement(sql(
        &format!("SELECT * FROM items WHERE project=? {tail}"),
        bound,
    ))
    .all(db)
    .await
    .map_err(|e| internal(&e))
}

/// Refuses a value outside its choices, as the command's parser does.
///
/// # Errors
/// 400 naming the choices.
pub fn one_of(name: &str, value: Option<&str>, choices: &[&str]) -> Result<(), Failure> {
    match value {
        Some(v) if !choices.contains(&v) => Err(failure(
            StatusCode::BAD_REQUEST,
            &format!("{name}: choose from {}", choices.join(", ")),
        )),
        _ => Ok(()),
    }
}

/// The stored columns a list row carries under their own names, and what it waits on as its
/// dependencies hold it. The body is left out: only `/show` returns it.
#[derive(serde::Serialize)]
struct StoredFields {
    project: String,
    key: String,
    num: i64,
    id: String,
    title: String,
    state: String,
    #[serde(flatten)]
    held: HeldFields,
    wait_on: Option<String>,
    wait_ref: Option<String>,
    wait_since: Option<String>,
    decision: Option<String>,
    decided_at: Option<String>,
    resolution: Option<String>,
    complexity: Option<String>,
    #[serde(rename = "type")]
    item_type: String,
    opened_at: String,
    updated_at: String,
}

impl StoredFields {
    fn of(r: item::Model, held: HeldFields, wait: Option<&Wait>) -> Self {
        Self {
            project: r.project,
            key: r.key,
            num: r.num,
            id: r.id,
            title: r.title,
            state: r.state,
            held,
            wait_on: wait.map(|w| w.on.to_string()),
            wait_ref: wait.map(|w| w.id.clone()),
            wait_since: wait.map(|w| w.since.clone()),
            decision: r.decision,
            decided_at: r.decided_at,
            resolution: r.resolution,
            complexity: r.complexity,
            item_type: r.item_type,
            opened_at: r.opened_at,
            updated_at: r.updated_at,
        }
    }
}
