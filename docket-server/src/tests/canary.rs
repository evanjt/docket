use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header::AUTHORIZATION};
use serde_json::{Value, json};
use tower::ServiceExt;

use docket_migration::scratch::Scratch;

use crate::app;
use crate::auth::Keys;

const SLUG: &str = "o/p";

async fn scratch(skills: &str) -> (Scratch, Router) {
    let db = Scratch::new(4).await;
    db.seed(&format!(
        "INSERT INTO projects (slug, skills, created_at, updated_at) \
         VALUES ('{SLUG}', '{skills}', 'c', 'u')"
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

async fn post(app: &Router, body: Value) -> (StatusCode, Value) {
    let mut body = body;
    body["project"] = json!(SLUG);
    body["branch"] = json!("main");
    send(app, Method::POST, "/do/canary", Some(body)).await
}

async fn runs(app: &Router) -> Value {
    let (status, out) = send(app, Method::GET, &format!("/canary?project={SLUG}"), None).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    out
}

#[tokio::test]
async fn test_a_posted_canary_run_is_read_back_with_its_wall_time() {
    let (_db, app) = scratch("{}").await;
    let queued =
        json!({ "step": "queued", "head": "aaaa111", "replaced": "9999000", "machine": "kiln" });
    assert_eq!(post(&app, queued).await.0, StatusCode::OK);
    let ran = json!({ "step": "passed", "head": "aaaa111", "wall": 580, "machine": "kiln" });
    assert_eq!(post(&app, ran).await.0, StatusCode::OK);
    let out = runs(&app).await;
    assert_eq!(out["last"]["head"], "aaaa111");
    assert_eq!(out["last"]["step"], "passed");
    assert_eq!(out["last"]["wall"], 580);
    assert_eq!(out["last"]["machine"], "kiln");
    let steps: Vec<&str> = out["runs"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["step"].as_str())
        .collect();
    assert_eq!(steps, ["passed", "queued"]);
    assert_eq!(out["runs"][1]["replaced"], "9999000");
    let (_, status) = send(&app, Method::GET, &format!("/status?project={SLUG}"), None).await;
    assert_eq!(status["canary"], out["last"]);
}

#[tokio::test]
async fn test_a_canary_step_outside_its_choices_or_with_no_head_is_refused() {
    let (_db, app) = scratch("{}").await;
    let (status, out) = post(&app, json!({ "step": "skipped", "head": "aaaa111" })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        out["error"],
        "step is one of queued, passed, failed, not 'skipped'"
    );
    let (status, _) = post(&app, json!({ "step": "passed", "head": " " })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(runs(&app).await["last"], Value::Null);
}

#[tokio::test]
async fn test_a_landed_head_with_no_verdict_past_stall_after_shows_a_stall_line() {
    let (db, app) = scratch(r#"{"canary": "make suite", "stall_after": "15"}"#).await;
    db.seed(&format!(
        "INSERT INTO events (uid, project, rid, at, host, branch, kind, note, data) VALUES \
         ('c1', '{SLUG}', NULL, '2026-01-01T00:00:00Z', 'alpha', 'main', 'canary', NULL, \
          '{{\"step\": \"queued\", \"head\": \"bbbb2222\"}}')"
    ))
    .await;
    let (status, out) = send(
        &app,
        Method::GET,
        &format!("/next/stalls?project={SLUG}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let line = out["stalls"][0].as_str().unwrap_or_default();
    assert!(
        line.starts_with("the head bbbb222 landed ")
            && line.ends_with(" and has no canary verdict"),
        "{out}"
    );
    let ran = json!({ "step": "failed", "head": "bbbb2222", "wall": 61 });
    assert_eq!(post(&app, ran).await.0, StatusCode::OK);
    let (_, out) = send(
        &app,
        Method::GET,
        &format!("/next/stalls?project={SLUG}"),
        None,
    )
    .await;
    assert_eq!(out["stalls"], json!([]));
}

#[tokio::test]
async fn test_no_canary_fact_gives_no_canary_stall_line() {
    let (db, app) = scratch(r#"{"stall_after": "15"}"#).await;
    db.seed(&format!(
        "INSERT INTO events (uid, project, rid, at, host, branch, kind, note, data) VALUES \
         ('c1', '{SLUG}', NULL, '2026-01-01T00:00:00Z', 'alpha', 'main', 'canary', NULL, \
          '{{\"step\": \"queued\", \"head\": \"bbbb2222\"}}')"
    ))
    .await;
    let (_, out) = send(
        &app,
        Method::GET,
        &format!("/next/stalls?project={SLUG}"),
        None,
    )
    .await;
    assert_eq!(out["stalls"], json!([]));
}

#[tokio::test]
async fn test_status_carries_the_median_run_time_of_recent_passing_runs() {
    let (_db, app) = scratch("{}").await;
    let (_, out) = send(&app, Method::GET, &format!("/status?project={SLUG}"), None).await;
    assert!(out["canary_trend"].is_null(), "{out}");
    for wall in [600, 660, 900] {
        let ran = json!({ "step": "passed", "head": "aaaa111", "wall": wall });
        assert_eq!(post(&app, ran).await.0, StatusCode::OK);
    }
    let failed = json!({ "step": "failed", "head": "bbbb222", "wall": 9000 });
    assert_eq!(post(&app, failed).await.0, StatusCode::OK);
    let (status, out) = send(&app, Method::GET, &format!("/status?project={SLUG}"), None).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out["canary_trend"]["recent"], 660);
    assert!(out["canary_trend"]["before"].is_null(), "{out}");
}
