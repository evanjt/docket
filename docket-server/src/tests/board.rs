use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header::AUTHORIZATION};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::app;
use crate::auth::Keys;

use docket_migration::scratch::Scratch;

const SEED: &str = r#"
INSERT INTO projects (slug, skills, remotes, created_at, updated_at) VALUES ('o/p', '{"stale_claim":"1","pool":"a=2"}', '["git@h:o/p.git"]', 'c', 'u'),
  ('o/q', '{}', '[]', 'c', 'u');
INSERT INTO areas (id, project, name, position) VALUES (1, 'o/p', 'general', 0);
INSERT INTO items (rid, project, key, num, title, state, body, opened_at, updated_at) VALUES
  (1, 'o/p', 'T', 1, 'Fix the sync', 'open',
     '- **Touches.** src/a.rs, src/b.rs' || chr(10) || '`src/a.rs:3` serves A1#1', '2026-01-01T00:00:00Z', 'u1'),
  (2, 'o/p', 'PK', 1, 'Package', 'open', '', '2026-01-01T00:00:00Z', 'u2'),
  (3, 'o/p', 'CON', 1, 'Concept', 'open', '', '2026-01-01T00:00:00Z', 'u3'),
  (4, 'o/p', 'A', 1, 'Plan', 'open',
     '- **Principles.**' || chr(10) || '  1. One owner.' || chr(10) || '  2. No gaps.', '2026-01-01T00:00:00Z', 'u4'),
  (6, 'o/p', 'T', 3, 'Held theme', 'open', 'x', '2026-01-01T00:00:00Z', 'u6'),
  (7, 'o/p', 'Q', 1, 'Two of them', 'open', '', '2026-01-01T00:00:00Z', 'u7');
INSERT INTO items (rid, project, key, num, title, state, resolution, body, opened_at, updated_at) VALUES
  (5, 'o/p', 'T', 2, 'Done one', 'done', 'abc1234', '`src/a.rs`', '2026-01-01T00:00:00Z', 'u5');
INSERT INTO items (rid, project, key, num, title, state, body, opened_at, updated_at) VALUES
  (8, 'o/p', 'T', 4, 'Claimed', 'open', '- **Touches.** src/a.rs', '2026-01-01T00:00:00Z', 'u8'),
  (9, 'o/p', 'T', 5, 'Also claimed', 'open', '- **Touches.** src/a.rs', '2026-01-01T00:00:00Z', 'u9');
INSERT INTO assignments (rid, assignee, kind, started_at, branch, host, job) VALUES
  (7, 'owner', 'ask', '2026-01-01T00:00:00Z', NULL, '', NULL),
  (8, 'agent', 'claim', '2026-01-01T00:00:00Z', 'audit/t4', 'devbox', 'j1'),
  (9, 'agent', 'claim', '2026-01-02T00:00:00Z', 'audit/t5', 'h', NULL);
INSERT INTO items (rid, project, key, num, title, state, opened_at, updated_at) VALUES
  (10, 'o/p', 'T', 6, 'Waits', 'open', '2026-01-01T00:00:00Z', 'u10');
INSERT INTO dependencies (rid, on_rid, created_at) VALUES (10, 1, '2026-01-01T00:00:00Z');
INSERT INTO items (rid, project, key, num, title, state, resolution, body, opened_at, updated_at) VALUES
  (11, 'o/p', 'A', 2, 'Due plan', 'open', NULL, 'x', '2026-01-01T00:00:00Z', 'u11'),
  (12, 'o/p', 'T', 7, 'Due work', 'done', 'def5678', 'x', '2026-01-01T00:00:00Z', 'u12');
UPDATE items SET parent_rid=2 WHERE rid IN (1, 5, 8);
INSERT INTO labels (id, project, name) VALUES (90, 'o/p', 'group:g'), (91, 'o/p', 'roadmap');
INSERT INTO item_labels (rid, label_id) VALUES (1, 90), (6, 90), (6, 91);
UPDATE items SET parent_rid=4 WHERE rid=2;
UPDATE items SET parent_rid=11 WHERE rid=12;
INSERT INTO links (rid, kind, to_rid, to_line) VALUES (1, 'related', 3, NULL), (3, 'related', 1, NULL), (8, 'origin', 7, NULL),
  (1, 'cites_principle', (SELECT rid FROM items WHERE project='o/p' AND id='A1'), 1);
INSERT INTO links (rid, kind, to_path, to_line) VALUES
  (1, 'cites_file', 'src/a.rs', 3), (5, 'cites_file', 'src/a.rs', NULL), (6, 'cites_test', 'tests/t.rs', NULL);
INSERT INTO events (uid, project, rid, at, host, kind, note, data) VALUES
  ('e1', 'o/p', 1, '2026-01-01T00:00:00Z', 'devbox', 'opened', 'Fix the sync', NULL),
  ('e2', 'o/p', 1, '2026-01-01T00:00:01Z', 'devbox', 'claimed', NULL, '{"role": "build"}'),
  ('e3', 'o/p', 8, '2026-01-01T00:00:02Z', 'devbox', 'claimed', NULL, '{"model": "m1", "role": "review"}'),
  ('e4', 'o/p', 5, '2026-01-01T00:00:03Z', 'devbox', 'closed', 'abc1234', NULL);
INSERT INTO search_text (rid, id, title, body, files) VALUES
  (1, 'T1', 'Fix the sync', 'serves A1#1', 'src/a.rs'),
  (5, 'T2', 'Done one', 'mentions T1 here', 'src/a.rs');
UPDATE items SET priority='high' WHERE rid=1;
UPDATE items SET priority='critical' WHERE rid=2;
"#;

struct Seeded {
    app: Router,
    db: Scratch,
}

impl Seeded {
    async fn new() -> Self {
        let scratch = Scratch::new(2).await;
        scratch.seed(SEED).await;
        scratch.seed(crate::tests::TYPES_BY_KEY).await;
        let keys = Keys::parse("devbox owner ownerkey\nother agent agentkey").unwrap();
        Self {
            app: app(&scratch.db, keys),
            db: scratch,
        }
    }

    async fn send(
        &self,
        method: Method,
        uri: &str,
        key: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut req = Request::builder()
            .method(method)
            .uri(uri)
            .header(AUTHORIZATION, format!("Bearer {key}"));
        let body = match body {
            Some(v) => {
                req = req.header("content-type", "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        let resp = self
            .app
            .clone()
            .oneshot(req.body(body).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn get(&self, uri: &str) -> (StatusCode, Value) {
        self.send(Method::GET, uri, "ownerkey", None).await
    }

    async fn ok(&self, uri: &str) -> Value {
        let (status, body) = self.get(uri).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
        body
    }
}

fn ids(v: &Value) -> Vec<&str> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn test_whoami_names_the_key_host() {
    let s = Seeded::new().await;
    assert_eq!(
        s.ok("/whoami").await,
        json!({"host": "devbox", "owner": true})
    );
    let (_, who) = s.send(Method::GET, "/whoami", "agentkey", None).await;
    assert_eq!(who, json!({"host": "other", "owner": false}));
}

#[tokio::test]
async fn test_counts_every_project_by_state_and_last_event() {
    let s = Seeded::new().await;
    let c = s.ok("/counts").await;
    assert_eq!(
        c[0],
        json!({"slug": "o/p", "open": 10, "done": 2, "dropped": 0, "last_event": "2026-01-01T00:00:03Z"})
    );
    assert_eq!(c[1]["slug"], "o/q");
    assert_eq!(c[1]["last_event"], Value::Null);
}

#[tokio::test]
async fn test_log_reads_one_items_events_with_their_data() {
    let s = Seeded::new().await;
    let log = s.ok("/log/t1?project=o/p").await;
    assert_eq!(log.as_array().unwrap().len(), 2);
    assert_eq!(log[0]["data"], Value::Null);
    assert_eq!(log[1]["data"], json!({"role": "build"}));
    assert_eq!(s.get("/log/T99?project=o/p").await.0, StatusCode::NOT_FOUND);
    assert_eq!(s.get("/log/zz?project=o/p").await.0, StatusCode::CONFLICT);
}

#[tokio::test]
async fn test_deps_lists_each_tie_and_the_mentions() {
    let s = Seeded::new().await;
    let d = s.ok("/deps/T1?project=o/p").await;
    assert_eq!(ids(&d["holds"]), ["T6"]);
    assert_eq!(ids(&d["related"]), ["CON1"]);
    assert_eq!(ids(&d["parent"]), ["PK1"]);
    assert_eq!(ids(&d["children"]), Vec::<&str>::new());
    let package = s.ok("/deps/PK1?project=o/p").await;
    assert_eq!(ids(&package["parent"]), ["A1"]);
    assert_eq!(ids(&package["children"]), ["T1", "T2", "T4"]);
    let question = s.ok("/deps/Q1?project=o/p").await;
    assert_eq!(ids(&question["spawned"]), ["T4"]);
    let t4 = s.ok("/deps/T4?project=o/p").await;
    assert_eq!(ids(&t4["origin"]), ["Q1"]);
    assert_eq!(ids(&d["group"]), ["T3"]);
    assert_eq!(ids(&d["same_files"]), ["T2"]);
    assert_eq!(d["same_files"][0]["shared"], 1);
    assert_eq!(ids(&d["mentions"]), ["T2"]);
    assert!(d["mentions"][0]["score"].is_number());
    assert!(d.get("waits_on").is_none());
    let w = s.ok("/deps/T6?project=o/p").await;
    assert_eq!(ids(&w["waits_on"]), ["T1"]);
}

#[tokio::test]
async fn test_deps_words_another_projects_row_by_its_type() {
    let s = Seeded::new().await;
    let seed = "INSERT INTO projects (slug, created_at, updated_at) VALUES ('o/r', 'c', 'u'); \
                INSERT INTO items (rid, project, key, num, title, state, body, opened_at, updated_at) VALUES \
                (20, 'o/r', 'P', 1, 'Other package', 'open', '', 'o', 'u'), \
                (21, 'o/r', 'T', 1, 'Other member', 'open', '', 'o', 'u'); \
                UPDATE items SET parent_rid=20, type='task' WHERE rid=21; UPDATE items SET type='plan' WHERE rid=20; \
                INSERT INTO links (rid, kind, to_path) VALUES (20, 'cites_file', 'src/a.rs');";
    s.db.seed(seed).await;
    let d = s.ok("/deps/T1?project=o/p").await;
    let other = d["same_files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == "P1")
        .unwrap();
    assert_eq!(other["word"], "under way");
}

#[tokio::test]
async fn test_context_reads_what_show_prints_beside_the_row() {
    let s = Seeded::new().await;
    let c = s.ok("/context/T1?project=o/p").await;
    assert_eq!(c["priority"], "high");
    assert_eq!(c["holds"], json!(["T6"]));
    assert_eq!(c["area"], "general");
}

#[tokio::test]
async fn test_files_and_citations_read_the_cited_paths() {
    let s = Seeded::new().await;
    let f = s.ok("/files?project=o/p&prefix=src").await;
    // A citation with no line sorts before one with a line, as SQLite orders nulls.
    assert_eq!(ids(&f), ["T2", "T1"]);
    assert_eq!(f[1]["path"], "src/a.rs");
    assert_eq!(f[1]["line"], 3);
    assert_eq!(
        ids(&s.ok("/files?project=o/p&prefix=src&state=done").await),
        ["T2"]
    );
    let c = s.ok("/citations?project=o/p").await;
    assert_eq!(c.as_array().unwrap().len(), 3);
    assert_eq!(
        c[0],
        json!({"id": "T1", "state": "open", "path": "src/a.rs", "line": 3, "kind": "cites_file"})
    );
    assert_eq!(
        s.ok("/citations?project=o/p&open_only=true")
            .await
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[tokio::test]
async fn test_graph_nodes_carry_the_rid_events_name() {
    let s = Seeded::new().await;
    let g = s.ok("/graph?project=o/p").await;
    let items = s
        .ok("/items?filter=%7B%22project%22%3A%22o%2Fp%22%7D&range=%5B0%2C999%5D")
        .await;
    for n in g["nodes"].as_array().unwrap() {
        let stored = items
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == n["id"])
            .unwrap();
        assert_eq!(n["rid"], stored["rid"], "{n}");
    }
}

#[tokio::test]
async fn test_graph_holds_nodes_and_edges_once_each() {
    let s = Seeded::new().await;
    let g = s.ok("/graph?project=o/p").await;
    assert_eq!(g["nodes"].as_array().unwrap().len(), 12);
    let edges = g["edges"].as_array().unwrap();
    let related = edges.iter().filter(|e| e["kind"] == "related").count();
    assert_eq!(related, 1);
    assert!(
        edges
            .iter()
            .any(|e| e["kind"] == "cites" && e["to"] == "tests/t.rs")
    );
}

#[tokio::test]
async fn test_graph_without_files_holds_no_cites_edge() {
    let s = Seeded::new().await;
    let kinds = |g: &Value| -> Vec<String> {
        g["edges"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["kind"].as_str().unwrap().to_string())
            .collect()
    };
    let without = kinds(&s.ok("/graph?project=o/p&files=false").await);
    assert!(without.contains(&"parent".to_string()));
    assert!(!without.contains(&"cites".to_string()));
    let with = kinds(&s.ok("/graph?project=o/p").await);
    assert!(with.contains(&"parent".to_string()));
    assert!(with.contains(&"cites".to_string()));
}

#[tokio::test]
async fn test_open_graph_holds_open_items_and_their_edges_only() {
    let s = Seeded::new().await;
    s.db.seed(
        "INSERT INTO items (rid, project, key, num, title, state, resolution, opened_at, updated_at) VALUES \
         (15, 'o/p', 'A', 4, 'Closed plan', 'done', 'audited', '2026-01-01T00:00:00Z', 'u15'); \
         INSERT INTO links (rid, kind, to_rid) VALUES (6, 'related', 12), (12, 'related', 6), (6, 'origin', 15);",
    )
    .await;
    let ids = |g: &Value| -> Vec<String> {
        g["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["id"].as_str().unwrap().to_string())
            .collect()
    };
    let has_edge = |g: &Value, from: &str, to: &str, kind: &str| {
        g["edges"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["from"] == from && e["to"] == to && e["kind"] == kind)
    };
    let open = s.ok("/graph?project=o/p&open=true").await;
    let held = ids(&open);
    for id in ["A2", "T3", "A1", "PK1", "T1"] {
        assert!(held.contains(&id.to_string()), "{id} in {held:?}");
    }
    for id in ["T7", "A4", "T2"] {
        assert!(!held.contains(&id.to_string()), "{id} in {held:?}");
    }
    assert!(has_edge(&open, "PK1", "A1", "parent"), "{open}");
    assert!(has_edge(&open, "CON1", "T1", "related"), "{open}");
    for e in open["edges"].as_array().unwrap() {
        assert!(
            held.contains(&e["from"].as_str().unwrap().to_string()),
            "{e}"
        );
        if e["kind"] != "cites" {
            assert!(held.contains(&e["to"].as_str().unwrap().to_string()), "{e}");
        }
    }
    assert_eq!(counts(node(&open, "A2")), json!([1, 1, 0]));
    let all = s.ok("/graph?project=o/p").await;
    let every = ids(&all);
    for id in ["A2", "T3", "T7", "A4"] {
        assert!(every.contains(&id.to_string()), "{id} in {every:?}");
    }
    assert!(has_edge(&all, "T7", "A2", "parent"), "{all}");
    assert!(has_edge(&all, "T3", "A4", "origin"), "{all}");
}

#[tokio::test]
async fn test_rows_name_their_plan_so_a_closed_one_groups_without_the_board() {
    let s = Seeded::new().await;
    let found = s.ok("/search?project=o/p&q=Done&state=any").await;
    let done = found
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == "T2")
        .unwrap();
    assert_eq!(done["parent"], "PK1", "{done}");
    let open = s.ok("/search?project=o/p&q=Concept&state=any").await;
    assert_eq!(open[0]["parent"], Value::Null, "{open}");
}

fn node<'a>(g: &'a Value, id: &str) -> &'a Value {
    g["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["id"] == id)
        .unwrap()
}

/// A node's done, total and live counts.
fn counts(node: &Value) -> Value {
    let p = &node["progress"];
    json!([p["done"], p["total"], p["live"]])
}

#[tokio::test]
async fn test_graph_nodes_carry_progress_and_due_as_the_core_counts_them() {
    let s = Seeded::new().await;
    let g = s.ok("/graph?project=o/p").await;
    assert_eq!(counts(node(&g, "A1")), json!([1, 4, 1]));
    assert_eq!(node(&g, "A1")["due"], false);
    assert_eq!(counts(node(&g, "A2")), json!([1, 1, 0]));
    assert_eq!(node(&g, "A2")["due"], true);
    assert_eq!(counts(node(&g, "PK1")), json!([1, 3, 1]));
    assert!(node(&g, "T1").get("progress").is_none(), "{g}");
    assert!(node(&g, "T1").get("due").is_none(), "{g}");
}

#[tokio::test]
async fn test_graph_counts_what_sits_under_a_plans_sub_plan() {
    let s = Seeded::new().await;
    s.db.seed(
        "INSERT INTO items (rid, project, key, num, title, state, opened_at, updated_at) VALUES \
         (14, 'o/p', 'A', 3, 'Sub plan', 'open', '2026-01-01T00:00:00Z', 'u14'), \
         (13, 'o/p', 'T', 8, 'Under the sub plan', 'open', '2026-01-01T00:00:00Z', 'u13'); \
         UPDATE items SET parent_rid=11 WHERE rid=14; \
         UPDATE items SET parent_rid=14 WHERE rid=13; \
         INSERT INTO links (rid, kind, to_rid) VALUES (13, 'origin', 12);",
    )
    .await;
    let g = s.ok("/graph?project=o/p").await;
    assert_eq!(counts(node(&g, "A2")), json!([1, 3, 0]));
    assert_eq!(node(&g, "A2")["due"], false);
    let m = s.ok("/summary?project=o/p").await;
    assert_eq!(m["due"], json!([]));
}

#[tokio::test]
async fn test_check_finds_bare_bodies_and_no_audit_problem_for_an_open_plan() {
    let s = Seeded::new().await;
    let c = s.ok("/check?project=o/p").await;
    let kinds: Vec<&str> = c
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["kind"].as_str().unwrap())
        .collect();
    assert!(!kinds.contains(&"open_audit"), "{c}");
    assert!(kinds.contains(&"no_body"), "{c}");
    assert_eq!(s.ok("/check?project=o/q").await, json!([]));
}

const STALLED: &str = r"
INSERT INTO projects (slug, skills, remotes, created_at, updated_at) VALUES ('o/s', '{}', '[]', 'c', 'u');
INSERT INTO releases (id, project, name, position) VALUES (11, 'o/s', '1.0', 0), (12, 'o/s', '1.1', 1);
INSERT INTO items (rid, project, key, num, title, state, release_id, body, opened_at, updated_at) VALUES
  (101, 'o/s', 'PK', 1, 'First package', 'open', NULL, 'x', 'o', 'u'),
  (102, 'o/s', 'PK', 2, 'Second package', 'open', NULL, 'x', 'o', 'u'),
  (103, 'o/s', 'T', 1, 'Member of the first', 'open', NULL, 'x', 'o', 'u'),
  (104, 'o/s', 'T', 2, 'Member of the second', 'open', NULL, 'x', 'o', 'u'),
  (105, 'o/s', 'PK', 3, 'Current package', 'open', 11, 'x', 'o', 'u'),
  (106, 'o/s', 'T', 3, 'Later member', 'open', 12, 'x', 'o', 'u'),
  (107, 'o/s', 'T', 4, 'Current waiter', 'open', 11, 'x', 'o', 'u'),
  (108, 'o/s', 'T', 5, 'Later item', 'open', 12, 'x', 'o', 'u'),
  (109, 'o/s', 'T', 6, 'Waiter on a drop', 'open', NULL, 'x', 'o', 'u');
INSERT INTO items (rid, project, key, num, title, state, resolution, body, opened_at, updated_at) VALUES
  (110, 'o/s', 'T', 7, 'Dropped', 'dropped', 'not needed', 'x', 'o', 'u');
UPDATE items SET parent_rid=101 WHERE rid=103;
UPDATE items SET parent_rid=102 WHERE rid=104;
UPDATE items SET parent_rid=105 WHERE rid=106;
INSERT INTO dependencies (rid, on_rid, created_at) VALUES (103, 102, 'w'), (104, 101, 'w'), (107, 108, 'w'),
  (109, 110, 'w');
";

#[tokio::test]
async fn test_check_finds_a_cycle_through_containers_and_a_hold_by_a_later_release() {
    let s = Seeded::new().await;
    s.db.seed(STALLED).await;
    s.db.seed("UPDATE items SET type='plan' WHERE key='PK'")
        .await;
    let c = s.ok("/check?project=o/s").await;
    assert_eq!(
        c,
        json!([
            { "kind": "cycle", "id": "PK1" },
            { "kind": "cycle", "id": "PK2" },
            { "kind": "cycle", "id": "T1" },
            { "kind": "cycle", "id": "T2" },
            { "kind": "held_later", "id": "PK3", "by": "T3", "release": "1.0", "later": "1.1" },
            { "kind": "held_later", "id": "T4", "by": "T5", "release": "1.0", "later": "1.1" },
            { "kind": "abandoned", "id": "T6", "on": "T7" },
        ])
    );
}

#[tokio::test]
async fn test_shares_flags_idle_claims_and_files_they_share() {
    let s = Seeded::new().await;
    let sh = s.ok("/shares?project=o/p").await;
    assert_eq!(ids(&sh), ["T4", "T5"]);
    assert_eq!(sh[0]["shares"][0]["holder"], "T5");
    assert_eq!(sh[0]["shares"][0]["paths"], json!(["src/a.rs"]));
    assert!(sh[0]["flag"].as_str().unwrap().starts_with("no event for"));
}

#[tokio::test]
async fn test_last_forward_reads_only_the_rids_it_judges() {
    let s = Seeded::new().await;
    let got = super::last_forward(&s.db.db, "o/p", &[8]).await.unwrap();
    assert_eq!(got.keys().copied().collect::<Vec<_>>(), [8]);
    let none = super::last_forward(&s.db.db, "o/p", &[]).await.unwrap();
    assert!(none.is_empty());
}

#[tokio::test]
async fn test_summary_reads_claims_plans_and_due_audits() {
    let s = Seeded::new().await;
    let m = s.ok("/summary?project=o/p").await;
    for gone in [
        "pace",
        "net",
        "release",
        "held_themes",
        "hour",
        "busy",
        "running",
        "jobs",
        "packages",
    ] {
        assert!(m.get(gone).is_none(), "{gone}: {m}");
    }
    assert_eq!(
        m["skills"],
        json!({"stale_claim": "1"}),
        "a retired fact is left out"
    );
    assert_eq!(ids(&m["claims"]), ["T4", "T5"]);
    assert_eq!(m["claims"][0]["branch"], "audit/t4");
    assert_eq!(m["claims"][0]["host"], "devbox");
    assert_eq!(m["claims"][0]["title"], "Claimed");
    assert!(
        m["claims"][0]["flag"]
            .as_str()
            .unwrap()
            .starts_with("no event for")
    );
    assert_eq!(ids(&m["plans"]), ["PK1", "A1"]);
    assert_eq!(m["plan_count"], json!({"open": 2, "audit_due": 1}));
    assert_eq!(
        (
            &m["plans"][1]["done"],
            &m["plans"][1]["total"],
            &m["plans"][1]["live"]
        ),
        (&json!(1), &json!(4), &json!(1))
    );
    assert_eq!(ids(&m["due"]), ["A2"]);
}

#[tokio::test]
async fn test_summary_reads_the_ties_once() {
    let mut scratch = Scratch::new(2).await;
    scratch.seed(SEED).await;
    scratch.seed(crate::tests::TYPES_BY_KEY).await;
    let reads = Arc::new(AtomicUsize::new(0));
    let seen = reads.clone();
    scratch.db.set_metric_callback(move |info| {
        if info.statement.sql.contains("FROM links l JOIN items i") {
            seen.fetch_add(1, Ordering::SeqCst);
        }
    });
    let keys = Keys::parse("devbox owner ownerkey").unwrap();
    let s = Seeded {
        app: app(&scratch.db, keys),
        db: scratch,
    };
    s.ok("/summary?project=o/p").await;
    assert_eq!(reads.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn test_status_reads_the_queue_items_once() {
    let mut scratch = Scratch::new(2).await;
    scratch.seed(SEED).await;
    scratch.seed(crate::tests::TYPES_BY_KEY).await;
    let reads = Arc::new(AtomicUsize::new(0));
    let seen = reads.clone();
    scratch.db.set_metric_callback(move |info| {
        if info
            .statement
            .sql
            .contains("decision IS NOT NULL AS decided")
        {
            seen.fetch_add(1, Ordering::SeqCst);
        }
    });
    let keys = Keys::parse("devbox owner ownerkey").unwrap();
    let s = Seeded {
        app: app(&scratch.db, keys),
        db: scratch,
    };
    s.ok("/status?project=o/p").await;
    assert_eq!(reads.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn test_next_reads_no_link_rows_for_the_queue_board() {
    let mut scratch = Scratch::new(2).await;
    scratch.seed(SEED).await;
    scratch.seed(crate::tests::TYPES_BY_KEY).await;
    let reads = Arc::new(AtomicUsize::new(0));
    let seen = reads.clone();
    scratch.db.set_metric_callback(move |info| {
        if info.statement.sql.contains("FROM links l JOIN items i") {
            seen.fetch_add(1, Ordering::SeqCst);
        }
    });
    let keys = Keys::parse("devbox owner ownerkey").unwrap();
    let s = Seeded {
        app: app(&scratch.db, keys),
        db: scratch,
    };
    s.ok("/next?project=o/p&under=A1").await;
    assert_eq!(reads.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn test_audit_sections_principles_and_the_rows_under_a_plan() {
    let s = Seeded::new().await;
    let a = s.ok("/audit?project=o/p&id=A1").await;
    assert_eq!(a["target"]["id"], "A1");
    assert_eq!(ids(&a["rows"]), ["T1", "PK1", "T2", "T4"]);
    assert_eq!(a["principles"], json!([[1, "One owner."], [2, "No gaps."]]));
    assert_eq!(a["served"]["1"], json!([{"id": "T1", "state": "open"}]));
    assert_eq!(
        ids(&s.ok("/audit?project=o/p&group=g").await["rows"]).len(),
        2
    );
    assert_eq!(s.get("/audit?project=o/p").await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn test_the_audit_read_of_a_labelled_item_prints_each_label_with_its_description() {
    let s = Seeded::new().await;
    s.db.seed(
        "INSERT INTO labels (id, project, name, description) VALUES \
           (1, 'o/p', 'area:sync', 'everything that moves data between replicas'), \
           (2, 'o/p', 'slow', NULL); \
         INSERT INTO item_labels (rid, label_id) VALUES (4, 1), (2, 2);",
    )
    .await;
    let want = json!([
        {"name": "slow", "description": null},
        {"name": "area:sync", "description": "everything that moves data between replicas"},
    ]);
    assert_eq!(s.ok("/audit?project=o/p&id=PK1").await["labels"], want);
    assert_eq!(
        s.ok("/audit?project=o/p&id=A1").await["labels"],
        json!([want[1]])
    );
    assert_eq!(
        s.ok("/audit?project=o/p&id=CON1").await["labels"],
        json!([])
    );
}

#[tokio::test]
async fn test_audit_by_label_lists_every_row_carrying_it_alone() {
    let s = Seeded::new().await;
    let seed = "INSERT INTO projects (slug, created_at, updated_at) VALUES ('o/t', 'c', 'u'); \
                INSERT INTO items (rid, project, key, num, title, state, body, opened_at, updated_at) VALUES \
                (40, 'o/t', 'T', 1, 'Ready', 'open', '', 'o', 'u'), \
                (41, 'o/t', 'T', 2, 'Owner turn', 'open', '', 'o', 'u'), \
                (42, 'o/t', 'T', 3, 'Other label', 'open', '', 'o', 'u'), \
                (43, 'o/t', 'T', 4, 'Mixed case', 'open', '', 'o', 'u'), \
                (44, 'o/t', 'A', 1, 'Plan', 'open', '', 'o', 'u'), \
                (45, 'o/t', 'T', 5, 'Under the plan', 'open', '', 'o', 'u'); \
                UPDATE items SET parent_rid=44 WHERE rid=45; \
                INSERT INTO labels (id, project, name) VALUES \
                (80, 'o/t', 'kites'), (81, 'o/t', 'kites_2'), (82, 'o/t', 'Beta'); \
                INSERT INTO item_labels (rid, label_id) VALUES (40, 80), (41, 80), (44, 80), (42, 81), (43, 82); \
                INSERT INTO assignments (rid, assignee, kind, started_at, branch, host) VALUES \
                (41, 'owner', 'ask', 'o', NULL, '');";
    s.db.seed(seed).await;
    let all = s.ok("/audit?project=o/t&label=kites").await;
    let mut found = ids(&all["rows"]);
    found.sort_unstable();
    assert_eq!(found, ["A1", "T1", "T2", "T5"]);
    assert_eq!(
        ids(&s.ok("/audit?project=o/t&theme=beta").await["rows"]),
        ["T4"]
    );
    assert_eq!(
        ids(&s.ok("/audit?project=o/t&label=kite_").await["rows"]).len(),
        0
    );
}

#[tokio::test]
async fn test_project_matches_by_remote_or_name_and_creates_the_rest() {
    let s = Seeded::new().await;
    let post = |body: Value| s.send(Method::POST, "/do/project", "agentkey", Some(body));
    let (_, m) = post(json!({"remotes": ["git@h:o/p.git"], "basename": "x", "create": true})).await;
    assert_eq!(m, json!({"slug": "o/p", "how": "matched", "matches": []}));
    let (_, m) = post(json!({"basename": "q", "create": false})).await;
    assert_eq!(m["slug"], "o/q");
    let (_, m) = post(json!({"candidate": "n/new", "remotes": ["git@h:n/new.git"], "basename": "new", "create": true})).await;
    assert_eq!(m["how"], "created");
    let (_, row) = s
        .get("/projects?filter=%7B%22slug%22%3A%22n%2Fnew%22%7D")
        .await;
    assert_eq!(row[0]["remotes"], json!(["git@h:n/new.git"]));
    assert!(row[0].get("keys").is_none());
    let (_, m) = post(json!({"basename": "zzz", "create": false})).await;
    assert_eq!(m["how"], "none");
}

#[tokio::test]
async fn test_project_reports_a_checkout_that_could_be_several() {
    let s = Seeded::new().await;
    let created = json!({"candidate": "x/p", "basename": "elsewhere", "create": true});
    s.send(Method::POST, "/do/project", "ownerkey", Some(created))
        .await;
    let (_, m) = s
        .send(
            Method::POST,
            "/do/project",
            "ownerkey",
            Some(json!({"basename": "p", "create": true})),
        )
        .await;
    assert_eq!(
        m,
        json!({"slug": null, "how": "ambiguous", "matches": ["o/p", "x/p"]})
    );
}

#[tokio::test]
async fn test_reindex_rebuilds_every_items_search_row() {
    let s = Seeded::new().await;
    let (status, out) = s
        .send(
            Method::POST,
            "/do/reindex",
            "ownerkey",
            Some(json!({"project": "o/p"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(out, json!({"project": "o/p", "items": 12}));
    let hits = s.ok("/search?project=o/p&q=Claimed").await;
    let mut found = ids(&hits);
    found.sort_unstable();
    assert_eq!(found, ["T4", "T5"]);
}

/// `url` with its credentials replaced.
fn as_role(url: &str, role: &str, password: &str) -> String {
    let (scheme, rest) = url.split_once("://").unwrap();
    let (_, host) = rest.split_once('@').unwrap();
    format!("{scheme}://{role}:{password}@{host}")
}

#[tokio::test]
async fn test_state_reads_never_select_an_items_body() {
    use sea_orm::{ConnectOptions, ConnectionTrait, Database};

    let s = Seeded::new().await;
    let role = format!("reader_{}", std::process::id());
    s.db.db
        .execute_unprepared(&format!(
            "DROP ROLE IF EXISTS {role}; CREATE ROLE {role} LOGIN PASSWORD 'pw'; \
             GRANT USAGE ON SCHEMA public TO {role}; \
             DO $$ DECLARE t text; c text; BEGIN \
               FOR t IN SELECT tablename FROM pg_tables WHERE schemaname='public' AND tablename<>'items' LOOP \
                 EXECUTE format('GRANT SELECT ON %I TO {role}', t); END LOOP; \
               SELECT string_agg(quote_ident(column_name), ', ') INTO c FROM information_schema.columns \
                 WHERE table_schema='public' AND table_name='items' AND column_name<>'body'; \
               EXECUTE format('GRANT SELECT (%s) ON items TO {role}', c); \
             END $$;"
        ))
        .await
        .unwrap();
    let mut options = ConnectOptions::new(as_role(&s.db.url(), &role, "pw"));
    options.max_connections(2).sqlx_logging(false);
    let narrow = Database::connect(options).await.unwrap();
    let keys = Keys::parse("devbox owner ownerkey").unwrap();
    let app = app(&narrow, keys);
    let mut seen = Vec::new();
    for uri in ["/graph?project=o/p", "/status?project=o/p"] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(uri)
                    .header(AUTHORIZATION, "Bearer ownerkey")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        seen.push((uri, resp.status()));
    }
    narrow.close().await.ok();
    s.db.db
        .execute_unprepared(&format!("DROP OWNED BY {role}; DROP ROLE {role};"))
        .await
        .unwrap();
    for (uri, status) in seen {
        assert_eq!(status, StatusCode::OK, "{uri}");
    }
}

#[tokio::test]
async fn test_a_project_with_an_empty_key_list_reads_every_item_by_its_type() {
    let s = Seeded::new().await;
    s.db.seed(
        "INSERT INTO projects (slug, created_at, updated_at) VALUES ('o/e', 'c', 'u'); \
         INSERT INTO items (rid, project, key, num, title, state, body, type, opened_at, updated_at) VALUES \
           (200, 'o/e', 'A', 1, 'Plan', 'open', 'x', 'plan', 'o', 'u'), \
           (201, 'o/e', 'T', 1, 'Member', 'open', 'x', 'task', 'o', 'u'), \
           (202, 'o/e', 'Q', 1, 'Which', 'open', 'x', 'question', 'o', 'u'); \
         INSERT INTO assignments (rid, assignee, kind, started_at, host) VALUES (202, 'owner', 'ask', 'o', ''); \
         UPDATE items SET parent_rid=200 WHERE rid=201;",
    )
    .await;
    assert_eq!(s.ok("/show/A1?project=o/e").await["word"], "under way");
    assert_eq!(
        s.ok("/show/Q1?project=o/e").await["word"],
        "waiting on owner"
    );
    assert_eq!(s.ok("/show/T1?project=o/e").await["word"], "ready");
    assert_eq!(ids(&s.ok("/next?project=o/e").await), ["T1"]);
    let (_, row) = s
        .get("/projects?filter=%7B%22slug%22%3A%22o%2Fe%22%7D")
        .await;
    assert!(row[0].get("keys").is_none());
}

#[tokio::test]
async fn test_a_dropped_member_reads_the_same_on_the_graph_and_metrics() {
    let s = Seeded::new().await;
    s.db.seed(
        "INSERT INTO items (rid, project, key, num, title, state, resolution, opened_at, updated_at) VALUES \
         (20, 'o/p', 'T', 20, 'Dropped under plan', 'dropped', 'dup', '2026-01-01T00:00:00Z', 'u20'); \
         UPDATE items SET parent_rid=11 WHERE rid=20;",
    )
    .await;
    let g = s.ok("/graph?project=o/p").await;
    let fields = |p: &Value| json!([p["done"], p["dropped"], p["total"], p["counted"]]);
    let on_graph = fields(&node(&g, "A2")["progress"]);
    let on_metrics = fields(&s.ok("/metrics?project=o/p&scope=plan&plan=A2").await["progress"]);
    assert_eq!(on_graph, json!([1, 1, 2, 1]));
    assert_eq!(on_metrics, on_graph);
    assert!(node(&g, "A2")["due"] == true, "{g}");
}

#[tokio::test]
async fn test_metrics_of_the_project_serve_areas_and_days() {
    let s = Seeded::new().await;
    let m = s.ok("/metrics?project=o/p&scope=project&days=3").await;
    assert_eq!(m["scope"], "project");
    assert_eq!(m["daily"].as_array().unwrap().len(), 3);
    assert_eq!(m["areas"][0]["name"], "general");
    assert!(m["progress"]["total"].as_u64().unwrap() >= 10, "{m}");
}

const OVERLAP_SEED: &str = "INSERT INTO projects (slug, skills, created_at, updated_at) VALUES \
     ('o/h', '{\"dispatch_overlap\":\"hold\"}', 'c', 'u'), ('o/a', '{\"dispatch_overlap\":\"allow\"}', 'c', 'u'); \
     INSERT INTO items (rid, project, key, num, title, state, body, type, opened_at, updated_at) VALUES \
       (300, 'o/h', 'T', 1, 'Held', 'open', 'x', 'task', '2026-01-01T00:00:00Z', 'u'), \
       (301, 'o/h', 'T', 2, 'Overlaps', 'open', 'x', 'task', '2026-01-02T00:00:00Z', 'u'), \
       (302, 'o/h', 'T', 3, 'Elsewhere', 'open', 'x', 'task', '2026-01-03T00:00:00Z', 'u'), \
       (303, 'o/h', 'T', 4, 'No files', 'open', 'x', 'task', '2026-01-04T00:00:00Z', 'u'), \
       (310, 'o/a', 'T', 1, 'Held', 'open', 'x', 'task', '2026-01-01T00:00:00Z', 'u'), \
       (311, 'o/a', 'T', 2, 'Overlaps', 'open', 'x', 'task', '2026-01-02T00:00:00Z', 'u'); \
     INSERT INTO assignments (rid, assignee, kind, started_at, branch, host) VALUES \
       (300, 'agent', 'claim', 'c', 'b', 'h'), (310, 'agent', 'claim', 'c', 'b', 'h'); \
     INSERT INTO links (rid, kind, to_path) VALUES \
       (300, 'cites_file', 'lib/shared.rs'), (301, 'cites_file', 'lib/shared.rs'), \
       (302, 'cites_file', 'lib/own.rs'), (310, 'cites_file', 'lib/shared.rs'), \
       (311, 'cites_test', 'lib/shared.rs');";

#[tokio::test]
async fn test_next_names_the_claimed_item_and_file_that_hold_an_overlapping_item() {
    let s = Seeded::new().await;
    s.db.seed(OVERLAP_SEED).await;
    let rows = s.ok("/next?project=o/h").await;
    let by = |id: &str| {
        rows.as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == id)
            .cloned()
    };
    let held = by("T2").unwrap();
    assert_eq!(held["overlap_id"], "T1");
    assert_eq!(held["overlap_file"], "lib/shared.rs");
    assert!(by("T3").unwrap()["overlap_id"].is_null());
    assert!(by("T4").unwrap()["overlap_id"].is_null());
    assert!(by("T1").is_none());
}

#[tokio::test]
async fn test_the_allow_fact_turns_the_overlap_hold_off() {
    let s = Seeded::new().await;
    s.db.seed(OVERLAP_SEED).await;
    let rows = s.ok("/next?project=o/a").await;
    assert_eq!(rows.as_array().unwrap().len(), 1);
    assert!(rows[0]["overlap_id"].is_null());
}

#[tokio::test]
async fn test_owner_lists_issue_the_same_statements_for_any_number_of_rows() {
    let mut scratch = Scratch::new(2).await;
    scratch.seed(SEED).await;
    scratch.seed(crate::tests::TYPES_BY_KEY).await;
    let issued = Arc::new(AtomicUsize::new(0));
    let seen = issued.clone();
    scratch.db.set_metric_callback(move |info| {
        let _ = &info.statement.sql;
        seen.fetch_add(1, Ordering::SeqCst);
    });
    let keys = Keys::parse("devbox owner ownerkey").unwrap();
    let s = Seeded {
        app: app(&scratch.db, keys),
        db: scratch,
    };
    let count = async |path: &str| {
        issued.store(0, Ordering::SeqCst);
        let rows = s.ok(path).await.as_array().unwrap().len();
        (rows, issued.load(Ordering::SeqCst))
    };
    let (few_todo, few_questions) = (
        count("/todo?project=o/p").await,
        count("/questions?project=o/p&close_to=true").await,
    );
    let extra: String = (0..10)
        .flat_map(|n| {
            let rid = 500 + n;
            [
                format!(
                    "INSERT INTO items (rid, project, key, num, title, state, body, opened_at, updated_at, parent_rid) \
                     VALUES ({rid}, 'o/p', 'Q', {}, 'Asked {n}', 'open', '', 'o', 'u', 4); ",
                    100 + n
                ),
                format!(
                    "INSERT INTO assignments (rid, assignee, kind, started_at, branch, host) \
                     VALUES ({rid}, 'owner', 'ask', 'o', NULL, ''); \
                     INSERT INTO item_labels (rid, label_id) VALUES ({rid}, 91); "
                ),
            ]
        })
        .collect();
    s.db.seed(&extra).await;
    let (many_todo, many_questions) = (
        count("/todo?project=o/p").await,
        count("/questions?project=o/p&close_to=true").await,
    );
    assert!(many_todo.0 > few_todo.0 || many_questions.0 > few_questions.0);
    assert_eq!(many_todo.1, few_todo.1, "todo");
    assert_eq!(many_questions.1, few_questions.1, "questions");
}

/// Counts the statements whose text holds `marker`, over a scratch seeded as the other board tests.
async fn counting(marker: &'static str) -> (Seeded, Arc<AtomicUsize>) {
    let mut scratch = Scratch::new(2).await;
    scratch.seed(SEED).await;
    scratch.seed(crate::tests::TYPES_BY_KEY).await;
    let reads = Arc::new(AtomicUsize::new(0));
    let seen = reads.clone();
    scratch.db.set_metric_callback(move |info| {
        if info.statement.sql.contains(marker) {
            seen.fetch_add(1, Ordering::SeqCst);
        }
    });
    let keys = Keys::parse("devbox owner ownerkey").unwrap();
    let s = Seeded {
        app: app(&scratch.db, keys),
        db: scratch,
    };
    (s, reads)
}

/// The plan A1 retitled through the edit verb.
async fn retitle_plan(s: &Seeded, title: &str) {
    let (status, body) = s
        .send(
            Method::POST,
            "/do/edit",
            "ownerkey",
            Some(json!({
                "project": "o/p", "id": "A1",
                "set": [{"field": "title", "value": title}],
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

fn plan_titles(summary: &Value) -> Vec<&str> {
    summary["plans"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["title"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn test_summary_reads_the_items_once_until_a_write() {
    let (s, reads) = counting("FROM items WHERE project=$1 ORDER BY rid").await;
    let first = s.ok("/summary?project=o/p").await;
    let again = s.ok("/summary?project=o/p").await;
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    assert_eq!(first, again);
    retitle_plan(&s, "Renamed plan").await;
    let after = s.ok("/summary?project=o/p").await;
    assert_eq!(reads.load(Ordering::SeqCst), 2);
    assert!(plan_titles(&after).contains(&"Renamed plan"), "{after}");
}

#[tokio::test]
async fn test_summary_and_metrics_share_the_core_board() {
    let (s, reads) = counting("FROM items WHERE project=$1 ORDER BY rid").await;
    s.ok("/summary?project=o/p").await;
    s.ok("/metrics?project=o/p&scope=project&days=14").await;
    s.ok("/metrics?project=o/p&scope=releases").await;
    assert_eq!(reads.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn test_status_and_next_read_the_queue_items_once_until_a_write() {
    let (s, reads) = counting("decision IS NOT NULL AS decided").await;
    s.ok("/status?project=o/p").await;
    s.ok("/next?project=o/p&n=8").await;
    s.ok("/status?project=o/p").await;
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    let (status, body) = s
        .send(
            Method::POST,
            "/do/priority",
            "ownerkey",
            Some(json!({"project": "o/p", "ids": ["T1"], "tier": "critical"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let next = s.ok("/next?project=o/p&n=8").await;
    assert_eq!(reads.load(Ordering::SeqCst), 2);
    assert_eq!(next[0]["id"], "T1", "{next}");
}

#[tokio::test]
async fn test_a_project_board_is_kept_apart_from_another_projects_write() {
    let (s, reads) = counting("FROM items WHERE project=$1 ORDER BY rid").await;
    s.ok("/summary?project=o/p").await;
    let (status, body) = s
        .send(
            Method::POST,
            "/do/fact",
            "ownerkey",
            Some(json!({"project": "o/q", "key": "owner", "value": "Ana"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    s.ok("/summary?project=o/p").await;
    assert_eq!(reads.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn test_graph_reads_links_in_the_unique_index_order() {
    use sea_orm::{ConnectionTrait, Statement};
    let s = Seeded::new().await;
    let row = s
        .db
        .db
        .query_one_raw(Statement::from_string(
            sea_orm::DatabaseBackend::Postgres,
            "SELECT indexdef FROM pg_indexes WHERE tablename='links' AND indexdef LIKE 'CREATE UNIQUE%' AND indexname<>'links_pkey'",
        ))
        .await
        .unwrap()
        .unwrap();
    let def: String = row.try_get("", "indexdef").unwrap();
    let columns = def.rsplit_once('(').unwrap().1.trim_end_matches(')');
    let order = crate::reads::board::LINK_ORDER.replace("l.", "");
    assert_eq!(columns, order, "{def}");
}
