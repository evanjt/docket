//! A project's publications: `GET /publications` lists them newest first, the first being where the
//! next squash starts, and `POST /do/publication` records one a squash wrote. The rows are the
//! server's; a client only posts and reads them.

use std::collections::HashSet;

use axum::extract::{Extension, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use sea_orm::{ConnectionTrait, DatabaseConnection, FromQueryResult};

use docket_core::api::{PublicationRequest, Publications, UncoveredPlan};
use docket_core::publication::{Publication, check_sha};
use docket_core::remap::Map;
use docket_core::squashed::{Moved, WORK_REPO};
use docket_core::word::ItemType;

use crate::auth::Caller;
use crate::store::{Tx, item_of, project, scalar, sql};
use crate::verbs::Failure;

const LIST: &str = "SELECT p.published_sha, p.work_sha, p.created_at, \
                    COALESCE((SELECT array_agg(i.id ORDER BY i.id) FROM publication_plans pp \
                      JOIN items i ON i.rid=pp.rid WHERE pp.publication=p.id), '{}') AS plans \
                    FROM publications p WHERE p.project=? ORDER BY p.created_at DESC, p.id DESC";
const UNCOVERED: &str = "SELECT p.id, COALESCE(array_agg(c.resolution) \
                           FILTER (WHERE c.state='done' AND c.resolution IS NOT NULL), '{}') AS resolutions \
                         FROM items p LEFT JOIN items c ON c.parent_rid=p.rid \
                         WHERE p.project=? AND p.type='plan' AND p.state='done' \
                           AND NOT EXISTS (SELECT 1 FROM publication_plans pp WHERE pp.rid=p.rid) \
                           AND NOT EXISTS (SELECT 1 FROM items o WHERE o.parent_rid=p.rid \
                                           AND o.state NOT IN ('done','dropped')) \
                         GROUP BY p.rid, p.key, p.num, p.id ORDER BY p.key, p.num";
const RECORDED: &str = "SELECT COUNT(*) FROM publications WHERE project=? AND published_sha=?";
const RECORD: &str = "INSERT INTO publications (project, published_sha, work_sha, created_at) \
                      VALUES (?, ?, ?, ?) RETURNING id";
const COVERS: &str = "INSERT INTO publication_plans (publication, rid) VALUES (?, ?) \
                      ON CONFLICT DO NOTHING";

pub fn router() -> Router<DatabaseConnection> {
    Router::new()
        .route("/publications", get(read))
        .route("/do/publication", post(record))
}

#[derive(FromQueryResult)]
struct Row {
    published_sha: String,
    work_sha: String,
    created_at: String,
    plans: Vec<String>,
}

pub(crate) async fn listed<C: ConnectionTrait>(c: &C, slug: &str) -> Result<Publications, Failure> {
    let rows = c.query_all_raw(sql(LIST, vec![slug.into()])).await?;
    let publications = rows
        .iter()
        .map(|r| {
            Row::from_query_result(r, "").map(|r| Publication {
                published: r.published_sha,
                work: r.work_sha,
                plans: r.plans,
                created_at: r.created_at,
            })
        })
        .collect::<Result<_, _>>()?;
    Ok(Publications {
        project: slug.to_string(),
        publications,
        uncovered: Vec::new(),
    })
}

#[derive(FromQueryResult)]
struct Plan {
    id: String,
    resolutions: Vec<String>,
}

async fn uncovered<C: ConnectionTrait>(c: &C, slug: &str) -> Result<Vec<UncoveredPlan>, Failure> {
    let rows = c.query_all_raw(sql(UNCOVERED, vec![slug.into()])).await?;
    let mut plans = Vec::new();
    for r in &rows {
        let p = Plan::from_query_result(r, "")?;
        plans.push(UncoveredPlan {
            id: p.id,
            resolutions: p.resolutions,
        });
    }
    Ok(plans)
}

#[derive(serde::Deserialize)]
pub struct Reading {
    project: String,
    #[serde(default)]
    uncovered: bool,
}

/// A project's publications, newest first; with `uncovered=true` also the closed plans no
/// publication covers.
///
/// # Errors
/// 404 for an unknown project.
pub async fn read(
    State(db): State<DatabaseConnection>,
    Query(q): Query<Reading>,
) -> Result<Json<Publications>, Failure> {
    project(&db, &q.project).await?;
    let mut out = listed(&db, &q.project).await?;
    if q.uncovered {
        out.uncovered = uncovered(&db, &q.project).await?;
    }
    Ok(Json(out))
}

/// One publication recorded; the project's publications as they stand after, newest first. Any
/// key may record one. Each done or dropped item whose resolution leads with a commit the
/// publication replaces is moved onto the published commit: the squash rewrote that commit into it.
///
/// # Errors
/// 404 for an unknown project or plan, 409 for a sha that is not a full one, an item that is no
/// plan, or a published sha recorded already.
pub async fn record(
    State(db): State<DatabaseConnection>,
    Extension(caller): Extension<Caller>,
    Json(req): Json<PublicationRequest>,
) -> Result<Json<Publications>, Failure> {
    check_sha("published", &req.published)?;
    check_sha("work", &req.work)?;
    for old in &req.replaces {
        check_sha("replaced", old)?;
    }
    crate::squashed::check(&req.moved)?;
    for i in &req.inner {
        crate::squashed::check(&i.replaces)?;
    }
    let slug = req.common.project.clone();
    let mut tx = Tx::begin(&db, &caller.host).await?;
    tx.touch_project(&slug);
    tx.project(&slug).await?;
    let recorded: Option<i64> = scalar(
        &tx.conn,
        RECORDED,
        vec![slug.clone().into(), req.published.clone().into()],
    )
    .await?;
    if recorded.unwrap_or(0) > 0 {
        return Err(Failure::Refused(format!(
            "{} is recorded as published in {slug} already",
            req.published
        )));
    }
    let mut rids = Vec::new();
    for id in &req.plans {
        let plan = item_of(&tx.conn, &slug, id).await?;
        if plan.item_type != ItemType::Plan {
            return Err(Failure::Refused(format!(
                "{} is a {}, and a publication covers plans",
                plan.id,
                plan.item_type.as_str()
            )));
        }
        rids.push(plan.rid);
    }
    let id: i64 = scalar(
        &tx.conn,
        RECORD,
        vec![
            slug.clone().into(),
            req.published.clone().into(),
            req.work.into(),
            tx.now.clone().into(),
        ],
    )
    .await?
    .ok_or(sea_orm::DbErr::RecordNotInserted)?;
    for rid in rids {
        tx.execute(COVERS, vec![id.into(), rid.into()]).await?;
    }
    let onto: Vec<(String, String)> = req
        .replaces
        .iter()
        .map(|old| (old.clone(), req.published.clone()))
        .collect();
    crate::verbs::remap::apply(&mut tx, &slug, &Map::from_pairs(&onto), false).await?;
    let mut moved = req.moved.clone();
    let named: HashSet<&str> = req.moved.iter().map(|m| m.old.as_str()).collect();
    moved.extend(
        req.replaces
            .iter()
            .filter(|old| !named.contains(old.as_str()))
            .map(|old| Moved {
                old: old.clone(),
                new: req.published.clone(),
                behind: None,
            }),
    );
    crate::squashed::store(&tx, &slug, WORK_REPO, &moved, Some(id)).await?;
    for i in &req.inner {
        crate::squashed::store(&tx, &slug, &i.path, &i.replaces, Some(id)).await?;
    }
    let out = listed(&tx.conn, &slug).await?;
    tx.commit().await?;
    Ok(Json(out))
}

#[cfg(test)]
#[path = "tests/publications.rs"]
mod tests;
