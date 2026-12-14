//! `/proposals`: the owner's digest of every proposal, one row each with its stage derived from
//! what hangs under it, and the held tree `show` prints for one.

use std::collections::{BTreeMap, HashMap, HashSet};

use axum::Json;
use axum::extract::{Query, State};
use sea_orm::{ConnectionTrait, DatabaseConnection};
use serde::Deserialize;
use serde_json::{Value, json};

use docket_core::item::Item;
use docket_core::member::{descendants, parents};
use docket_core::proposal::{Shape, Stage, stage};

use crate::store::{self, items, sql};
use crate::verbs::Failure;
use crate::verbs::graph::parent_ties;

#[derive(Deserialize)]
pub struct ProposalsQuery {
    project: String,
    area: Option<String>,
    stage: Option<String>,
    #[serde(default)]
    drifted: bool,
    #[serde(default)]
    declined: bool,
    #[serde(default)]
    lodged: bool,
}

/// One proposal's row of the proposals table.
struct Entry {
    rid: i64,
    shelved_until: Option<String>,
    lodged_at: Option<String>,
}

/// The order item kinds are counted in.
const KINDS: &[&str] = &["T", "B", "I", "Q", "A", "R"];

/// The first sentence of the body's `**Value.**` section, none when it has none.
fn value_of(body: &str) -> Option<String> {
    let rest = body.split("**Value.**").nth(1)?;
    let text: String = rest
        .lines()
        .skip_while(|l| l.trim().is_empty())
        .take_while(|l| !l.trim().is_empty() && !l.trim_start().starts_with("**"))
        .collect::<Vec<_>>()
        .join(" ");
    let text = text.trim();
    let end = text
        .char_indices()
        .find(|&(i, c)| c == '.' && text[i + 1..].chars().next().is_none_or(char::is_whitespace))
        .map_or(text.len(), |(i, _)| i + 1);
    let sentence = text[..end].trim();
    (!sentence.is_empty()).then(|| sentence.to_string())
}

/// The counts of what is under a proposal, by kind in `KINDS` order.
fn counts(tree: &[&Item]) -> Vec<Value> {
    let mut by: BTreeMap<&str, u64> = BTreeMap::new();
    for i in tree.iter().filter(|i| i.state != "dropped") {
        *by.entry(i.key.as_str()).or_default() += 1;
    }
    let mut keys: Vec<&str> = KINDS
        .iter()
        .copied()
        .filter(|k| by.contains_key(k))
        .collect();
    keys.extend(by.keys().filter(|k| !KINDS.contains(k)));
    keys.into_iter()
        .map(|k| json!({ "key": k, "n": by[k] }))
        .collect()
}

/// The anchor of a proposal: its commit, when it was taken and the drift its last check found, by
/// kind of drift.
async fn anchor_of<C: ConnectionTrait>(c: &C, rid: i64) -> Result<Value, Failure> {
    let rows = c
        .query_all_raw(sql(
            "SELECT sha, at, drift, repo FROM anchors WHERE rid=? ORDER BY repo",
            vec![rid.into()],
        ))
        .await?;
    let mut drift: BTreeMap<String, u64> = BTreeMap::new();
    let mut first: Option<(String, String, String)> = None;
    for r in &rows {
        let repo: String = r.try_get_by_index(3)?;
        let sha: String = r.try_get_by_index(0)?;
        let at: String = r.try_get_by_index(1)?;
        let found: Option<Value> = r.try_get_by_index(2)?;
        for d in found.iter().filter_map(Value::as_array).flatten() {
            let kind = d["drift"].as_str().unwrap_or("changed");
            *drift.entry(kind.to_string()).or_default() += 1;
        }
        first.get_or_insert((repo, sha, at));
    }
    Ok(first.map_or(
        Value::Null,
        |(repo, sha, at)| json!({ "repo": repo, "sha": sha, "at": at, "drift": drift }),
    ))
}

/// The open items each item waits on, by the waiting item's rid.
async fn waits_of<C: ConnectionTrait>(
    c: &C,
    slug: &str,
) -> Result<HashMap<i64, Vec<String>>, Failure> {
    let mut waits: HashMap<i64, Vec<String>> = HashMap::new();
    for r in c
        .query_all_raw(sql(
            "SELECT d.rid, o.id FROM dependencies d JOIN items o ON o.rid=d.on_rid \
             WHERE o.project=? AND o.state='open' ORDER BY d.rid, o.rid",
            vec![slug.into()],
        ))
        .await?
    {
        waits
            .entry(r.try_get_by_index(0)?)
            .or_default()
            .push(r.try_get_by_index(1)?);
    }
    Ok(waits)
}

/// The items under a proposal with their word, what each waits on and their depth below it.
fn held_tree(
    tree: &[&Item],
    up: &HashMap<i64, i64>,
    waits: &HashMap<i64, Vec<String>>,
    root: i64,
) -> Vec<Value> {
    tree.iter()
        .map(|i| {
            let depth = std::iter::successors(up.get(&i.rid), |r| up.get(*r))
                .take_while(|r| **r != root)
                .count();
            let waits_on = waits.get(&i.rid).cloned().unwrap_or_default();
            let word = match i.state.as_str() {
                "open" if waits_on.is_empty() => "open",
                "open" => "waiting",
                other => other,
            };
            json!({ "id": i.id, "key": i.key, "title": i.title, "state": i.state,
                    "word": word, "waits_on": waits_on, "depth": depth })
        })
        .collect()
}

/// Every proposal of the project with its stage, counts, anchor and held tree, oldest first.
async fn rows_of<C: ConnectionTrait>(c: &C, slug: &str) -> Result<Vec<(Item, Value)>, Failure> {
    let all = items(
        c,
        &format!(
            "SELECT * FROM {} items WHERE project=?",
            store::ITEMS_WITH_BODY
        ),
        vec![slug.into()],
    )
    .await?;
    let by_rid: HashMap<i64, &Item> = all.iter().map(|i| (i.rid, i)).collect();
    let entries: Vec<Entry> = {
        let rows = c
            .query_all_raw(sql(
                "SELECT p.rid, p.shelved_until, p.lodged_at FROM proposals p JOIN items i ON i.rid=p.rid \
                 WHERE i.project=?",
                vec![slug.into()],
            ))
            .await?;
        rows.iter()
            .map(|r| {
                Ok(Entry {
                    rid: r.try_get_by_index(0)?,
                    shelved_until: r.try_get_by_index(1)?,
                    lodged_at: r.try_get_by_index(2)?,
                })
            })
            .collect::<Result<_, sea_orm::DbErr>>()?
    };
    let explored: HashSet<i64> = store::column::<_, i64>(
        c,
        "SELECT e.rid FROM explorations e JOIN items i ON i.rid=e.rid WHERE i.project=?",
        vec![slug.into()],
    )
    .await?
    .into_iter()
    .collect();
    let ties = parent_ties(c, slug).await?;
    let waits = waits_of(c, slug).await?;
    let up = parents(&ties);
    let mut out = Vec::new();
    for e in entries {
        let Some(&p) = by_rid.get(&e.rid) else {
            continue;
        };
        let under = descendants(&ties, e.rid);
        let tree: Vec<&Item> = {
            let mut t: Vec<&Item> = under
                .iter()
                .filter_map(|r| by_rid.get(r).copied())
                .collect();
            t.sort_by_key(|i| i.rid);
            t
        };
        let live: Vec<&&Item> = tree.iter().filter(|i| i.state != "dropped").collect();
        let anchor = anchor_of(c, e.rid).await?;
        let shape = Shape {
            members: live.len() as u64,
            anchored: !anchor.is_null(),
            explored_open: live
                .iter()
                .filter(|i| explored.contains(&i.rid) && i.state == "open")
                .count() as u64,
            explored_closed: live
                .iter()
                .filter(|i| explored.contains(&i.rid) && i.state == "done")
                .count() as u64,
            shelved: e.shelved_until.is_some(),
        };
        let held_tree = held_tree(&tree, &up, &waits, e.rid);
        let state = stage(&shape);
        out.push((
            p.clone(),
            json!({
                "id": p.id, "title": p.title, "state": p.state,
                "stage": state, "shelved_until": e.shelved_until, "lodged_at": e.lodged_at,
                "counts": counts(&tree),
                "explored": { "open": shape.explored_open, "closed": shape.explored_closed },
                "anchor": anchor, "value": value_of(&p.body),
                "reason": (p.state == "dropped").then(|| p.resolution.clone()),
                "opened_at": p.opened_at, "tree": held_tree,
            }),
        ));
    }
    out.sort_by(|a, b| (&a.0.opened_at, a.0.rid).cmp(&(&b.0.opened_at, b.0.rid)));
    Ok(out)
}

/// What `show` adds to a proposal: its stage and its held tree, none for any other item.
///
/// # Errors
/// The database.
pub async fn detail_of<C: ConnectionTrait>(c: &C, slug: &str, rid: i64) -> Result<Value, Failure> {
    Ok(rows_of(c, slug)
        .await?
        .into_iter()
        .find(|(p, _)| p.rid == rid)
        .map_or(
            Value::Null,
            |(_, row)| json!({ "stage": row["stage"], "tree": row["tree"] }),
        ))
}

/// `/proposals`: the project's open proposals not lodged, grouped by area and oldest first, with
/// the stage each has reached; `declined` lists the dropped ones with their reason and `lodged` the
/// lodged ones with their release and date.
///
/// # Errors
/// 404 for an unknown project, 409 for a stage that is none.
pub async fn proposals(
    State(db): State<DatabaseConnection>,
    Query(q): Query<ProposalsQuery>,
) -> Result<Json<Value>, Failure> {
    store::project(&db, &q.project).await?;
    if let Some(s) = q.stage.as_deref()
        && ![
            Stage::Sketch,
            Stage::Drafted,
            Stage::Exploring,
            Stage::Explored,
            Stage::Shelved,
        ]
        .iter()
        .any(|w| w.word() == s)
    {
        return Err(Failure::Refused(format!(
            "no stage {s}: sketch, drafted, exploring, explored or shelved."
        )));
    }
    let mut out = Vec::new();
    for (p, mut row) in rows_of(&db, &q.project).await? {
        let lodged = row["lodged_at"].is_string();
        let wanted = if q.declined {
            p.state == "dropped"
        } else if q.lodged {
            lodged && p.state != "dropped"
        } else {
            !lodged && p.state == "open"
        };
        let area = crate::verbs::areas::name_of(&db, p.area_id).await?;
        let drifted = row["anchor"]["drift"]
            .as_object()
            .is_some_and(|d| !d.is_empty());
        if !wanted
            || q.area.as_ref().is_some_and(|a| area.as_ref() != Some(a))
            || q.stage.as_ref().is_some_and(|s| row["stage"] != *s)
            || (q.drifted && !drifted)
        {
            continue;
        }
        row["area"] = json!(area);
        row["release"] = json!(crate::verbs::releases::name_of(&db, p.release_id).await?);
        out.push(row);
    }
    out.sort_by(|a, b| {
        a["area"]
            .as_str()
            .unwrap_or("~")
            .cmp(b["area"].as_str().unwrap_or("~"))
    });
    Ok(Json(Value::Array(out)))
}
