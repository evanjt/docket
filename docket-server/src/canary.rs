//! A project's canary runs: `POST /do/canary` records a head queued after a landing, or a run's
//! verdict on it with its wall time and machine, as a project event; `GET /canary` reads the recent
//! ones back, newest first, with the newest verdict among them.

use axum::extract::{Extension, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use sea_orm::{ConnectionTrait, DatabaseConnection, FromQueryResult};
use serde_json::{Map, Value, json};

use docket_core::api::{CanaryRequest, CanaryRuns};
use docket_core::canary::{self, KIND, Run, STEPS};

use crate::auth::Caller;
use crate::facts::InProject;
use crate::store::{Tx, project, sql};
use crate::verbs::{Failure, choice, given};

/// The canary events a read takes, newest first: enough to hold the newest landed head and every
/// verdict since, at one run per landed batch.
const RECENT: i64 = 50;

pub fn router() -> Router<DatabaseConnection> {
    Router::new()
        .route("/canary", get(read))
        .route("/do/canary", post(record))
}

#[derive(FromQueryResult)]
struct Row {
    at: String,
    data: Option<Value>,
}

/// The project's newest canary events, newest first. An event whose data names no head is skipped.
///
/// # Errors
/// The database.
pub async fn recent<C: ConnectionTrait>(c: &C, slug: &str) -> Result<Vec<Run>, Failure> {
    events(c, slug, None).await
}

/// The project's passing runs recorded at or after `from`, a docket stamp, newest first.
///
/// # Errors
/// The database.
pub async fn passed_since<C: ConnectionTrait>(
    c: &C,
    slug: &str,
    from: &str,
) -> Result<Vec<Run>, Failure> {
    let runs = events(c, slug, Some(from)).await?;
    Ok(runs.into_iter().filter(|r| r.step == "passed").collect())
}

async fn events<C: ConnectionTrait>(
    c: &C,
    slug: &str,
    from: Option<&str>,
) -> Result<Vec<Run>, Failure> {
    // A bounded read takes every event in its window; the unbounded read takes the newest few.
    let (bound, limit) = match from {
        Some(_) => (" AND at >= ?", 100_000),
        None => ("", RECENT),
    };
    let mut args: Vec<sea_orm::Value> = vec![slug.into()];
    args.extend(from.map(Into::into));
    let rows = Row::find_by_statement(sql(
        &format!(
            "SELECT at, data FROM events WHERE project=? AND kind='{KIND}'{bound} \
             ORDER BY at DESC, seq DESC LIMIT {limit}"
        ),
        args,
    ))
    .all(c)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            let d = r.data?;
            let text = |k: &str| d.get(k).and_then(Value::as_str).map(str::to_string);
            Some(Run {
                head: text("head").filter(|h| !h.is_empty())?,
                step: text("step")?,
                at: r.at,
                wall: d.get("wall").and_then(Value::as_i64),
                replaced: text("replaced"),
                machine: text("machine"),
            })
        })
        .collect())
}

/// `GET /canary`: the recent canary events and the newest verdict.
///
/// # Errors
/// 404 for an unknown project.
pub async fn read(
    State(db): State<DatabaseConnection>,
    Query(q): Query<InProject>,
) -> Result<Json<CanaryRuns>, Failure> {
    project(&db, &q.project).await?;
    let runs = recent(&db, &q.project).await?;
    let last = canary::last_verdict(&runs).cloned();
    Ok(Json(CanaryRuns {
        project: q.project,
        runs,
        last,
    }))
}

/// `POST /do/canary`: one canary step recorded on the project.
///
/// # Errors
/// 400 for a step outside its choices, no head or a negative wall time, 404 for an unknown project.
pub async fn record(
    State(db): State<DatabaseConnection>,
    Extension(caller): Extension<Caller>,
    Json(req): Json<CanaryRequest>,
) -> Result<Json<CanaryRuns>, Failure> {
    choice("step", Some(&req.step), STEPS)?;
    let head = req.head.trim();
    if head.is_empty() {
        return Err(Failure::Invalid("a canary step names its head".into()));
    }
    if req.wall.is_some_and(|w| w < 0) {
        return Err(Failure::Invalid(
            "a canary's wall time is not negative".into(),
        ));
    }
    let slug = req.common.project.clone();
    let tx = Tx::begin(&db, &caller.host).await?;
    tx.project(&slug).await?;
    let mut data = Map::new();
    data.insert("step".into(), json!(req.step));
    data.insert("head".into(), json!(head));
    let mut put = |k: &str, v: Option<&str>| {
        if let Some(v) = given(v.map(str::trim)) {
            data.insert(k.into(), json!(v));
        }
    };
    put("replaced", req.replaced.as_deref());
    put("machine", req.machine.as_deref());
    if let Some(w) = req.wall {
        data.insert("wall".into(), json!(w));
    }
    let note = Run {
        head: head.to_string(),
        step: req.step.clone(),
        wall: req.wall,
        machine: given(req.machine.as_deref()).map(str::to_string),
        ..Run::default()
    }
    .summary();
    tx.event(
        &slug,
        None,
        KIND,
        Some(&note),
        req.common.branch.as_deref(),
        Some(&Value::Object(data)),
    )
    .await?;
    let runs = recent(&tx.conn, &slug).await?;
    tx.commit().await?;
    let last = canary::last_verdict(&runs).cloned();
    Ok(Json(CanaryRuns {
        project: slug,
        runs,
        last,
    }))
}

#[cfg(test)]
#[path = "tests/canary.rs"]
mod tests;
