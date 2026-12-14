use std::collections::BTreeMap;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header::AUTHORIZATION};
use tower::ServiceExt;

use docket_core::dump::{DumpPage, files};
use docket_migration::scratch::Scratch;
use docket_server::app;
use docket_server::auth::Keys;

use super::*;

async fn call(
    app: &Router,
    method: Method,
    uri: &str,
    body: Option<serde_json::Value>,
) -> serde_json::Value {
    let mut req = Request::builder()
        .method(method)
        .uri(uri)
        .header(AUTHORIZATION, "Bearer k");
    if body.is_some() {
        req = req.header("content-type", "application/json");
    }
    let body = body.map_or_else(Body::empty, |v| Body::from(v.to_string()));
    let resp = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let out = serde_json::from_slice(&bytes).unwrap_or_default();
    assert_eq!(status, StatusCode::OK, "{uri}: {out}");
    out
}

async fn full_page(app: &Router) -> DumpPage {
    serde_json::from_value(call(app, Method::GET, "/dump?since=0", None).await).unwrap()
}

/// A database with waits, links, a replacement, citations, event data and non-ASCII text.
async fn seeded() -> (Router, Scratch) {
    let db = Scratch::new(2).await;
    db.seed(
        "INSERT INTO projects (slug, skills, remotes, created_at, updated_at) VALUES \
         ('o/p', '{\"merge\": \"r\u{e9}base\"}', '[\"git@example.com:o/p.git\"]', 'c', 'u')",
    )
    .await;
    let app = app(&db.db, Keys::parse("box owner k").unwrap());
    let steps = [
        ("releases", json!({"action": "add", "name": "1.0.0"})),
        ("releases", json!({"action": "add", "name": "1.1.0"})),
        ("releases", json!({"action": "ship", "name": "1.0.0"})),
        (
            "areas",
            json!({"action": "add", "name": "pantry", "about": "dry goods", "priority": "high"}),
        ),
        (
            "areas",
            json!({"action": "add", "name": "archive", "about": "closed work"}),
        ),
        (
            "new",
            json!({"key": "B", "title": "Crust \u{e9}", "release": "1.1.0", "body": "- **Evidence.** `src/crust.ts:3` and `tests/crust_test.rs`.\n- **Principles.** Serves A1#1.\n"}),
        ),
        ("new", json!({"key": "B", "title": "Old pace"})),
        (
            "new",
            json!({"key": "Q", "title": "One cache or two", "release": "current"}),
        ),
        (
            "new",
            json!({"key": "A", "title": "Shelves", "area": "pantry", "body": "- **Principles.**\n  1. One owner.\n- **Evidence.** `src/crust.ts:1`\n"}),
        ),
        ("new", json!({"key": "A", "title": "Recording"})),
        ("parent", json!({"a": ["B1"], "plan": "A1"})),
        ("link", json!({"a": ["B2"], "kind": "origin", "b": "Q1"})),
        ("link", json!({"a": ["A1"], "kind": "related", "b": "A2"})),
        (
            "label",
            json!({"action": "add", "id": "A1", "name": "area:shelf", "about": "what stands on the shelves"}),
        ),
        (
            "label",
            json!({"action": "add", "id": "B1", "name": "crumbly"}),
        ),
        ("wait", json!({"id": "B1", "on": "Q1"})),
        ("drop", json!({"id": "B2", "superseded_by": "B1"})),
        ("new", json!({"key": "B", "title": "After shelves"})),
        ("wait", json!({"id": "B3", "on": "A1"})),
        ("dep", json!({"id": "B3", "on": ["B1"]})),
        ("answer", json!({"id": "Q1", "decision": "Two"})),
        ("start", json!({"id": "Q1"})),
        (
            "close",
            json!({"id": "Q1", "resolution": "opened B1", "gates": "passed: all"}),
        ),
        ("propose", json!({"id": "A2"})),
        (
            "new",
            json!({"key": "I", "title": "How deep the pantry goes", "parent": "A2"}),
        ),
        ("explore", json!({"id": "I1"})),
        (
            "shelve",
            json!({"id": "A2", "until": "2099-01-01", "note": "after the thaw"}),
        ),
        (
            "anchor",
            json!({"id": "I1", "anchors": [
                {"repo": ".", "sha": "0123456789abcdef0123456789abcdef01234567",
                 "cites": [{"path": "src/crust.ts", "line": 3, "lines": ["let crust = 1;"]}]},
                {"repo": "docs", "sha": "89abcdef0123456789abcdef0123456789abcdef", "cites": []},
            ]}),
        ),
    ];
    for (verb, mut body) in steps {
        body["project"] = json!("o/p");
        if verb == "new" && body.get("area").is_none() {
            body["area"] = json!("pantry");
        }
        call(&app, Method::POST, &format!("/do/{verb}"), Some(body)).await;
    }
    db.seed("UPDATE areas SET history = TRUE WHERE name = 'archive'")
        .await;
    (app, db)
}

fn write_all(repo: &Path, page: &DumpPage) {
    for (path, text) in files(page, |_| None) {
        tree::write(repo, &path, &text).unwrap();
    }
}

fn as_map(page: &DumpPage) -> BTreeMap<String, String> {
    files(page, |_| None).into_iter().collect()
}

/// Each assignment row, every column but its id.
async fn attempts(db: &Scratch) -> Vec<serde_json::Value> {
    let rows = db
        .db
        .query_all_raw(docket_migration::statement(
            "SELECT to_jsonb(a) - 'id' - 'rid' || jsonb_build_object('item', i.id) \
             FROM assignments a JOIN items i USING (rid) ORDER BY i.id, a.id",
            vec![],
        ))
        .await
        .unwrap();
    rows.iter()
        .map(|r| r.try_get_by_index::<serde_json::Value>(0).unwrap())
        .collect()
}

/// Each dependency as `(item, item depended on, when it was added)`.
async fn dependencies(db: &Scratch) -> Vec<serde_json::Value> {
    db.db
        .query_all_raw(docket_migration::statement(
            "SELECT jsonb_build_array(w.id, o.id, d.created_at) FROM dependencies d \
             JOIN items w ON w.rid = d.rid JOIN items o ON o.rid = d.on_rid ORDER BY 1",
            vec![],
        ))
        .await
        .unwrap()
        .iter()
        .map(|r| r.try_get_by_index::<serde_json::Value>(0).unwrap())
        .collect()
}

/// Each row of a table keyed by item, as JSON with its item id and no rid.
async fn rows_of(db: &Scratch, table: &str) -> Vec<serde_json::Value> {
    db.db
        .query_all_raw(docket_migration::statement(
            &format!(
                "SELECT to_jsonb(t) - 'rid' || jsonb_build_object('item', i.id) \
                 FROM {table} t JOIN items i USING (rid) ORDER BY i.id, 1"
            ),
            vec![],
        ))
        .await
        .unwrap()
        .iter()
        .map(|r| r.try_get_by_index::<serde_json::Value>(0).unwrap())
        .collect()
}

#[tokio::test]
async fn test_restore_round_trips_a_full_dump() {
    let (live, seeded_db) = seeded().await;
    let before = full_page(&live).await;
    let dir = tempfile::tempdir().unwrap();
    write_all(dir.path(), &before);
    let db = Scratch::bare(2).await;
    let counts = restore(dir.path(), &db.url()).await.unwrap();
    assert_eq!(
        counts,
        Restored {
            projects: 1,
            items: 7,
            events: before.events.len()
        }
    );
    let after = full_page(&app(&db.db, Keys::parse("box owner k").unwrap())).await;
    assert_eq!(as_map(&before), as_map(&after));
    assert!(as_map(&after)["o/p/items/B1.md"].contains("\nrelease: \"1.1.0\"\n"));
    assert!(as_map(&after)["o/p/items/B1.md"].contains("\narea: \"pantry\"\n"));
    assert!(as_map(&after)["o/p/items/B3.md"].contains("\narea: \"pantry\"\n"));
    assert!(as_map(&after)["o/p/items/A1.md"].contains("\nlabels: [\"area:shelf\"]\n"));
    assert!(as_map(&after)["o/p/items/B1.md"].contains("\nlabels: [\"crumbly\"]\n"));
    assert!(!as_map(&after)["o/p/items/B3.md"].contains("\nlabels:"));
    assert!(as_map(&after)["o/p/project.json"].contains("what stands on the shelves"));
    assert!(as_map(&after)["o/p/project.json"].contains("dry goods"));
    assert!(as_map(&after)["o/p/project.json"].contains("shipped_at"));
    let cites: i64 = scalar(
        &db.db,
        "SELECT COUNT(*) FROM links WHERE kind LIKE 'cites_%'",
        vec![],
    )
    .await
    .unwrap();
    assert_eq!(cites, 4);
    let principle: i64 = scalar(
        &db.db,
        "SELECT COUNT(*) FROM links l JOIN items s ON s.rid=l.rid JOIN items t ON t.rid=l.to_rid \
         WHERE l.kind='cites_principle' AND s.id='B1' AND t.id='A1' AND l.to_line=1",
        vec![],
    )
    .await
    .unwrap();
    assert_eq!(principle, 1);
    let restored = attempts(&db).await;
    assert!(restored.iter().any(|a| a["actor"] == "owner"));
    assert_eq!(attempts(&seeded_db).await, restored);
    for text in as_map(&after).values() {
        for old in [
            "\nturn:",
            "\nclaim_branch:",
            "\nwait_on:",
            "\ntheme:",
            "\ntags:",
            "\nrank:",
        ] {
            assert!(!text.contains(old), "{old} in {text}");
        }
    }
    assert!(as_map(&after)["o/p/items/Q1.md"].contains("\nassignments: [{"));
    assert!(!as_map(&after)["o/p/project.json"].contains("\"keys\""));
    for (table, n) in [("proposals", 1), ("explorations", 1), ("anchors", 2)] {
        let restored = rows_of(&db, table).await;
        assert_eq!(restored.len(), n, "{table}");
        assert_eq!(rows_of(&seeded_db, table).await, restored, "{table}");
    }
    let restored = dependencies(&db).await;
    assert_eq!(restored.len(), 3);
    assert_eq!(dependencies(&seeded_db).await, restored);
}

#[tokio::test]
async fn test_restore_refuses_an_item_file_written_before_the_drop_and_writes_nothing() {
    let page = full_page(&seeded().await.0).await;
    let dir = tempfile::tempdir().unwrap();
    write_all(dir.path(), &page);
    let path = item_path("o/p", "B3");
    let text = tree::read(dir.path(), &path).unwrap();
    let older = text.replacen("\ndecision: ", "\nturn: \"agent\"\ndecision: ", 1);
    tree::write(dir.path(), &path, &older).unwrap();
    let db = Scratch::bare(2).await;
    let refused = restore(dir.path(), &db.url()).await.unwrap_err();
    assert_eq!(
        refused,
        "o/p/items/B3.md: unknown field \"turn\" in item file: rewrite the checkout with a full dump pass"
    );
    let held = scalar(&db.db, "SELECT COUNT(*) FROM items", vec![])
        .await
        .unwrap();
    assert_eq!(held, 0);
}

#[tokio::test]
async fn test_restore_refuses_a_database_that_holds_items() {
    let page = full_page(&seeded().await.0).await;
    let dir = tempfile::tempdir().unwrap();
    write_all(dir.path(), &page);
    let db = Scratch::bare(2).await;
    restore(dir.path(), &db.url()).await.unwrap();
    let refused = restore(dir.path(), &db.url()).await.unwrap_err();
    assert!(refused.contains("already holds 7 items"), "{refused}");
}

#[tokio::test]
async fn test_restore_refuses_a_reference_the_checkout_does_not_hold() {
    let mut page = full_page(&seeded().await.0).await;
    page.items.retain(|i| i.id != "A1");
    let dir = tempfile::tempdir().unwrap();
    write_all(dir.path(), &page);
    let db = Scratch::bare(2).await;
    let refused = restore(dir.path(), &db.url()).await.unwrap_err();
    assert!(
        refused.contains("A1, which is not in the tree"),
        "{refused}"
    );
}

#[test]
fn test_truthy_reads_null_false_zero_and_empty_as_false() {
    for v in [
        json!(null),
        json!(false),
        json!(0),
        json!(""),
        json!([]),
        json!({}),
    ] {
        assert!(!truthy(&v), "{v}");
    }
    for v in [
        json!(true),
        json!(1),
        json!("x"),
        json!([0]),
        json!({"a": null}),
    ] {
        assert!(truthy(&v), "{v}");
    }
}

#[tokio::test]
async fn test_restore_brings_back_publications_newest_first_with_their_plans() {
    let (live, _db) = seeded().await;
    for (published, work) in [('a', 'b'), ('c', 'd')] {
        let body = json!({
            "project": "o/p",
            "published": published.to_string().repeat(40),
            "work": work.to_string().repeat(40),
            "plans": ["A1"],
        });
        call(&live, Method::POST, "/do/publication", Some(body)).await;
    }
    let before = call(&live, Method::GET, "/publications?project=o/p", None).await;
    assert_eq!(before["publications"].as_array().unwrap().len(), 2);
    let dir = tempfile::tempdir().unwrap();
    write_all(dir.path(), &full_page(&live).await);
    let db = Scratch::bare(2).await;
    restore(dir.path(), &db.url()).await.unwrap();
    let after = app(&db.db, Keys::parse("box owner k").unwrap());
    let restored = call(&after, Method::GET, "/publications?project=o/p", None).await;
    assert_eq!(restored, before);
    assert_eq!(restored["publications"][0]["plans"], json!(["A1"]));
}

#[tokio::test]
async fn test_restore_brings_back_the_squash_map_with_its_publication() {
    let (live, _db) = seeded().await;
    let published = "a".repeat(40);
    let body = json!({
        "project": "o/p",
        "published": published,
        "work": published,
        "moved": [{"old": "1".repeat(40), "new": published, "behind": 1}],
        "inner": [{"path": "glaze", "replaces": [{"old": "2".repeat(40), "new": "b".repeat(40)}]}],
    });
    call(&live, Method::POST, "/do/publication", Some(body)).await;
    let page = full_page(&live).await;
    let files = as_map(&page);
    let map = &files["o/p/squash_map.jsonl"];
    assert_eq!(map.lines().count(), 2, "{map}");
    assert!(!files["o/p/project.json"].contains("squash_map"));
    let dir = tempfile::tempdir().unwrap();
    write_all(dir.path(), &page);
    let db = Scratch::bare(2).await;
    restore(dir.path(), &db.url()).await.unwrap();
    let after = app(&db.db, Keys::parse("box owner k").unwrap());
    let uri = format!("/squashed?project=o/p&sha={}", "1".repeat(10));
    let found = call(&after, Method::GET, &uri, None).await;
    assert_eq!(found["found"][0]["into"], published);
    assert_eq!(found["found"][0]["behind"], 1);
    assert_eq!(
        as_map(&full_page(&after).await)["o/p/squash_map.jsonl"],
        *map
    );
}

#[tokio::test]
async fn test_restore_brings_back_machines_with_runners_and_limits() {
    let (live, _db) = seeded().await;
    let set = json!({"name": "pan", "ssh": "pan.example.com", "slots": 3,
                     "runners": ["claude", "codex"], "note": "ovens", "path": "/opt/bin"});
    call(&live, Method::POST, "/do/machine", Some(set)).await;
    let limit = json!({"machine": "pan", "runner": "codex", "until": "2099-01-01T00:00:00Z"});
    call(&live, Method::POST, "/do/limit", Some(limit)).await;
    let before = call(&live, Method::GET, "/machines", None).await;
    assert_eq!(before["machines"].as_array().unwrap().len(), 1);
    let dir = tempfile::tempdir().unwrap();
    write_all(dir.path(), &full_page(&live).await);
    let db = Scratch::bare(2).await;
    restore(dir.path(), &db.url()).await.unwrap();
    let after = app(&db.db, Keys::parse("box owner k").unwrap());
    assert_eq!(call(&after, Method::GET, "/machines", None).await, before);
}

#[tokio::test]
async fn test_restore_of_a_checkout_without_machines_file_restores_no_machines() {
    let page = full_page(&seeded().await.0).await;
    let dir = tempfile::tempdir().unwrap();
    write_all(dir.path(), &page);
    std::fs::remove_file(dir.path().join("machines.json")).ok();
    let db = Scratch::bare(2).await;
    restore(dir.path(), &db.url()).await.unwrap();
    let after = app(&db.db, Keys::parse("box owner k").unwrap());
    assert_eq!(
        call(&after, Method::GET, "/machines", None).await["machines"],
        json!([])
    );
}
