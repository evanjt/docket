//! Anchors: `POST /do/anchor` records the commit an item's citations were read at, one row per
//! repository with each citation's text; `POST /do/anchor-check` records what a check found; `GET
//! /anchors` returns the anchors of the items asked, of a proposal's tree, or of every open item.
//! The client reads git; the server only keeps what it was told.

use std::collections::{BTreeMap, HashSet};

use axum::Json;
use axum::extract::{Extension, Query, State};
use sea_orm::{ConnectionTrait, DatabaseConnection, DbErr};
use serde::Deserialize;
use serde_json::json;

use docket_core::anchor::{Checked, Cited};
use docket_core::api::{Anchor, AnchorCheckRequest, AnchorRequest, Anchored, Moved};
use docket_core::member::descendants;
use docket_core::publication::check_sha;

use crate::auth::Caller;
use crate::store::{ITEMS_WITH_BODY, item_of, items, json, project, sql};
use crate::verbs::graph::parent_ties;
use crate::verbs::view::item_view;
use crate::verbs::{Call, Failure};

const ANCHORS_OF: &str = "SELECT rid, repo, sha, at, cites, checked_at, checked_head, drift \
                          FROM anchors WHERE rid IN (SELECT rid FROM items WHERE project=?) \
                          ORDER BY rid, repo";

/// Record an item's anchors, replacing every one it had, and log `anchored`.
///
/// # Errors
/// 404 for an unknown item, 409 for a sha that is no full commit, a repository named twice or none.
pub async fn anchor(
    State(db): State<DatabaseConnection>,
    Extension(caller): Extension<Caller>,
    Json(req): Json<AnchorRequest>,
) -> Result<Json<Moved>, Failure> {
    if req.anchors.is_empty() {
        return Err(Failure::Refused(format!(
            "an anchor of {} names no repository",
            req.id
        )));
    }
    let mut seen = HashSet::new();
    for a in &req.anchors {
        check_sha("anchored", &a.sha)?;
        if !seen.insert(a.repo.as_str()) {
            return Err(Failure::Refused(format!(
                "an anchor of {} names {} twice",
                req.id, a.repo
            )));
        }
    }
    let call = Call::begin(&db, &caller, &req.common).await?;
    let r = call.item(&req.id).await?;
    call.tx
        .execute("DELETE FROM anchors WHERE rid=?", vec![r.rid.into()])
        .await?;
    for a in &req.anchors {
        call.tx
            .execute(
                "INSERT INTO anchors (rid, repo, sha, at, cites) VALUES (?, ?, ?, ?, ?)",
                vec![
                    r.rid.into(),
                    a.repo.clone().into(),
                    a.sha.clone().into(),
                    call.ctx.now.clone().into(),
                    json(json!(a.cites)),
                ],
            )
            .await?;
    }
    let note = req
        .anchors
        .iter()
        .map(|a| format!("{} {}", a.repo, &a.sha[..a.sha.len().min(10)]))
        .collect::<Vec<_>>()
        .join(", ");
    call.tx
        .event(
            &call.slug,
            Some(r.rid),
            "anchored",
            Some(&note),
            Some(call.branch()),
            None,
        )
        .await?;
    let row = call.tx.fresh(r.rid).await?;
    let done = call.commit().await?;
    Ok(Json(Moved {
        item: item_view(&done.db, &row).await?,
    }))
}

/// Record what a check found of one anchor: the head it read and every citation not unchanged.
///
/// # Errors
/// 404 for an unknown item, 409 when the item has no anchor in that repository at that commit.
pub async fn check(
    State(db): State<DatabaseConnection>,
    Extension(caller): Extension<Caller>,
    Json(req): Json<AnchorCheckRequest>,
) -> Result<Json<Moved>, Failure> {
    check_sha("checked", &req.head)?;
    let call = Call::begin(&db, &caller, &req.common).await?;
    let r = call.item(&req.id).await?;
    let drift: Vec<&Checked> = req
        .drift
        .iter()
        .filter(|c| c.drift != docket_core::anchor::Drift::Unchanged)
        .collect();
    let set = call
        .tx
        .execute(
            "UPDATE anchors SET checked_at=?, checked_head=?, drift=? WHERE rid=? AND repo=? AND sha=?",
            vec![
                call.ctx.now.clone().into(),
                req.head.clone().into(),
                json(json!(drift)),
                r.rid.into(),
                req.repo.clone().into(),
                req.sha.clone().into(),
            ],
        )
        .await?;
    if set == 0 {
        return Err(Failure::Refused(format!(
            "{} has no anchor in {} at {}: it was anchored again since, so check it again",
            r.id, req.repo, req.sha
        )));
    }
    let counts = docket_core::anchor::counts(drift.iter().map(|c| &c.drift));
    call.tx
        .event(
            &call.slug,
            Some(r.rid),
            "anchored",
            Some(&format!("checked {}: {counts}", req.repo)),
            Some(call.branch()),
            Some(&json!({ "checked": req.head })),
        )
        .await?;
    let row = call.tx.fresh(r.rid).await?;
    let done = call.commit().await?;
    Ok(Json(Moved {
        item: item_view(&done.db, &row).await?,
    }))
}

/// An item's anchors as `docket show` reads them: each repository's commit, when it was recorded,
/// and the last recorded check, without the citations.
///
/// # Errors
/// The database.
pub async fn brief<C: ConnectionTrait>(c: &C, rid: i64) -> Result<Vec<Anchor>, DbErr> {
    let mut out = Vec::new();
    for r in c
        .query_all_raw(sql(
            "SELECT repo, sha, at, checked_at, checked_head, drift FROM anchors WHERE rid=? ORDER BY repo",
            vec![rid.into()],
        ))
        .await?
    {
        let drift: Option<serde_json::Value> = r.try_get_by_index(5)?;
        out.push(Anchor {
            repo: r.try_get_by_index(0)?,
            sha: r.try_get_by_index(1)?,
            at: r.try_get_by_index(2)?,
            cites: Vec::new(),
            checked_at: r.try_get_by_index(3)?,
            checked_head: r.try_get_by_index(4)?,
            drift: drift.and_then(|d| serde_json::from_value(d).ok()),
        });
    }
    Ok(out)
}

#[derive(Deserialize)]
pub struct AnchorsQuery {
    project: String,
    /// Items by id, comma-separated.
    #[serde(default)]
    ids: Option<String>,
    /// A plan whose whole tree is read, the plan with it.
    #[serde(default)]
    under: Option<String>,
}

/// Every anchor of the project's items, by rid.
async fn anchors_of<C: ConnectionTrait>(
    c: &C,
    slug: &str,
) -> Result<BTreeMap<i64, Vec<Anchor>>, DbErr> {
    let mut out: BTreeMap<i64, Vec<Anchor>> = BTreeMap::new();
    for r in c.query_all_raw(sql(ANCHORS_OF, vec![slug.into()])).await? {
        let rid: i64 = r.try_get_by_index(0)?;
        let cites: serde_json::Value = r.try_get_by_index(4)?;
        let drift: Option<serde_json::Value> = r.try_get_by_index(7)?;
        out.entry(rid).or_default().push(Anchor {
            repo: r.try_get_by_index(1)?,
            sha: r.try_get_by_index(2)?,
            at: r.try_get_by_index(3)?,
            cites: serde_json::from_value::<Vec<Cited>>(cites).unwrap_or_default(),
            checked_at: r.try_get_by_index(5)?,
            checked_head: r.try_get_by_index(6)?,
            drift: drift.and_then(|d| serde_json::from_value(d).ok()),
        });
    }
    Ok(out)
}

/// `GET /anchors`: the items asked by `ids`, or a plan and its whole tree by `under`, or with
/// neither every open item with an anchor, each with its anchors; an item asked by id is returned
/// with no anchors when it has none.
///
/// # Errors
/// 404 for an unknown project or item.
pub async fn list(
    State(db): State<DatabaseConnection>,
    Query(q): Query<AnchorsQuery>,
) -> Result<Json<Vec<Anchored>>, Failure> {
    project(&db, &q.project).await?;
    let mut anchors = anchors_of(&db, &q.project).await?;
    let mut rids: Vec<i64> = Vec::new();
    let named = q
        .ids
        .iter()
        .flat_map(|ids| ids.split(','))
        .map(str::trim)
        .filter(|i| !i.is_empty());
    for id in named {
        rids.push(item_of(&db, &q.project, id).await?.rid);
    }
    if let Some(plan) = q.under.as_deref().filter(|p| !p.is_empty()) {
        let top = item_of(&db, &q.project, plan).await?.rid;
        let mut under: Vec<i64> = descendants(&parent_ties(&db, &q.project).await?, top)
            .into_iter()
            .collect();
        under.sort_unstable();
        rids.push(top);
        rids.extend(under);
    }
    let every = q.ids.is_none() && q.under.is_none();
    if !every && rids.is_empty() {
        return Ok(Json(Vec::new()));
    }
    let mut values: Vec<sea_orm::Value> = vec![q.project.clone().into()];
    let which = if every {
        "state='open' AND rid IN (SELECT rid FROM anchors)".to_string()
    } else {
        values.extend(rids.iter().map(|r| (*r).into()));
        format!("rid IN ({})", vec!["?"; rids.len()].join(", "))
    };
    let rows = items(
        &db,
        &format!(
            "SELECT * FROM {ITEMS_WITH_BODY} items WHERE project=? AND {which} ORDER BY key, num"
        ),
        values,
    )
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for i in rows {
        out.push(Anchored {
            anchors: anchors.remove(&i.rid).unwrap_or_default(),
            id: i.id,
            state: i.state,
            body: i.body,
            updated_at: i.updated_at,
        });
    }
    Ok(Json(out))
}
