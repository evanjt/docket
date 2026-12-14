use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header::AUTHORIZATION};
use serde_json::{Value, json};
use tower::ServiceExt;

use docket_migration::scratch::Scratch;

use crate::app;
use crate::auth::Keys;

const SLUG: &str = "o/p";

async fn scratch() -> (Scratch, Router) {
    let db = Scratch::new(4).await;
    db.seed(&format!(
        "INSERT INTO projects (slug, created_at, updated_at) VALUES ('{SLUG}', 'c', 'u');
         INSERT INTO items (rid, project, key, num, title, state, resolution, type, opened_at, updated_at) VALUES
           (1, '{SLUG}', 'A', 1, 'lay the kiln', 'done', 'fired', 'plan', 'o', 'u'),
           (2, '{SLUG}', 'A', 2, 'glaze the bowls', 'done', 'fired', 'plan', 'o', 'u'),
           (3, '{SLUG}', 'T', 1, 'stack the wood', 'done', 'stacked', 'task', 'o', 'u');"
    ))
    .await;
    let keys = Keys::parse("alpha owner alphakey\nbeta agent betakey").unwrap();
    let router = app(&db.db, keys);
    (db, router)
}

async fn send(app: &Router, method: Method, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let mut req = Request::builder()
        .method(method)
        .uri(uri)
        .header(AUTHORIZATION, "Bearer betakey");
    let body = match body {
        Some(v) => {
            req = req.header("content-type", "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let resp = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn record(app: &Router, published: &str, plans: &[&str]) -> (StatusCode, Value) {
    let body = json!({
        "project": SLUG,
        "published": published,
        "work": "c".repeat(40),
        "plans": plans,
    });
    send(app, Method::POST, "/do/publication", Some(body)).await
}

fn shas(out: &Value) -> Vec<(String, Value)> {
    out["publications"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            (
                p["published"].as_str().unwrap().to_string(),
                p["plans"].clone(),
            )
        })
        .collect()
}

#[tokio::test]
async fn test_publications_are_recorded_and_listed_newest_first() {
    let (_db, app) = scratch().await;
    let (status, out) = send(
        &app,
        Method::GET,
        &format!("/publications?project={SLUG}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out, json!({ "project": SLUG, "publications": [] }));

    let (old, new) = ("a".repeat(40), "b".repeat(40));
    let (status, out) = record(&app, &old, &["A1"]).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    let (status, out) = record(&app, &new, &["A2", "A1", "A2"]).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out["publications"][0]["work"], "c".repeat(40));

    let (_, listed) = send(
        &app,
        Method::GET,
        &format!("/publications?project={SLUG}"),
        None,
    )
    .await;
    assert_eq!(
        shas(&listed),
        [(new, json!(["A1", "A2"])), (old, json!(["A1"]))]
    );
}

#[tokio::test]
async fn test_a_published_sha_is_recorded_once_and_the_first_row_stands() {
    let (_db, app) = scratch().await;
    let sha = "a".repeat(40);
    record(&app, &sha, &["A1"]).await;
    let (status, out) = record(&app, &sha, &["A2"]).await;
    assert_eq!(status, StatusCode::CONFLICT, "{out}");
    assert_eq!(
        out["refused"],
        format!("{sha} is recorded as published in {SLUG} already")
    );
    let (_, listed) = send(
        &app,
        Method::GET,
        &format!("/publications?project={SLUG}"),
        None,
    )
    .await;
    assert_eq!(shas(&listed), [(sha, json!(["A1"]))]);
}

#[tokio::test]
async fn test_a_publication_names_full_shas_and_only_plans_of_its_project() {
    let (_db, app) = scratch().await;
    let (status, out) = record(&app, "abc1234", &[]).await;
    assert_eq!(status, StatusCode::CONFLICT, "{out}");
    assert_eq!(
        out["refused"],
        "the published commit is a full sha of 40 or 64 lowercase hex digits, not 'abc1234'"
    );
    let (status, out) = record(&app, &"a".repeat(40), &["T1"]).await;
    assert_eq!(status, StatusCode::CONFLICT, "{out}");
    assert_eq!(
        out["refused"],
        "T1 is a task, and a publication covers plans"
    );
    let (status, _) = record(&app, &"a".repeat(40), &["A9"]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = send(&app, Method::GET, "/publications?project=no/such", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (_, listed) = send(
        &app,
        Method::GET,
        &format!("/publications?project={SLUG}"),
        None,
    )
    .await;
    assert_eq!(shas(&listed).len(), 0);
}

#[tokio::test]
async fn test_a_publication_moves_each_done_items_leading_sha_it_replaces_onto_its_commit() {
    let (db, app) = scratch().await;
    let (old, other, published) = ("1".repeat(40), "2".repeat(40), "f".repeat(40));
    db.seed(&format!(
        "INSERT INTO items (rid, project, key, num, title, state, resolution, type, opened_at, updated_at) VALUES
           (4, '{SLUG}', 'T', 2, 'cut the clay', 'done', '{} landed', 'task', 'o', 'u'),
           (5, '{SLUG}', 'T', 3, 'trim the rims', 'done', '{} landed', 'task', 'o', 'u'),
           (6, '{SLUG}', 'T', 4, 'wedge the clay', 'open', NULL, 'task', 'o', 'u');",
        &old[..7],
        &other[..10],
    ))
    .await;
    let body = json!({
        "project": SLUG,
        "published": published,
        "work": published,
        "replaces": [old],
    });
    let (status, out) = send(&app, Method::POST, "/do/publication", Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    let (_, shown) = send(&app, Method::GET, &format!("/show/T2?project={SLUG}"), None).await;
    assert_eq!(shown["resolution"], format!("{} landed", &published[..7]));
    let (_, shown) = send(&app, Method::GET, &format!("/show/T3?project={SLUG}"), None).await;
    assert_eq!(shown["resolution"], format!("{} landed", &other[..10]));
}

#[tokio::test]
async fn test_a_publication_replaces_only_onto_its_own_commit() {
    let (_db, app) = scratch().await;
    let body = json!({
        "project": SLUG,
        "published": "f".repeat(40),
        "work": "f".repeat(40),
        "replaces": ["abc"],
    });
    let (status, out) = send(&app, Method::POST, "/do/publication", Some(body)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{out}");
}

#[tokio::test]
async fn test_uncovered_lists_closed_plans_no_publication_covers_with_their_resolutions() {
    let (_db, app) = scratch().await;
    let uri = format!("/publications?project={SLUG}&uncovered=true");
    let (_, out) = send(&app, Method::GET, &uri, None).await;
    let ids: Vec<&str> = out["uncovered"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["A1", "A2"]);

    record(&app, &"a".repeat(40), &["A1"]).await;
    let (_, out) = send(&app, Method::GET, &uri, None).await;
    assert_eq!(out["uncovered"].as_array().unwrap().len(), 1);
    assert_eq!(out["uncovered"][0]["id"], "A2");

    let (_, plain) = send(
        &app,
        Method::GET,
        &format!("/publications?project={SLUG}"),
        None,
    )
    .await;
    assert!(plain.get("uncovered").is_none());
}

/// The one text column of each row a query returns.
async fn texts(db: &Scratch, text: &str) -> Vec<String> {
    use sea_orm::ConnectionTrait;
    db.db
        .query_all_raw(crate::store::sql(text, vec![]))
        .await
        .unwrap()
        .iter()
        .map(|r| r.try_get_by_index::<String>(0).unwrap())
        .collect()
}

async fn resolved(app: &Router, repo: &str, shas: &[&str]) -> Value {
    let uri = format!(
        "/squashed?project={SLUG}&repo={repo}&sha={}",
        shas.join(",")
    );
    let (status, out) = send(app, Method::GET, &uri, None).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    out["found"].clone()
}

#[tokio::test]
async fn test_a_publication_stores_each_commit_it_replaced_and_each_submodule_pair() {
    let (db, app) = scratch().await;
    let published = "f".repeat(40);
    let body = json!({
        "project": SLUG,
        "published": published,
        "work": published,
        "replaces": ["1".repeat(40), "2".repeat(40), "3".repeat(40)],
        "moved": [
            {"old": "1".repeat(40), "new": published, "behind": 2},
            {"old": "3".repeat(40), "new": published, "behind": 0},
        ],
        "inner": [{"path": "glaze", "replaces": [
            {"old": "4".repeat(40), "new": "e".repeat(40), "behind": 0},
        ]}],
    });
    let (status, out) = send(&app, Method::POST, "/do/publication", Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    let rows = texts(
        &db,
        "SELECT repo || ' ' || left(old_sha, 1) || ' ' || left(new_sha, 1) || ' ' \
             || COALESCE(behind::text, '-') || ' ' || (publication_id IS NOT NULL)::text \
             FROM squash_map ORDER BY repo, old_sha",
    )
    .await;
    assert_eq!(
        rows,
        [
            ". 1 f 2 true",
            ". 2 f - true",
            ". 3 f 0 true",
            "glaze 4 e 0 true",
        ]
    );
    let found = resolved(&app, ".", &[&"1".repeat(10), &"3".repeat(40)]).await;
    assert_eq!(found[0]["into"], published);
    assert_eq!(found[0]["exact"], false);
    assert_eq!(found[0]["behind"], 2);
    assert_eq!(found[1]["exact"], true);
    let found = resolved(&app, "glaze", &[&"4".repeat(7)]).await;
    assert_eq!(found[0]["into"], "e".repeat(40));
}

#[tokio::test]
async fn test_a_sha_squashed_twice_resolves_to_the_newest_and_an_unknown_one_to_none() {
    let (_db, app) = scratch().await;
    for (old, new, behind) in [('1', 'a', 1), ('a', 'b', 0)] {
        let published = new.to_string().repeat(40);
        let body = json!({
            "project": SLUG,
            "published": published,
            "work": published,
            "replaces": [old.to_string().repeat(40)],
            "moved": [{"old": old.to_string().repeat(40), "new": published, "behind": behind}],
        });
        let (status, out) = send(&app, Method::POST, "/do/publication", Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{out}");
    }
    let found = resolved(&app, ".", &[&"1".repeat(12), &"9".repeat(12)]).await;
    let found = found.as_array().unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["sha"], "1".repeat(12));
    assert_eq!(found[0]["old"], "1".repeat(40));
    assert_eq!(found[0]["into"], "b".repeat(40));
    assert_eq!(found[0]["squashes"], 2);
    assert_eq!(found[0]["behind"], 1);
    assert_eq!(found[0]["exact"], false);
    let uri = format!("/squashed?project={SLUG}&sha=xyz");
    let (status, _) = send(&app, Method::GET, &uri, None).await;
    assert_eq!(status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn test_a_backfill_records_only_the_commits_the_map_lacks_and_names_their_publication() {
    let (db, app) = scratch().await;
    let published = "a".repeat(40);
    let body = json!({
        "project": SLUG,
        "published": published,
        "work": published,
        "moved": [{"old": "1".repeat(40), "new": published, "behind": 0}],
    });
    send(&app, Method::POST, "/do/publication", Some(body)).await;
    let body = json!({
        "project": SLUG,
        "repo": ".",
        "moved": [
            {"old": "1".repeat(40), "new": "b".repeat(40), "behind": 0},
            {"old": "2".repeat(40), "new": published, "behind": 1},
        ],
    });
    let (status, out) = send(&app, Method::POST, "/do/squashed", Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out["recorded"], 1);
    let rows = texts(
        &db,
        "SELECT left(old_sha, 1) || left(new_sha, 1) || (publication_id IS NOT NULL)::text \
             FROM squash_map ORDER BY old_sha",
    )
    .await;
    assert_eq!(rows, ["1atrue", "2atrue"]);
}
