//! The squash map: `POST /do/publication` writes a row for every commit a squash replaced,
//! `POST /do/squashed` adds the rows a backfill placed, and `GET /squashed` resolves a sha through
//! any number of squashes to the newest commit carrying its work.

use axum::extract::{Extension, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use sea_orm::{ConnectionTrait, DatabaseConnection, FromQueryResult, Value};

use docket_core::api::{SquashedRecorded, SquashedRequest, Squashes};
use docket_core::publication::check_sha;
use docket_core::squashed::{Moved, Row, Squash, WORK_REPO};

use crate::auth::Caller;
use crate::store::{Tx, project, sql};
use crate::verbs::Failure;

/// The most rows one insert carries.
const BATCH: usize = 500;
/// The most squashes a sha is followed through; a longer chain is a loop.
const MOST_SQUASHES: usize = 256;

const BY_PREFIX: &str = "SELECT old_sha, new_sha, behind FROM squash_map \
                         WHERE project=? AND repo=? AND old_sha LIKE ? ORDER BY old_sha LIMIT 2";
const BY_SHA: &str = "SELECT old_sha, new_sha, behind FROM squash_map \
                      WHERE project=? AND repo=? AND old_sha=?";
const ROWS: &str = "SELECT m.repo, m.old_sha, m.new_sha, m.behind, m.at, p.published_sha \
                    FROM squash_map m LEFT JOIN publications p ON p.id = m.publication_id \
                    WHERE m.project=? ORDER BY m.repo, m.old_sha";

pub fn router() -> Router<DatabaseConnection> {
    Router::new()
        .route("/squashed", get(read))
        .route("/do/squashed", post(record))
}

/// Refuses a pair whose shas are not full ones or whose distance is negative.
///
/// # Errors
/// As `check_sha`, or a negative distance.
pub(crate) fn check(moved: &[Moved]) -> Result<(), Failure> {
    for m in moved {
        check_sha("replaced", &m.old)?;
        check_sha("replacing", &m.new)?;
        if m.behind.is_some_and(|b| b < 0) {
            return Err(Failure::Refused(format!(
                "{} sits {} commits from its group's end, which is no distance",
                m.old,
                m.behind.unwrap_or_default()
            )));
        }
    }
    Ok(())
}

/// The pairs written into the map where it holds no row for the old commit yet; how many were.
/// A row names `publication` when given, else the publication whose commit is its new one.
///
/// # Errors
/// The database fails.
pub(crate) async fn store(
    tx: &Tx,
    slug: &str,
    repo: &str,
    moved: &[Moved],
    publication: Option<i64>,
) -> Result<usize, Failure> {
    let mut written = 0;
    for chunk in moved.chunks(BATCH) {
        let mut rows = Vec::with_capacity(chunk.len());
        let mut values: Vec<Value> = Vec::with_capacity(chunk.len() * 9);
        for m in chunk {
            rows.push(
                "(?, ?, ?, ?, COALESCE(?, (SELECT id FROM publications \
                 WHERE project=? AND published_sha=?)), ?, ?)",
            );
            values.extend([
                slug.into(),
                repo.into(),
                m.old.clone().into(),
                m.new.clone().into(),
                publication.into(),
                slug.into(),
                m.new.clone().into(),
                tx.now.clone().into(),
                m.behind.into(),
            ]);
        }
        let text = format!(
            "INSERT INTO squash_map (project, repo, old_sha, new_sha, publication_id, at, behind) \
             VALUES {} ON CONFLICT DO NOTHING",
            rows.join(", ")
        );
        written += usize::try_from(tx.execute(&text, values).await?).unwrap_or(usize::MAX);
    }
    Ok(written)
}

#[derive(FromQueryResult)]
struct Step {
    old_sha: String,
    new_sha: String,
    behind: Option<i64>,
}

/// Where one sha went, `None` when the map does not hold it or a short sha names two rows.
async fn resolve<C: ConnectionTrait>(
    c: &C,
    slug: &str,
    repo: &str,
    sha: &str,
) -> Result<Option<Squash>, Failure> {
    let first = c
        .query_all_raw(sql(
            BY_PREFIX,
            vec![slug.into(), repo.into(), format!("{sha}%").into()],
        ))
        .await?;
    let [row] = first.as_slice() else {
        return Ok(None);
    };
    let step = Step::from_query_result(row, "")?;
    let mut out = Squash {
        sha: sha.to_string(),
        old: step.old_sha.clone(),
        into: step.new_sha,
        exact: step.behind == Some(0),
        behind: step.behind,
        squashes: 1,
    };
    let mut seen = vec![step.old_sha];
    while out.squashes < MOST_SQUASHES && !seen.contains(&out.into) {
        let next = c
            .query_one_raw(sql(
                BY_SHA,
                vec![slug.into(), repo.into(), out.into.clone().into()],
            ))
            .await?;
        let Some(row) = next else { break };
        let step = Step::from_query_result(&row, "")?;
        seen.push(step.old_sha);
        out.into = step.new_sha;
        out.exact &= step.behind == Some(0);
        out.behind = out.behind.zip(step.behind).map(|(a, b)| a + b);
        out.squashes += 1;
    }
    Ok(Some(out))
}

#[derive(serde::Deserialize)]
pub struct Reading {
    project: String,
    #[serde(default)]
    repo: Option<String>,
    /// One sha or several separated by commas, each at least seven hex digits.
    sha: String,
}

/// Each asked sha the map holds, resolved to the newest commit it went into.
///
/// # Errors
/// 404 for an unknown project, 409 for a sha that is not seven to 64 lowercase hex digits.
pub async fn read(
    State(db): State<DatabaseConnection>,
    Query(q): Query<Reading>,
) -> Result<Json<Squashes>, Failure> {
    project(&db, &q.project).await?;
    let repo = q.repo.filter(|r| !r.is_empty());
    let repo = repo.as_deref().unwrap_or(WORK_REPO);
    let mut found = Vec::new();
    for sha in q.sha.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let hex = sha
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if !hex || !(7..=64).contains(&sha.len()) {
            return Err(Failure::Refused(format!(
                "a sha to resolve is seven to 64 lowercase hex digits, not {sha}"
            )));
        }
        found.extend(resolve(&db, &q.project, repo, sha).await?);
    }
    Ok(Json(Squashes {
        project: q.project,
        repo: repo.to_string(),
        found,
    }))
}

/// The rows a backfill placed, recorded where the map holds none for the old commit. Any key may
/// record them.
///
/// # Errors
/// 404 for an unknown project, 409 for a sha that is not a full one or a negative distance.
pub async fn record(
    State(db): State<DatabaseConnection>,
    Extension(caller): Extension<Caller>,
    Json(req): Json<SquashedRequest>,
) -> Result<Json<SquashedRecorded>, Failure> {
    check(&req.moved)?;
    let slug = req.common.project.clone();
    let repo = if req.repo.is_empty() {
        WORK_REPO
    } else {
        req.repo.as_str()
    };
    let tx = Tx::begin(&db, &caller.host).await?;
    tx.touch_project(&slug);
    tx.project(&slug).await?;
    let recorded = store(&tx, &slug, repo, &req.moved, None).await?;
    tx.commit().await?;
    Ok(Json(SquashedRecorded {
        project: slug,
        recorded,
    }))
}

#[derive(FromQueryResult)]
struct Stored {
    repo: String,
    old_sha: String,
    new_sha: String,
    behind: Option<i64>,
    at: String,
    published_sha: Option<String>,
}

/// Every row of a project's map, by repo then old sha, as the dump carries them.
///
/// # Errors
/// The database fails.
pub(crate) async fn rows<C: ConnectionTrait>(c: &C, slug: &str) -> Result<Vec<Row>, Failure> {
    let found = c.query_all_raw(sql(ROWS, vec![slug.into()])).await?;
    found
        .iter()
        .map(|r| {
            Stored::from_query_result(r, "")
                .map(|s| Row {
                    repo: s.repo,
                    old: s.old_sha,
                    new: s.new_sha,
                    behind: s.behind,
                    published: s.published_sha,
                    at: s.at,
                })
                .map_err(Failure::from)
        })
        .collect()
}
