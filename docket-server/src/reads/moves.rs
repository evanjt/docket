//! A project's moves: its events joined to the item each moved, newest first.

use axum::Json;
use axum::extract::{Query, State};
use sea_orm::{DatabaseConnection, FromQueryResult};
use serde::Deserialize;
use serde_json::{Value, json};

use docket_core::word::kind_of_type;

use crate::reads::public::{Failure, internal, marks, member_counts, project_of, sql, word_of};
use crate::store::held;
use crate::verbs::graph::waits_where;

/// The characters of an ISO stamp that name its minute: `2026-10-02T09:00`.
const MINUTE: usize = 16;

#[derive(Deserialize)]
pub struct Moves {
    project: String,
    /// Event kinds to keep, separated by commas; every kind when absent.
    kinds: Option<String>,
    /// The newest this many minute groups; absent answers events, paged by `n` and `offset`.
    groups: Option<i64>,
    #[serde(default = "page")]
    n: i64,
    #[serde(default)]
    offset: i64,
}

fn page() -> i64 {
    200
}

#[derive(FromQueryResult)]
struct Moved {
    seq: i64,
    at: String,
    host: String,
    branch: Option<String>,
    kind: String,
    note: Option<String>,
    rid: i64,
    id: String,
    state: String,
    item_type: String,
    title: String,
}

/// The events of a project that moved an item, each with the item's id, title and word. With
/// `groups`, the newest that many minutes, each as its time and its verbs with the ids they moved;
/// without it, the events themselves, newest first.
///
/// # Errors
/// 404 for an unknown project.
pub async fn moves(
    State(db): State<DatabaseConnection>,
    Query(q): Query<Moves>,
) -> Result<Json<Value>, Failure> {
    project_of(&db, &q.project).await?;
    let kinds: Vec<String> = q
        .kinds
        .iter()
        .flat_map(|k| k.split(','))
        .filter(|k| !k.is_empty())
        .map(str::to_string)
        .collect();
    let mut values: Vec<sea_orm::Value> = vec![q.project.clone().into()];
    let kind_cond = if kinds.is_empty() {
        String::new()
    } else {
        values.extend(kinds.iter().map(|k| k.clone().into()));
        format!(" AND e.kind IN ({})", marks(kinds.len()))
    };
    let select = "SELECT e.seq, e.at, e.host, e.branch, e.kind, e.note, i.rid, i.id, i.state, \
                  i.type AS item_type, i.title FROM events e JOIN items i ON i.rid=e.rid";
    let statement = if let Some(n) = q.groups {
        let mut bound = values.clone();
        bound.push(q.project.clone().into());
        bound.extend(values.iter().skip(1).cloned());
        bound.push(n.max(0).into());
        sql(
            &format!(
                "{select} WHERE e.project=?{kind_cond} AND left(e.at, {MINUTE}) IN \
                 (SELECT DISTINCT left(e.at, {MINUTE}) AS m FROM events e WHERE e.project=? \
                  AND e.rid IS NOT NULL{kind_cond} ORDER BY m DESC LIMIT ?) \
                 ORDER BY e.at DESC, e.seq DESC"
            ),
            bound,
        )
    } else {
        values.push(q.n.max(0).into());
        values.push(q.offset.max(0).into());
        sql(
            &format!(
                "{select} WHERE e.project=?{kind_cond} ORDER BY e.at DESC, e.seq DESC \
                 LIMIT ? OFFSET ?"
            ),
            values,
        )
    };
    let rows = Moved::find_by_statement(statement)
        .all(&db)
        .await
        .map_err(|e| internal(&e))?;
    if q.groups.is_some() {
        return Ok(Json(grouped(&rows)));
    }
    Ok(Json(Value::Array(named(&db, &q.project, rows).await?)))
}

/// One minute of moves: the stamp of its newest event and each verb with the ids it moved.
struct Group {
    minute: String,
    at: String,
    verbs: Vec<(String, Vec<String>)>,
}

/// Events newest first, gathered by the minute they fell in: each verb with the ids it moved.
fn grouped(rows: &[Moved]) -> Value {
    let mut out: Vec<Group> = Vec::new();
    for e in rows {
        let minute = e.at.get(..MINUTE).unwrap_or(&e.at);
        if out.last().is_none_or(|g| g.minute != minute) {
            out.push(Group {
                minute: minute.to_string(),
                at: e.at.clone(),
                verbs: Vec::new(),
            });
        }
        let Some(group) = out.last_mut() else {
            continue;
        };
        if !group.verbs.iter().any(|v| v.0 == e.kind) {
            group.verbs.push((e.kind.clone(), Vec::new()));
        }
        if let Some(verb) = group.verbs.iter_mut().find(|v| v.0 == e.kind)
            && !verb.1.contains(&e.id)
        {
            verb.1.push(e.id.clone());
        }
    }
    Value::Array(
        out.into_iter()
            .map(|g| json!({ "at": g.at, "verbs": g.verbs }))
            .collect(),
    )
}

/// Each event with its item's id, title and status word.
async fn named(
    db: &DatabaseConnection,
    slug: &str,
    rows: Vec<Moved>,
) -> Result<Vec<Value>, Failure> {
    let mut rids: Vec<i64> = rows.iter().map(|r| r.rid).collect();
    rids.sort_unstable();
    rids.dedup();
    let holding = held(db, &rids).await.map_err(|e| internal(&e))?;
    let holds = crate::store::holds(db, &rids)
        .await
        .map_err(|e| internal(&e))?;
    let waiting = waits_where(
        db,
        &format!("d.rid IN ({})", marks(rids.len())),
        rids.iter().map(|r| (*r).into()).collect(),
    )
    .await
    .map_err(|e| internal(&e))?;
    let members = member_counts(db, slug).await.map_err(|e| internal(&e))?;
    Ok(rows
        .into_iter()
        .map(|e| {
            let word = word_of(
                &e.state,
                holding.get(&e.rid),
                holds.get(&e.rid).copied(),
                waiting.contains_key(&e.rid),
                kind_of_type(&e.item_type),
                members.get(&e.rid).copied().unwrap_or_default(),
            );
            json!({
                "seq": e.seq, "at": e.at, "host": e.host, "branch": e.branch, "kind": e.kind,
                "note": e.note, "id": e.id, "title": e.title, "word": word,
            })
        })
        .collect())
}
