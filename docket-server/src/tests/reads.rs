use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header::AUTHORIZATION};
use std::sync::Arc;

use serde_json::{Value, json};
use tower::ServiceExt;

use crate::app;
use crate::auth::Keys;

use docket_migration::scratch::Scratch;

const SEED: &str = r#"
INSERT INTO projects (slug, skills, created_at, updated_at) VALUES ('o/p', '{}', 'c', 'u'),
  ('o/r', '{}', 'c', 'u'),
  ('o/s', '{}', 'c', 'u');
INSERT INTO items (rid, project, key, num, title, state, resolution, body, opened_at, updated_at) VALUES
  (302, 'o/s', 'T', 1, 'Opened and done', 'done', 'ok', '', 'o02', 'u02'),
  (303, 'o/s', 'T', 2, 'Opened and dropped', 'dropped', 'dup', '', 'o03', 'u03'),
  (304, 'o/s', 'T', 3, 'Related and done', 'done', 'ok', '', 'o04', 'u04'),
  (305, 'o/s', 'T', 4, 'Related and dropped', 'dropped', 'dup', '', 'o05', 'u05');
INSERT INTO items (rid, project, key, num, title, state, body, opened_at, updated_at) VALUES
  (300, 'o/s', 'A', 1, 'Plan', 'open', '', 'o00', 'u00'),
  (301, 'o/s', 'CON', 1, 'Concept', 'open', '', 'o01', 'u01'),
  (306, 'o/s', 'T', 5, 'Opened and waiting', 'open', '', 'o06', 'u06'),
  (307, 'o/s', 'T', 6, 'Related and waiting', 'open', '', 'o07', 'u07'),
  (308, 'o/s', 'T', 7, 'later', 'open', '', 'o08', 'u08');
INSERT INTO dependencies (rid, on_rid, created_at) VALUES (306, 308, 'w06'), (307, 308, 'w07');
UPDATE items SET parent_rid=300 WHERE rid IN (302, 303, 306);
INSERT INTO links (rid, kind, to_rid) VALUES
  (300, 'related', 301), (304, 'related', 301), (305, 'related', 301), (307, 'related', 301);
INSERT INTO items (rid, project, key, num, title, state, body, opened_at, updated_at) VALUES
  (130, 'o/r', 'T', 1, 'Two releases out', 'open', '', 'o30', 'u30'),
  (131, 'o/r', 'T', 2, 'Next release', 'open', '', 'o31', 'u31'),
  (132, 'o/r', 'T', 3, 'This release, low', 'open', '', 'o32', 'u32'),
  (133, 'o/r', 'T', 4, 'Docs', 'open', '', 'o33', 'u33');
INSERT INTO items (rid, project, key, num, title, state, resolution, body, opened_at, updated_at)
  SELECT 200 + n, 'o/r', 'T', 100 + n, 'Closed ' || n, 'done', 'ok',
         '', 'o' || lpad(n::text, 3, '0'), 'u' || lpad((100 - n)::text, 3, '0')
  FROM generate_series(1, 30) AS n;
INSERT INTO items (rid, project, key, num, title, state, resolution, body, opened_at, updated_at) VALUES
  (240, 'o/r', 'T', 140, 'Dropped in next', 'dropped', 'dup', '', 'o40', 'u40'),
  (241, 'o/r', 'T', 141, 'Dropped in current', 'dropped', 'dup', '', 'o41', 'u41');
INSERT INTO items (rid, project, key, num, title, state, resolution, decision, decided_at, opened_at, updated_at) VALUES
  (242, 'o/r', 'Q', 1, 'Decided in next', 'done', 'ok', 'Derived from X: yes', 'd42', 'o42', 'u42'),
  (243, 'o/r', 'Q', 2, 'Decided in current', 'done', 'ok', 'Derived from X: no', 'd43', 'o43', 'u43');
INSERT INTO releases (id, project, name, position) VALUES
  (1, 'o/r', '1.0', 0), (2, 'o/r', '1.1', 1), (3, 'o/r', '1.2', 2);
UPDATE items SET release_id = r.id FROM releases r
  WHERE items.project = 'o/r' AND r.project = 'o/r' AND r.name = CASE
    WHEN items.rid = 130 OR items.rid BETWEEN 201 AND 205 THEN '1.2'
    WHEN items.rid IN (131, 240, 242) OR items.rid BETWEEN 208 AND 230 THEN '1.1'
    WHEN items.rid IN (133, 207) THEN 'docs' ELSE '1.0' END;
INSERT INTO items (rid, project, key, num, title, state, complexity, body, opened_at, updated_at) VALUES
  (1, 'o/p', 'T', 1, 'Plain fix', 'open', NULL, '', 'o01', 'u01'),
  (2, 'o/p', 'T', 2, 'Urgent fix', 'open', NULL, '', 'o02', 'u02'),
  (3, 'o/p', 'T', 3, 'Ranked fix', 'open', 'low', '', 'o03', 'u03'),
  (4, 'o/p', 'PK', 1, 'Package done', 'open', NULL, '', 'o04', 'u04'),
  (6, 'o/p', 'PK', 2, 'Package live', 'open', NULL, '', 'o06', 'u06'),
  (7, 'o/p', 'T', 5, 'Member open', 'open', NULL, '', 'o07', 'u07'),
  (8, 'o/p', 'Q', 1, 'Open lantern choice', 'open', NULL, '', 'o08', 'u08'),
  (12, 'o/p', 'T', 8, 'Inbox item', 'open', NULL, '', 'o12', 'u12'),
  (13, 'o/p', 'T', 9, 'Held theme', 'open', NULL, 'sync', 'o13', 'u13'),
  (15, 'o/p', 'CON', 1, 'Concept', 'open', NULL, '', 'o15', 'u15');
INSERT INTO items (rid, project, key, num, title, state, resolution, body, opened_at, updated_at) VALUES
  (5, 'o/p', 'T', 4, 'Member closed', 'done', 'abc', '', 'o05', 'u05'),
  (14, 'o/p', 'T', 10, 'Dropped one', 'dropped', 'dup', '', 'o14', 'u14'),
  (17, 'o/p', 'T', 11, 'Synced thing', 'done', 'ok', 'the sync queue body', 'o17', 'u17');
INSERT INTO labels (id, project, name) VALUES (1, 'o/p', 'sync'), (2, 'o/p', 'roadmap'), (3, 'o/p', 'group:g');
INSERT INTO item_labels (rid, label_id) VALUES (8, 1), (13, 2), (14, 3), (17, 3);
INSERT INTO items (rid, project, key, num, title, state, decision, decided_at, opened_at, updated_at) VALUES
  (9, 'o/p', 'Q', 2, 'Decided lantern choice', 'open', 'Derived from CID1: keep it', 'd09', 'o09', 'u09');
INSERT INTO items (rid, project, key, num, title, state, opened_at, updated_at) VALUES
  (10, 'o/p', 'T', 6, 'Waiting', 'open', 'o10', 'u10');
INSERT INTO dependencies (rid, on_rid, created_at) VALUES (10, 1, 'w10');
INSERT INTO items (rid, project, key, num, title, state, opened_at, updated_at) VALUES
  (16, 'o/p', 'A', 1, 'Plan', 'open', 'o16', 'u16');
INSERT INTO items (rid, project, key, num, title, state, opened_at, updated_at) VALUES
  (11, 'o/p', 'T', 7, 'Claimed', 'open', 'o11', 'u11');
INSERT INTO assignments (rid, assignee, kind, started_at, branch, host) VALUES
  (8, 'owner', 'ask', 'o08', NULL, ''), (11, 'agent', 'claim', 'c11', 'b', 'h');
UPDATE items SET parent_rid=4 WHERE rid=5;
UPDATE items SET parent_rid=6 WHERE rid=7;
UPDATE items SET parent_rid=16 WHERE rid IN (2, 3);
INSERT INTO links (rid, kind, to_rid) VALUES (1, 'related', 15), (3, 'origin', 2);
INSERT INTO links (rid, kind, to_path, to_line) VALUES (17, 'cites_file', 'src/sync.py', 3);
INSERT INTO events (uid, project, rid, at, host, kind, note, data) VALUES
  ('e1', 'o/p', 1, 'e01', 'devbox', 'decided', 'chose X', '{"derived": "CID2"}');
INSERT INTO events (uid, project, rid, at, host, branch, kind, note) VALUES
  ('m1', 'o/p', 1, '2026-10-02T08:59:50Z', 'devbox', NULL, 'opened', NULL),
  ('m2', 'o/p', 5, '2026-10-02T09:00:10Z', 'devbox', 'main', 'closed', 'done at abc'),
  ('m3', 'o/p', 11, '2026-10-02T09:00:20Z', 'devbox', 'b', 'claimed', NULL),
  ('m4', 'o/p', 17, '2026-10-02T09:00:40Z', 'devbox', NULL, 'closed', NULL),
  ('m5', 'o/p', 17, '2026-10-02T09:00:50Z', 'devbox', NULL, 'edited', NULL);
INSERT INTO search_text (rid, id, title, body, files) VALUES
  (1, 'T1', 'Plain fix thing', '', ''),
  (8, 'Q1', 'Open lantern choice', '', ''),
  (9, 'Q2', 'Decided lantern choice', '', ''),
  (13, 'T9', 'Held theme', 'sync', ''),
  (17, 'T11', 'Synced thing', 'the sync queue body', 'src/sync.py'),
  (302, 'T1', 'Opened and done', 'lamp', ''),
  (303, 'T2', 'Opened and dropped', 'lamp', ''),
  (304, 'T3', 'Related and done', 'lamp', '');
INSERT INTO projects (slug, skills, created_at, updated_at) VALUES ('o/a', '{}', 'c', 'u');
INSERT INTO areas (id, project, name, description, position, priority) VALUES
  (1, 'o/a', 'lanterns', 'Paper lights', 1, NULL), (2, 'o/a', 'kites', 'Things that fly', 2, 'high');
INSERT INTO items (rid, project, key, num, title, state, resolution, body, opened_at, updated_at, area_id) VALUES
  (500, 'o/a', 'T', 1, 'Fold the tail', 'open', NULL, '', 'o50', 'u50', 2),
  (501, 'o/a', 'T', 2, 'Tie the string', 'done', 'ok', '', 'o51', 'u51', 2),
  (502, 'o/a', 'T', 3, 'Trim the wick', 'open', NULL, '', 'o52', 'u52', 1);
INSERT INTO projects (slug, skills, created_at, updated_at) VALUES ('o/f', '{}', 'c', 'u');
INSERT INTO areas (id, project, name, description, position, priority) VALUES
  (21, 'o/f', 'Kites', 'Things that fly', 1, NULL), (22, 'o/f', 'ropes', 'Things that tie', 2, NULL);
INSERT INTO items (rid, project, key, num, title, state, resolution, body, opened_at, updated_at, area_id, priority) VALUES
  (700, 'o/f', 'T', 1, 'Patch the sail', 'done', 'ok', '', 'o2', 'u3', 21, 'normal'),
  (701, 'o/f', 'T', 2, 'Splice the line', 'done', 'ok', '', 'o3', 'u2', 22, 'high'),
  (702, 'o/f', 'Q', 1, 'Which spool', 'done', 'ok', '', 'o1', 'u1', 21, 'normal'),
  (703, 'o/f', 'T', 3, 'Blocker', 'open', NULL, '', 'o4', 'u4', 21, 'normal'),
  (704, 'o/f', 'T', 4, 'Waits first', 'open', NULL, '', 'o5', 'u5', 21, 'normal'),
  (705, 'o/f', 'T', 5, 'Waits second', 'open', NULL, '', 'o6', 'u6', 22, 'high');
INSERT INTO dependencies (rid, on_rid, created_at) VALUES (704, 703, 'w1'), (705, 703, 'w2');
INSERT INTO projects (slug, skills, created_at, updated_at) VALUES ('o/j', '{}', 'c', 'u');
INSERT INTO items (rid, project, key, num, title, state, opened_at, updated_at) VALUES
  (800, 'o/j', 'T', 1, 'Run one', 'open', 'o1', 'u1'), (801, 'o/j', 'T', 2, 'Run two', 'open', 'o2', 'u2');
INSERT INTO assignments (rid, assignee, kind, started_at, branch, host, machine, job) VALUES
  (800, 'agent', 'claim', 'c80', 'jb', 'h', 'alpha', 'job-a'), (801, 'agent', 'claim', 'c81', 'jb2', 'h', 'beta', NULL);
UPDATE assignments SET machine='alpha', job='job-p' WHERE rid=11;
UPDATE items SET priority='high' WHERE rid IN (2, 130);
UPDATE items SET priority='critical' WHERE rid=6;
UPDATE items SET priority='low' WHERE rid=132;
"#;

async fn seeded() -> (Router, Scratch) {
    let s = Scratch::new(2).await;
    s.seed(SEED).await;
    s.seed(crate::tests::TYPES_BY_KEY).await;
    (app(&s.db, Keys::parse("devbox agent secret").unwrap()), s)
}

async fn get(path: &str) -> (StatusCode, Value) {
    let uri = match (path.contains("project="), path.contains('?')) {
        (true, _) => path.to_string(),
        (false, true) => format!("{path}&project=o/p"),
        (false, false) => format!("{path}?project=o/p"),
    };
    let req = Request::builder()
        .uri(uri)
        .header(AUTHORIZATION, "Bearer secret")
        .body(Body::empty())
        .unwrap();
    let (app, _db) = seeded().await;
    let resp = app.oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn ids(path: &str) -> Vec<String> {
    let (status, body) = get(path).await;
    assert_eq!(status, StatusCode::OK, "{path}: {body}");
    body.as_array()
        .unwrap_or_else(|| panic!("{path} gave {body}"))
        .iter()
        .map(|r| r["id"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn test_next_orders_by_priority_then_age_alone() {
    assert_eq!(
        ids("/next").await,
        ["T2", "PK1", "Q2", "T1", "T3", "T5", "T8", "T9", "CON1"]
    );
    assert_eq!(ids("/next?n=2").await, ["T2", "PK1"]);
    let (_, rows) = get("/next?n=1").await;
    assert_eq!(rows[0]["priority"], "high");
    assert_eq!(rows[0]["word"], "ready");
    assert!(rows[0].get("eff_tier").is_none());
    assert_eq!(get("/show/T8").await.1["word"], "ready");
}

#[tokio::test]
async fn test_next_orders_by_release_then_priority() {
    assert_eq!(
        ids("/next?project=o/r&any_release=true").await,
        ["T3", "T2", "T1", "T4"]
    );
}

#[tokio::test]
async fn test_next_holds_to_the_current_release_unless_any_is_asked() {
    let current = ids("/next?project=o/r").await;
    let all = ids("/next?project=o/r&any_release=true").await;
    assert!(current.len() < all.len(), "{current:?} against {all:?}");
    assert_eq!(all[..current.len()], current[..]);
}

#[tokio::test]
async fn test_next_by_role() {
    assert_eq!(
        ids("/next?role=work").await,
        ["T2", "T1", "T3", "T5", "T8", "T9", "CON1"]
    );
    assert_eq!(ids("/next?role=plan").await, ["Q2"]);
    assert_eq!(ids("/next?role=audit").await, ["PK1"]);
    assert_eq!(ids("/next?role=plan,work").await[0], "T2");
}

#[tokio::test]
async fn test_next_rows_carry_their_role_and_what_they_unblock() {
    let (_, rows) = get("/next").await;
    let role = |id: &str| {
        rows.as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == id)
            .unwrap()["role"]
            .clone()
    };
    assert_eq!(role("T2"), "build");
    assert_eq!(role("Q2"), "plan");
    assert_eq!(rows[0]["unblocks"], 0);
    let (_, one) = get("/next?id=Q2").await;
    assert_eq!(one.as_array().unwrap().len(), 1);
    assert_eq!(one[0]["id"], "Q2");
}

#[tokio::test]
async fn test_next_narrows_by_key_priority_under_label_and_complexity() {
    assert_eq!(ids("/next?label=roadmap").await, ["T9"]);
    assert_eq!(ids("/next?theme=Roadmap").await, ["T9"]);
    assert_eq!(ids("/next?label=road").await.len(), 0);
    assert_eq!(
        ids("/next?key=t").await,
        ["T2", "T1", "T3", "T5", "T8", "T9"]
    );
    assert_eq!(ids("/next?key=CON").await, ["CON1"]);
    assert_eq!(ids("/next?key=PK").await, ["PK1"]);
    assert_eq!(ids("/next?priority=high").await, ["T2"]);
    assert_eq!(ids("/next?under=A1").await, ["T2", "T3"]);
    assert_eq!(ids("/next?complexity=low").await, ["T3"]);
}

#[tokio::test]
async fn test_next_refuses_bad_choices_and_unknown_targets() {
    assert_eq!(get("/next?role=x").await.0, StatusCode::BAD_REQUEST);
    assert_eq!(
        get("/next?priority=urgent").await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(get("/next?under=zz").await.0, StatusCode::BAD_REQUEST);
    assert_eq!(get("/next?under=T99").await.0, StatusCode::NOT_FOUND);
    assert_eq!(get("/next?project=o/none").await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_owner_lists_todo_questions_research() {
    assert_eq!(ids("/todo").await, ["Q2", "Q1"]);
    assert_eq!(ids("/questions").await, ["Q1"]);
    assert_eq!(ids("/questions?label=SYNC").await, ["Q1"]);
    assert_eq!(ids("/questions?theme=sync").await, ["Q1"]);
    assert_eq!(ids("/questions?theme=road").await.len(), 0);
    assert_eq!(ids("/research").await, ["Q2"]);
    let (_, todo) = get("/todo").await;
    assert_eq!(todo[0]["owner_group"], "derived");
    assert_eq!(todo[1]["word"], "waiting on owner");
    assert_eq!(todo[1]["owner_group"], "question");
    assert_eq!(todo[1]["group"], Value::Null);
}

#[tokio::test]
async fn test_questions_carry_the_nearest_decided_question() {
    let (_, plain) = get("/questions").await;
    assert_eq!(plain[0]["id"], "Q1");
    assert!(plain[0].get("close_to").is_none(), "{}", plain[0]);
    let (_, rows) = get("/questions?close_to=true").await;
    assert_eq!(rows[0]["id"], "Q1");
    assert_eq!(rows[0]["close_to"]["id"], "Q2");
    assert_eq!(
        rows[0]["close_to"]["decision"],
        "Derived from CID1: keep it"
    );
}

#[tokio::test]
async fn test_list_rows_carry_no_body_and_show_does() {
    for path in ["/todo", "/next?n=100", "/questions"] {
        let (status, rows) = get(path).await;
        assert_eq!(status, StatusCode::OK, "{path}: {rows}");
        let rows = rows.as_array().unwrap();
        assert!(!rows.is_empty(), "{path} gave no rows");
        for row in rows {
            assert!(row.get("body").is_none(), "{path}: {row}");
        }
    }
    let (_, shown) = get("/show/T11").await;
    assert_eq!(shown["body"], "the sync queue body");
}

#[tokio::test]
async fn test_waiting_rows_carry_the_word_and_title_of_an_item_target() {
    let (_, rows) = get("/waiting").await;
    let held = rows.as_array().unwrap().iter().find(|r| r["id"] == "T6");
    let target = &held.unwrap()["wait_target"];
    assert_eq!(target["word"], "ready");
    assert_eq!(target["title"], "Plain fix");
    assert!(rows.as_array().unwrap().iter().all(|r| r["id"] != "A1"));
}

#[tokio::test]
async fn test_state_lists_waiting_wip_done_dropped_groups() {
    assert_eq!(ids("/waiting").await, ["T6"]);
    assert_eq!(ids("/waiting?on=item").await, ["T6"]);
    assert_eq!(get("/waiting?on=x").await.0, StatusCode::BAD_REQUEST);
    assert_eq!(ids("/wip").await, ["T7"]);
    let open = ids("/open").await;
    assert!(open.contains(&"T7".to_string()) && !open.contains(&"T4".to_string()));
    assert_eq!(ids("/wip?host=other").await.len(), 0);
    assert_eq!(ids("/done").await, ["T11", "T4"]);
    assert_eq!(ids("/done?n=1&key=t").await, ["T11"]);
    assert_eq!(ids("/dropped").await, ["T10"]);
    assert_eq!(ids("/groups").await, ["T10", "T11"]);
    assert_eq!(ids("/groups?name=g").await, ["T10", "T11"]);
    assert_eq!(ids("/groups?name=none").await, Vec::<String>::new());
    let (_, wip) = get("/wip").await;
    assert_eq!(wip[0]["word"], "in progress");
}

#[tokio::test]
async fn test_job_claims_of_every_project_come_in_one_answer() {
    let (status, rows) = get("/jobs/claims").await;
    assert_eq!(status, StatusCode::OK, "{rows}");
    let seen: Vec<(String, String, String)> = rows
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            let text = |k: &str| r[k].as_str().unwrap().to_string();
            (text("project"), text("id"), text("claim_on"))
        })
        .collect();
    assert_eq!(
        seen,
        [
            ("o/j".into(), "T1".into(), "alpha".into()),
            ("o/p".into(), "T7".into(), "alpha".into())
        ]
    );
}

#[tokio::test]
async fn test_done_and_dropped_filter_by_release_before_the_page_is_cut() {
    let done = |release: &str, n: u32| format!("/done?project=o/r&release={release}&n={n}");
    assert_eq!(ids(&done("1.2", 20)).await.len(), 5);
    assert_eq!(ids(&done("1.2", 3)).await.len(), 3);
    assert_eq!(ids(&done("1.0", 40)).await, ["Q2", "T106"]);
    assert_eq!(ids("/done?project=o/r&n=20").await.len(), 20);
    assert_eq!(ids("/dropped?project=o/r&release=1.1").await, ["T140"]);
    assert_eq!(ids("/dropped?project=o/r&release=1.0").await, ["T141"]);
    assert_eq!(
        get("/done?project=o/r&release=9.9").await.0,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn test_stored_lists_take_area_priority_sort_and_offset() {
    let list = |route: &str, query: &str| format!("/{route}?project=o/f&{query}");
    assert_eq!(ids(&list("done", "")).await, ["T1", "T2", "Q1"]);
    assert_eq!(ids(&list("done", "area=kites")).await, ["T1", "Q1"]);
    assert_eq!(ids(&list("done", "priority=high")).await, ["T2"]);
    assert_eq!(ids(&list("done", "priority=normal")).await.len(), 3);
    assert_eq!(ids(&list("done", "sort=id&n=1&offset=1")).await, ["T1"]);
    assert_eq!(
        ids(&list("done", "sort=priority")).await,
        ["T2", "T1", "Q1"]
    );
    assert_eq!(ids(&list("done", "sort=opened")).await, ["Q1", "T1", "T2"]);
    assert_eq!(ids(&list("done", "offset=2")).await, ["Q1"]);
    assert_eq!(ids(&list("dropped", "area=ropes")).await.len(), 0);
    assert_eq!(
        get(&list("done", "sort=size")).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        get(&list("done", "priority=urgent")).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(ids(&list("waiting", "")).await, ["T4", "T5"]);
    assert_eq!(ids(&list("waiting", "n=1&offset=1")).await, ["T5"]);
    assert_eq!(ids(&list("waiting", "area=kites")).await, ["T4"]);
    assert_eq!(ids(&list("waiting", "priority=high")).await, ["T5"]);
}

#[tokio::test]
async fn test_lists_under_a_plan_hold_what_it_opened() {
    let under = |route: &str, id: &str| format!("/{route}?project=o/s&under={id}");
    assert_eq!(ids(&under("done", "A1")).await, ["T1"]);
    assert_eq!(ids(&under("dropped", "A1")).await, ["T2"]);
    assert_eq!(ids(&under("waiting", "A1")).await, ["T5"]);
    assert_eq!(ids("/done?project=o/s").await, ["T3", "T1"]);
    assert_eq!(get(&under("done", "T99")).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_search_under_a_plan_holds_what_it_opened() {
    let under = |id: &str| format!("/search?project=o/s&q=lamp&state=any&under={id}");
    assert_eq!(ids("/search?project=o/s&q=lamp&state=any").await.len(), 3);
    let mut opened = ids(&under("A1")).await;
    opened.sort_unstable();
    assert_eq!(opened, ["T1", "T2"]);
    assert_eq!(get(&under("T99")).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_under_lists_every_item_a_plan_opened_whatever_its_word() {
    let under = |id: &str| format!("/under?project=o/s&under={id}");
    assert_eq!(ids(&under("A1")).await, ["T1", "T2", "T5"]);
    assert_eq!(get("/under?project=o/s").await.0, StatusCode::BAD_REQUEST);
    assert_eq!(get(&under("T99")).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_derived_filters_by_release_before_the_page_is_cut() {
    assert_eq!(ids("/derived?project=o/r&release=1.1").await, ["Q1"]);
    assert_eq!(ids("/derived?project=o/r&release=1.0&n=1").await, ["Q2"]);
}

#[tokio::test]
async fn test_status_counts_tickets_in_total_and_every_key() {
    let (status, body) = get("/status").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["project"], "o/p");
    assert_eq!(body["host"], "devbox");
    assert_eq!(body["total"], 17);
    assert_eq!(
        body["by_word"],
        json!({"ready": 8, "done": 2, "waiting on owner": 1, "blocked": 1, "under way": 2,
               "in progress": 1, "dropped": 1, "audit due": 1})
    );
    assert_eq!(
        body["by_key"]["PK"],
        json!({"audit due": 1, "under way": 1})
    );
    assert_eq!(body["by_key"]["CON"], json!({"ready": 1}));
}

#[tokio::test]
async fn test_derived_merges_questions_and_ticket_events_newest_first() {
    let (status, body) = get("/derived").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!([
            {"id": "T1", "state": "open", "at": "e01", "title": "Plain fix", "chose": "chose X", "basis": "CID2"},
            {"id": "Q2", "state": "open", "at": "d09", "title": "Decided lantern choice", "chose": "keep it", "basis": "CID1"}
        ])
    );
    assert_eq!(ids("/derived?n=1").await, ["T1"]);
}

#[tokio::test]
async fn test_search_ranks_with_snippets_and_refuses_bad_queries() {
    let (status, rows) = get("/search?q=sync").await;
    assert_eq!(status, StatusCode::OK);
    let mut found: Vec<&str> = rows
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap())
        .collect();
    found.sort_unstable();
    assert_eq!(found, ["T11", "T9"]);
    for r in rows.as_array().unwrap() {
        assert!(r["snippet"].as_str().unwrap().contains("[sync]"), "{r}");
        assert_eq!(r["snip"], r["snippet"]);
        assert!(r["score"].is_number());
    }
    assert_eq!(ids("/search?q=sync&state=done").await, ["T11"]);
    assert_eq!(ids("/search?q=sync%20queue").await, ["T11"]);
    assert_eq!(
        ids("/search?q=sync%20OR%20plain&raw=true&key=t&n=1")
            .await
            .len(),
        1
    );
    assert_eq!(get("/search?q=%20").await.0, StatusCode::BAD_REQUEST);
    assert_eq!(
        get("/search?q=(((&raw=true").await,
        (StatusCode::OK, json!([]))
    );
    assert_eq!(
        get("/search?q=a&state=closed").await.0,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn test_search_cuts_its_snippets_without_ts_headline() {
    let mut scratch = Scratch::new(2).await;
    scratch.seed(SEED).await;
    scratch.seed(crate::tests::TYPES_BY_KEY).await;
    let headlines = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = headlines.clone();
    scratch.db.set_metric_callback(move |info| {
        if info.statement.sql.contains("ts_headline") {
            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    });
    let app = app(&scratch.db, Keys::parse("devbox agent secret").unwrap());
    let req = Request::builder()
        .uri("/search?project=o/p&q=sync")
        .header(AUTHORIZATION, "Bearer secret")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(headlines.load(std::sync::atomic::Ordering::SeqCst), 0);
}

const SEARCH_SEED: &str = r"
INSERT INTO projects (slug, skills, created_at, updated_at) VALUES ('o/q', '{}', 'c', 'u');
INSERT INTO areas (id, project, name, description, position, priority) VALUES
  (11, 'o/q', 'lanterns', '', 1, NULL), (12, 'o/q', 'kites', '', 2, NULL);
INSERT INTO releases (id, project, name, position) VALUES (11, 'o/q', '1.0', 0), (12, 'o/q', '1.1', 1);
INSERT INTO items (rid, project, key, num, title, state, body, opened_at, updated_at) VALUES
  (600, 'o/q', 'T', 3, 'Plain third', 'open', '', 'o60', 'u60'),
  (601, 'o/q', 'T', 4, 'A lantern for the garden', 'open', 'see T3', 'o61', 'u61'),
  (602, 'o/q', 'T', 5, 'Lantern wick', 'open', 'T3 first', 'o62', 'u62'),
  (603, 'o/q', 'T', 6, 'Lantern frame', 'open', 'T3 again', 'o63', 'u63'),
  (604, 'o/q', 'T', 30, 'Thirty', 'open', '', 'o64', 'u64');
UPDATE items SET release_id=11, area_id=11, priority='low', complexity='low' WHERE rid=601;
UPDATE items SET release_id=12, area_id=12, priority='high', complexity='high' WHERE rid IN (602, 603);
UPDATE items SET priority='critical' WHERE rid=603;
UPDATE items SET state='done', resolution='ok' WHERE rid=603;
INSERT INTO assignments (rid, assignee, kind, started_at, branch, host) VALUES (602, 'agent', 'claim', 'c', 'b', 'h');
INSERT INTO search_text (rid, id, title, body, files) VALUES
  (600, 'T3', 'Plain third', '', ''),
  (601, 'T4', 'A lantern for the garden', 'see T3', ''),
  (602, 'T5', 'Lantern wick', 'T3 first', ''),
  (603, 'T6', 'Lantern frame', 'T3 again', ''),
  (604, 'T30', 'Thirty', '', '');
";

async fn search_ids(path: &str) -> Vec<String> {
    let (app, s) = seeded().await;
    s.seed(SEARCH_SEED).await;
    let req = Request::builder()
        .uri(path)
        .header(AUTHORIZATION, "Bearer secret")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(status, StatusCode::OK, "{path}: {body}");
    body.as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn test_search_takes_the_last_word_as_a_prefix() {
    let found = search_ids("/search?project=o/q&q=lant&state=any").await;
    assert_eq!(found.len(), 3, "{found:?}");
    assert!(!found.contains(&"T3".to_string()));
    assert_eq!(
        search_ids("/search?project=o/q&q=garden%20lant&state=any").await,
        ["T4"]
    );
    let reversed = search_ids("/search?project=o/q&q=lant%20garden&state=any").await;
    assert_eq!(reversed.len(), 0);
}

#[tokio::test]
async fn test_search_puts_an_exact_id_first() {
    for q in ["T3", "t3"] {
        let found = search_ids(&format!("/search?project=o/q&q={q}&state=any")).await;
        assert_eq!(found[0], "T3", "{q}: {found:?}");
        assert!(found.len() > 1);
    }
}

#[tokio::test]
async fn test_search_filters_by_release_area_priority_complexity_and_word_before_the_page() {
    let base = "/search?project=o/q&q=lant&state=any";
    assert_eq!(search_ids(&format!("{base}&release=1.0")).await, ["T4"]);
    assert_eq!(search_ids(&format!("{base}&area=lanterns")).await, ["T4"]);
    let tier_or_higher = |tier: &str| {
        let url = format!("{base}&priority={tier}");
        async move {
            let mut ids = search_ids(&url).await;
            ids.sort_unstable();
            ids
        }
    };
    assert_eq!(tier_or_higher("critical").await, ["T6"]);
    assert_eq!(tier_or_higher("high").await, ["T5", "T6"]);
    assert_eq!(tier_or_higher("normal").await, ["T5", "T6"]);
    assert_eq!(tier_or_higher("low").await, ["T4", "T5", "T6"]);
    assert_eq!(search_ids(&format!("{base}&complexity=low")).await, ["T4"]);
    let mut high = search_ids(&format!("{base}&release=1.1")).await;
    high.sort_unstable();
    assert_eq!(high, ["T5", "T6"]);
    assert_eq!(
        search_ids(&format!("{base}&word=in%20progress")).await,
        ["T5"]
    );
    assert_eq!(search_ids(&format!("{base}&word=done")).await, ["T6"]);
    let all = search_ids(&format!("{base}&release=1.1")).await;
    assert_eq!(
        search_ids(&format!("{base}&release=1.1&n=1&offset=1")).await,
        [all[1].clone()]
    );
    assert_eq!(
        search_ids(&format!("{base}&word=ready&n=1&offset=1")).await,
        Vec::<String>::new()
    );
}

#[tokio::test]
async fn test_similar_matches_title_words_and_cited_files_and_skips_itself() {
    assert_eq!(ids("/similar/T11").await, ["T1"]);
    assert_eq!(ids("/similar/t11?state=open").await, ["T1"]);
    assert_eq!(ids("/similar/T11?state=done").await.len(), 0);
    assert_eq!(ids("/similar/T4").await.len(), 0);
    assert_eq!(get("/similar/T99").await.0, StatusCode::NOT_FOUND);
    let (_, rows) = get("/similar/T11").await;
    assert!(rows[0].get("snippet").is_none());
    assert!(rows[0]["snip"].is_string());
}

#[tokio::test]
async fn test_search_finds_each_part_of_a_path_a_hyphenated_word_and_text_in_brackets() {
    let (app, db) = seeded().await;
    db.seed(
        "INSERT INTO items (rid, project, key, num, title, state, body, opened_at, updated_at) \
         VALUES (30, 'o/p', 'T', 30, 'Parts', 'open', 'x', 'o30', 'u30'); \
         INSERT INTO search_text (rid, id, title, body, files) VALUES (30, 'T30', 'Parts', \
         'Reads `web/src/a.rs:4`, the Content-Range header and <b>bold words</b> at user@host.', 'web/src/a.rs')",
    )
    .await;
    for q in [
        "a.rs",
        "web/src",
        "src/a.rs:4",
        "range",
        "bold",
        "words",
        "host",
    ] {
        let req = Request::builder()
            .uri(format!("/search?project=o/p&q={q}"))
            .header(AUTHORIZATION, "Bearer secret")
            .body(Body::empty())
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let found: Value = serde_json::from_slice(&bytes).unwrap();
        let ids: Vec<&str> = found
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|r| r["id"].as_str())
            .collect();
        assert!(ids.contains(&"T30"), "{q}: {found}");
    }
}

const METRICS_SEED: &str = r#"
INSERT INTO projects (slug, skills, created_at, updated_at) VALUES ('o/m', '{"prices":"opus=10:20"}', 'c', 'u');
INSERT INTO releases (id, project, name, position, target_date) VALUES
  (10, 'o/m', '1.0', 0, '2026-12-01'), (11, 'o/m', '1.1', 1, NULL);
INSERT INTO items (rid, project, key, num, title, state, release_id, resolution, body, opened_at, updated_at) VALUES
  (400, 'o/m', 'A', 1, 'Plan', 'open', 10, NULL, '', '2020-01-01T00:00:00Z', '2020-01-01T00:00:00Z'),
  (401, 'o/m', 'T', 1, 'Shipped', 'done', 10, 'ok', '', '2020-01-01T00:00:00Z', '2020-01-03T00:00:00Z'),
  (402, 'o/m', 'T', 2, 'Waiting for work', 'open', 10, NULL, '', '2020-01-01T00:00:00Z', '2020-01-01T00:00:00Z'),
  (403, 'o/m', 'T', 3, 'Later', 'open', 11, NULL, '', '2020-01-01T00:00:00Z', '2020-01-01T00:00:00Z');
UPDATE items SET parent_rid=400 WHERE rid IN (401, 402);
INSERT INTO events (uid, project, rid, at, host, kind) VALUES
  ('m1', 'o/m', 401, '2020-01-03T00:00:00Z', 'devbox', 'closed');
INSERT INTO assignments (rid, assignee, kind, started_at, ended_at, outcome, host, runner, model, tokens_in, tokens_out, cost_reported) VALUES
  (401, 'agent', 'claim', '2020-01-02T00:00:00Z', '2020-01-02T01:00:00Z', 'landed', 'devbox', 'claude', 'opus', 100, 50, 1.5);
"#;

async fn metrics_of(query: &str) -> (StatusCode, Value) {
    let s = Scratch::new(2).await;
    s.seed(METRICS_SEED).await;
    s.seed(crate::tests::TYPES_BY_KEY).await;
    let app = app(&s.db, Keys::parse("devbox agent secret").unwrap());
    let req = Request::builder()
        .uri(format!("/metrics?project=o/m&{query}"))
        .header(AUTHORIZATION, "Bearer secret")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[tokio::test]
async fn test_metrics_of_a_release_counts_its_items_and_forecasts_from_the_burn() {
    let (status, body) = metrics_of("scope=release&release=1.0").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["progress"]["done"], 1);
    assert_eq!(body["progress"]["total"], 3);
    assert_eq!(
        body["progress"]["open"],
        json!({"under way": 1, "ready": 1})
    );
    assert_eq!(body["lead_time"]["median"], 2 * 86_400);
    assert_eq!(body["cycle_time"]["median"], 86_400);
    assert_eq!(body["time_spent"]["agent"], 3600);
    assert_eq!(body["cost"]["tokens_in"], 100);
    assert_eq!(body["cost"]["cost_reported"], 1.5);
    assert!((body["cost"]["money"].as_f64().unwrap() - 0.002).abs() < 1e-9);
    assert_eq!(body["throughput"].as_array().unwrap().len(), 28);
    let forecast = &body["forecast"];
    assert_eq!(forecast["open"], 2);
    assert_eq!(forecast["converging"], false);
    assert_eq!(forecast["target"], "2026-12-01");
    assert_eq!(forecast["late"], true);
}

#[tokio::test]
async fn test_metrics_of_a_plan_reads_what_it_holds_and_refuses_what_is_not_offered() {
    let (status, body) = metrics_of("scope=plan&plan=A1").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["progress"]["total"], 2);
    assert!(body.get("forecast").is_none());
    assert_eq!(metrics_of("scope=plan").await.0, StatusCode::BAD_REQUEST);
    assert_eq!(metrics_of("scope=sprint").await.0, StatusCode::BAD_REQUEST);
    assert_eq!(
        metrics_of("scope=plan&plan=T99").await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(metrics_of("release=9.9").await.0, StatusCode::CONFLICT);
}

#[tokio::test]
async fn test_metrics_of_the_releases_gives_one_row_each_with_what_a_later_release_holds() {
    let s = Scratch::new(2).await;
    s.seed(METRICS_SEED).await;
    s.seed(crate::tests::TYPES_BY_KEY).await;
    s.seed("INSERT INTO dependencies (rid, on_rid, created_at) VALUES (402, 403, 'c')")
        .await;
    let app = app(&s.db, Keys::parse("devbox agent secret").unwrap());
    let req = Request::builder()
        .uri("/metrics?project=o/m&scope=releases")
        .header(AUTHORIZATION, "Bearer secret")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    let rows = body["releases"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{body}");
    assert_eq!(rows[0]["name"], "1.0");
    assert_eq!(rows[0]["closed"], 1);
    assert_eq!(rows[0]["open"], 2);
    assert_eq!(rows[0]["held_later"], 1);
    assert_eq!(rows[0]["pace"], rows[0]["forecast"]["burn"]);
    assert_eq!(rows[1]["name"], "1.1");
    assert_eq!(rows[1]["held_later"], 0);
}

#[tokio::test]
async fn test_next_and_audit_narrow_to_one_area_ignoring_case() {
    assert_eq!(ids("/next?project=o/a&area=Kites").await, ["T1"]);
    let (status, body) = get("/audit?project=o/a&area=kites").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["area"]["name"], "kites");
    assert_eq!(body["area"]["description"], "Things that fly");
    assert_eq!(body["area"]["priority"], "high");
    let rows: Vec<&str> = body["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap())
        .collect();
    assert_eq!(rows, ["T2", "T1"]);
    let (_, item) = get("/audit?project=o/a&id=T3").await;
    assert_eq!(item["area"]["name"], "lanterns");
    assert_eq!(item["area"]["description"], "Paper lights");
    let (status, _) = get("/audit?project=o/a&area=boats").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_second_wide_read_waits_for_the_permit() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    use tokio::sync::{Notify, Semaphore};

    let started = Arc::new(AtomicUsize::new(0));
    let release = Arc::new(Notify::new());
    let handler = {
        let (started, release) = (started.clone(), release.clone());
        move || {
            let (started, release) = (started.clone(), release.clone());
            async move {
                started.fetch_add(1, Ordering::SeqCst);
                release.notified().await;
                "done"
            }
        }
    };
    let gate = Arc::new(Semaphore::new(1));
    let router = Router::new()
        .route("/wide", axum::routing::get(handler))
        .layer(axum::middleware::from_fn_with_state(gate, super::hold));
    let request = || Request::builder().uri("/wide").body(Body::empty()).unwrap();

    let first = tokio::spawn(router.clone().oneshot(request()));
    let second = tokio::spawn(router.clone().oneshot(request()));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        started.load(Ordering::SeqCst),
        1,
        "one read holds the permit"
    );

    release.notify_one();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(started.load(Ordering::SeqCst), 2, "the permit passed on");
    release.notify_one();
    first.await.unwrap().unwrap();
    second.await.unwrap().unwrap();
}

#[tokio::test]
async fn test_first_claims_hold_each_items_earliest_claim_and_no_ask() {
    let s = Scratch::new(2).await;
    s.seed(
        r"
INSERT INTO projects (slug, skills, created_at, updated_at) VALUES ('o/f', '{}', 'c', 'u'),
  ('o/g', '{}', 'c', 'u');
INSERT INTO items (rid, project, key, num, title, state, body, opened_at, updated_at) VALUES
  (601, 'o/f', 'T', 1, 'Claimed twice', 'open', '', 'o1', 'u1'),
  (602, 'o/f', 'T', 2, 'Only asked', 'open', '', 'o2', 'u2'),
  (603, 'o/g', 'T', 1, 'Other project', 'open', '', 'o3', 'u3');
INSERT INTO assignments (rid, assignee, kind, started_at, ended_at, outcome, host) VALUES
  (601, 'agent', 'claim', '2020-01-03T00:00:00Z', '2020-01-04T00:00:00Z', 'landed', 'h');
INSERT INTO assignments (rid, assignee, kind, started_at, host) VALUES
  (601, 'agent', 'claim', '2020-01-05T00:00:00Z', 'h'),
  (602, 'owner', 'ask', '2020-01-02T00:00:00Z', ''),
  (603, 'agent', 'claim', '2020-01-04T00:00:00Z', 'h');
",
    )
    .await;
    let firsts = crate::reads::metrics::first_claims(&s.db, "o/f")
        .await
        .unwrap();
    assert_eq!(firsts, vec![(601, 1_578_009_600)]);
}

#[tokio::test]
async fn test_changelog_reads_one_releases_rows_without_bodies() {
    use std::sync::{Arc, Mutex};
    let mut s = Scratch::new(2).await;
    s.seed(
        "INSERT INTO projects (slug, skills, created_at, updated_at) VALUES ('o/c', '{}', 'c', 'u'); \
         INSERT INTO areas (id, project, name, description, position, priority) VALUES \
           (90, 'o/c', 'core', '', 0, 'normal'); \
         INSERT INTO releases (id, project, name, position) VALUES \
           (91, 'o/c', '2.0', 0), (92, 'o/c', '2.1', 1); \
         INSERT INTO items (rid, project, key, num, title, state, resolution, body, opened_at, updated_at, area_id, release_id) \
           SELECT 9000 + n, 'o/c', 'T', n, 'Closed item ' || n, 'done', 'ok', 'body', 'o', 'u' || n, 90, \
                  CASE WHEN n <= 3 THEN 91 ELSE 92 END \
           FROM generate_series(1, 43) AS n;",
    )
    .await;
    let statements = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = statements.clone();
    s.db.set_metric_callback(move |info| {
        seen.lock().unwrap().push(info.statement.sql.clone());
    });
    let app = app(&s.db, Keys::parse("devbox agent secret").unwrap());
    let req = Request::builder()
        .uri("/changelog?project=o/c&release=2.0")
        .header(AUTHORIZATION, "Bearer secret")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    let listed = body["sections"].to_string();
    assert_eq!(listed.matches("Closed item").count(), 3, "{listed}");
    let item_reads: Vec<String> = statements
        .lock()
        .unwrap()
        .iter()
        .filter(|q| q.contains("FROM items"))
        .cloned()
        .collect();
    assert_eq!(item_reads.len(), 1, "{item_reads:?}");
    assert!(!item_reads[0].contains("body"), "{}", item_reads[0]);
    assert!(item_reads[0].contains("release_id"), "{}", item_reads[0]);
}

/// Scenario: two projects where one slug is a prefix of the other.
/// Expected behaviour: a single-project filter on a resource route matches that project exactly.
#[tokio::test]
async fn test_resource_filters_match_a_project_exactly() {
    let s = Scratch::new(2).await;
    s.seed(
        r"
INSERT INTO projects (slug, skills, created_at, updated_at) VALUES ('acme/tool', '{}', 'c', 'u'),
  ('acme/tool-web', '{}', 'c', 'u');
INSERT INTO items (rid, project, key, num, title, state, body, opened_at, updated_at) VALUES
  (701, 'acme/tool', 'T', 1, 'In tool', 'open', '', 'o1', 'u1'),
  (702, 'acme/tool-web', 'T', 1, 'In web', 'open', '', 'o2', 'u2');
INSERT INTO events (uid, project, rid, at, host, kind) VALUES
  ('x1', 'acme/tool', 701, 'a', 'h', 'opened'),
  ('x2', 'acme/tool-web', 702, 'a', 'h', 'opened');
",
    )
    .await;
    let app = app(&s.db, Keys::parse("devbox agent secret").unwrap());
    let rows = |path: &'static str, filter: &'static str| {
        let app = app.clone();
        async move {
            let req = Request::builder()
                .uri(format!("{path}?filter={filter}"))
                .header(AUTHORIZATION, "Bearer secret")
                .body(Body::empty())
                .unwrap();
            let resp = app.oneshot(req).await.unwrap();
            let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            serde_json::from_slice::<Value>(&bytes).unwrap()
        }
    };
    let exact = "%7B%22project%22:%22acme/tool%22%7D";
    let items = rows("/items", exact).await;
    assert_eq!(items.as_array().unwrap().len(), 1, "{items}");
    assert_eq!(items[0]["rid"], 701);
    let events = rows("/events", exact).await;
    assert_eq!(events.as_array().unwrap().len(), 1, "{events}");
    assert_eq!(events[0]["uid"], "x1");
    let upper = "%7B%22project%22:%22ACME/TOOL%22%7D";
    assert_eq!(rows("/items", upper).await, json!([]));
    assert_eq!(rows("/events", upper).await, json!([]));
}

fn ago(minutes: i64) -> String {
    format!(
        "to_char((now() at time zone 'utc') - interval '{minutes} minutes', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')"
    )
}

#[tokio::test]
async fn test_metrics_cadence_by_hour_reads_events_claims_and_gate_runs_of_the_window() {
    let s = Scratch::new(2).await;
    s.seed(&format!(
        r#"
INSERT INTO projects (slug, skills, created_at, updated_at) VALUES ('o/m', '{{}}', 'c', 'u');
INSERT INTO items (rid, project, key, num, title, state, resolution, body, opened_at, updated_at) VALUES
  (500, 'o/m', 'T', 1, 'Opened before any event', 'open', NULL, '', '2020-01-01T00:00:00Z', '2020-01-01T00:00:00Z'),
  (501, 'o/m', 'T', 2, 'Shipped in the window', 'done', 'ok', '', {opened}, {closed}),
  (502, 'o/m', 'T', 3, 'Dropped in the window', 'done', 'dropped', '', {opened}, {dropped});
INSERT INTO events (uid, project, rid, at, host, kind, data) VALUES
  ('c1', 'o/m', 501, {first_gate}, 'devbox', 'land_gating', '{{"batch":"b1"}}'),
  ('c2', 'o/m', 501, {second_gate}, 'devbox', 'land_gating', '{{"batch":"b2"}}'),
  ('c3', 'o/m', 501, {closed}, 'devbox', 'closed', NULL),
  ('c4', 'o/m', 502, {dropped}, 'devbox', 'dropped', NULL);
INSERT INTO assignments (rid, assignee, kind, started_at, ended_at, outcome, host, runner, machine, job_started_at, job_ended_at) VALUES
  (501, 'agent', 'claim', {claim_start}, {closed}, 'landed', 'devbox', 'claude', 'alpha', {claim_start}, {closed});
"#,
        opened = ago(300),
        closed = ago(120),
        dropped = ago(60),
        first_gate = ago(240),
        second_gate = ago(180),
        claim_start = ago(200),
    ))
    .await;
    s.seed(crate::tests::TYPES_BY_KEY).await;
    let app = app(&s.db, Keys::parse("devbox agent secret").unwrap());
    let req = Request::builder()
        .uri("/metrics?project=o/m&scope=cadence&step=hour&days=2")
        .header(AUTHORIZATION, "Bearer secret")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    let sum = |name: &str| {
        body[name]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_i64)
            .sum::<i64>()
    };
    assert_eq!(body["step"], "hour");
    assert_eq!(body["closed"].as_array().unwrap().len(), 48);
    assert_eq!(sum("closed"), 1);
    assert_eq!(sum("dropped"), 1);
    assert_eq!(sum("opened"), 2);
    assert_eq!(sum("landed"), 1);
    assert_eq!(
        body["open"][47], 1,
        "the item opened before any event counts"
    );
    assert_eq!(sum("claim_close_p50"), 80 * 60);
    let gates: Vec<i64> = body["gate_p50"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_i64)
        .filter(|g| *g > 0)
        .collect();
    assert_eq!(
        gates,
        vec![3600, 3600],
        "a batch gated twice gives two runs"
    );
    assert_eq!(
        body["running_by_machine"]["alpha"]
            .as_array()
            .unwrap()
            .len(),
        48
    );
    let refused = |q: &'static str| async move { metrics_of(q).await.0 };
    assert_eq!(
        refused("scope=cadence&step=week").await,
        StatusCode::BAD_REQUEST
    );
}

/// Scenario: two releases and two areas, one item closed in each pairing.
/// Expected behaviour: the cadence series counts the closes of the named release or area only; an
/// unknown or doubled filter is refused.
#[tokio::test]
async fn test_metrics_cadence_reads_one_release_or_one_area() {
    let s = Scratch::new(2).await;
    s.seed(&format!(
        r"
INSERT INTO projects (slug, skills, created_at, updated_at) VALUES ('o/m', '{{}}', 'c', 'u');
INSERT INTO releases (id, project, name, position) VALUES (71, 'o/m', 'r1', 0), (72, 'o/m', 'r2', 1);
INSERT INTO areas (id, project, name, description, position, priority) VALUES
  (81, 'o/m', 'a1', '', 0, 'normal'), (82, 'o/m', 'a2', '', 1, 'normal');
INSERT INTO items (rid, project, key, num, title, state, resolution, body, opened_at, updated_at, release_id, area_id) VALUES
  (700, 'o/m', 'T', 1, 'First', 'done', 'ok', '', {t}, {t}, 71, 81),
  (701, 'o/m', 'T', 2, 'Second', 'done', 'ok', '', {t}, {t}, 72, 82);
INSERT INTO events (uid, project, rid, at, host, kind, data) VALUES
  ('f1', 'o/m', 700, {t}, 'devbox', 'closed', NULL),
  ('f2', 'o/m', 701, {t}, 'devbox', 'closed', NULL);
",
        t = ago(30),
    ))
    .await;
    s.seed(crate::tests::TYPES_BY_KEY).await;
    let app = app(&s.db, Keys::parse("devbox agent secret").unwrap());
    let read = |query: &'static str| {
        let app = app.clone();
        async move {
            let req = Request::builder()
                .uri(format!(
                    "/metrics?project=o/m&scope=cadence&step=day&days=2{query}"
                ))
                .header(AUTHORIZATION, "Bearer secret")
                .body(Body::empty())
                .unwrap();
            let resp = app.oneshot(req).await.unwrap();
            let status = resp.status();
            let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            (
                status,
                serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null),
            )
        }
    };
    let closed = |b: &Value| {
        b["closed"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_i64)
            .sum::<i64>()
    };
    assert_eq!(closed(&read("").await.1), 2);
    assert_eq!(closed(&read("&release=r1").await.1), 1);
    assert_eq!(closed(&read("&release=current").await.1), 1);
    assert_eq!(closed(&read("&area=a2").await.1), 1);
    assert_eq!(closed(&read("&release=r2&area=a2").await.1), 1);
    assert_eq!(closed(&read("&release=r1&area=a2").await.1), 0);
    assert_eq!(read("&release=nope").await.0, StatusCode::BAD_REQUEST);
    assert_eq!(read("&area=nope").await.0, StatusCode::BAD_REQUEST);
}

/// Scenario: one item waits on another from day 1 until that one closes on day 2; a third is claimed
/// on day 2.
/// Expected behaviour: `waiting` reads 1, 0, 0 and `ready` the open count less claimed and waiting.
#[tokio::test]
async fn test_metrics_cadence_gives_waiting_and_ready_depth_from_dependencies() {
    let s = Scratch::new(2).await;
    let day = |n: i64| {
        format!(
            "to_char(date_trunc('day', now() at time zone 'utc') - interval '{} days' + interval '1 hour', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')",
            2 - n
        )
    };
    s.seed(&format!(
        r"
INSERT INTO projects (slug, skills, created_at, updated_at) VALUES ('o/m', '{{}}', 'c', 'u');
INSERT INTO items (rid, project, key, num, title, state, resolution, body, opened_at, updated_at) VALUES
  (600, 'o/m', 'T', 1, 'Waits', 'open', NULL, '', {d0}, {d0}),
  (601, 'o/m', 'T', 2, 'Awaited', 'done', 'ok', '', {d0}, {d1}),
  (602, 'o/m', 'T', 3, 'Claimed', 'open', NULL, '', {d0}, {d0});
INSERT INTO dependencies (rid, on_rid, created_at) VALUES (600, 601, {d0});
INSERT INTO events (uid, project, rid, at, host, kind, data) VALUES
  ('w1', 'o/m', 601, {d1}, 'devbox', 'closed', NULL);
INSERT INTO assignments (rid, assignee, kind, started_at, host, runner) VALUES
  (602, 'agent', 'claim', {d1}, 'devbox', 'claude');
",
        d0 = day(0),
        d1 = day(1),
    ))
    .await;
    s.seed(crate::tests::TYPES_BY_KEY).await;
    let app = app(&s.db, Keys::parse("devbox agent secret").unwrap());
    let req = Request::builder()
        .uri("/metrics?project=o/m&scope=cadence&step=day&days=3")
        .header(AUTHORIZATION, "Bearer secret")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["waiting"], json!([1, 0, 0]), "{body}");
    assert_eq!(body["open"], json!([3, 2, 2]), "{body}");
    assert_eq!(body["ready"], json!([2, 1, 1]), "{body}");
}

/// Scenario: `/files` and `/search` over few and over many matching items.
/// Expected behaviour: the statements a request issues do not grow with the rows it returns.
#[tokio::test]
async fn test_files_and_search_statements_do_not_grow_with_rows() {
    use std::sync::{Arc, Mutex};
    let mut s = Scratch::new(2).await;
    s.seed(
        "INSERT INTO projects (slug, skills, created_at, updated_at) VALUES ('o/f', '{}', 'c', 'u'); \
         INSERT INTO areas (id, project, name, description, position, priority) VALUES \
           (95, 'o/f', 'core', '', 0, 'normal'); \
         INSERT INTO items (rid, project, key, num, title, state, body, opened_at, updated_at, area_id) \
           SELECT 9500 + n, 'o/f', 'T', n, 'Kiln glaze ' || n, 'open', '', 'o', 'u', 95 \
           FROM generate_series(1, 33) AS n; \
         INSERT INTO links (rid, kind, to_path) \
           SELECT 9500 + n, 'cites_file', 'src/a.rs' FROM generate_series(1, 33) AS n; \
         INSERT INTO search_text (rid, id, title, body, files) \
           SELECT 9500 + n, 'T' || n, 'Kiln glaze ' || n, '', 'src/a.rs' FROM generate_series(1, 33) AS n;",
    )
    .await;
    let statements = Arc::new(Mutex::new(0usize));
    let seen = statements.clone();
    s.db.set_metric_callback(move |_| *seen.lock().unwrap() += 1);
    let app = app(&s.db, Keys::parse("devbox agent secret").unwrap());
    let count = |path: String| {
        let app = app.clone();
        let statements = statements.clone();
        async move {
            *statements.lock().unwrap() = 0;
            let req = Request::builder()
                .uri(path)
                .header(AUTHORIZATION, "Bearer secret")
                .body(Body::empty())
                .unwrap();
            let resp = app.oneshot(req).await.unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            let rows = serde_json::from_slice::<Value>(&bytes).unwrap();
            let n = *statements.lock().unwrap();
            (n, rows.as_array().unwrap().len())
        }
    };
    let (few, few_rows) = count("/files?project=o/f&prefix=src/&state=open".into()).await;
    assert_eq!(few_rows, 33);
    let (small, small_rows) = count("/search?project=o/f&q=kiln&n=3".into()).await;
    let (large, large_rows) = count("/search?project=o/f&q=kiln&n=33".into()).await;
    assert_eq!((small_rows, large_rows), (3, 33));
    assert_eq!(small, large);
    let (again, _) = count("/files?project=o/f&prefix=src/a&state=open".into()).await;
    assert_eq!(few, again);
    assert!(few < 40, "{few}");
}

#[tokio::test]
async fn test_board_items_read_releases_and_areas_without_subplans() {
    use sea_orm::ConnectionTrait;
    let (_app, s) = seeded().await;
    let text = format!("EXPLAIN (FORMAT JSON) {}", crate::reads::queue::BOARD_ITEMS);
    let stmt = crate::store::sql(&text, vec!["o/r".into()]);
    let row = s.db.query_one_raw(stmt).await.unwrap().unwrap();
    let plan = row.try_get_by_index::<Value>(0).unwrap().to_string();
    assert!(!plan.contains("SubPlan"), "{plan}");
}

#[tokio::test]
async fn test_cadence_answer_is_kept_until_the_projects_newest_event_moves() {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    let mut s = Scratch::new(2).await;
    s.seed(&format!(
        r"
INSERT INTO projects (slug, skills, created_at, updated_at) VALUES
  ('kiln/a', '{{}}', 'c', 'u'), ('kiln/b', '{{}}', 'c', 'u');
INSERT INTO items (rid, project, key, num, title, state, resolution, body, opened_at, updated_at) VALUES
  (800, 'kiln/a', 'T', 1, 'Glaze a pot', 'open', NULL, '', {t}, {t}),
  (801, 'kiln/a', 'T', 2, 'Fire the oven', 'open', NULL, '', {t}, {t}),
  (802, 'kiln/b', 'T', 1, 'Sweep the shed', 'open', NULL, '', {t}, {t});
INSERT INTO events (uid, project, rid, at, host, kind, data) VALUES
  ('k1', 'kiln/a', 800, {t}, 'devbox', 'opened', NULL),
  ('k2', 'kiln/b', 802, {t}, 'devbox', 'opened', NULL);
",
        t = ago(30),
    ))
    .await;
    s.seed(crate::tests::TYPES_BY_KEY).await;
    let on_cadence = Arc::new(AtomicUsize::new(0));
    let total = Arc::new(AtomicUsize::new(0));
    let (seen_cadence, seen_total) = (on_cadence.clone(), total.clone());
    s.db.set_metric_callback(move |info| {
        seen_total.fetch_add(1, SeqCst);
        if info.statement.sql.contains("assignments") {
            seen_cadence.fetch_add(1, SeqCst);
        }
    });
    let app = app(&s.db, Keys::parse("devbox agent secret").unwrap());
    let read = |project: &'static str| {
        let app = app.clone();
        async move {
            let req = Request::builder()
                .uri(format!(
                    "/metrics?project={project}&scope=cadence&step=day&days=7"
                ))
                .header(AUTHORIZATION, "Bearer secret")
                .body(Body::empty())
                .unwrap();
            let resp = app.oneshot(req).await.unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            serde_json::from_slice::<Value>(&bytes).unwrap()
        }
    };
    let opened = |body: &Value| {
        body["opened"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_i64)
            .sum::<i64>()
    };

    let first = read("kiln/a").await;
    assert_eq!(opened(&first), 2);
    assert!(
        on_cadence.load(SeqCst) > 0,
        "the first read runs the series"
    );
    on_cadence.store(0, SeqCst);
    total.store(0, SeqCst);

    let second = read("kiln/a").await;
    assert_eq!(second, first);
    assert_eq!(
        on_cadence.load(SeqCst),
        0,
        "the second read runs no series SQL"
    );
    assert!(
        total.load(SeqCst) <= 2,
        "the second read runs the project and the seq lookups only"
    );

    on_cadence.store(0, SeqCst);
    let other = read("kiln/b").await;
    assert_eq!(
        opened(&other),
        1,
        "another project is not served the first's answer"
    );
    assert!(on_cadence.load(SeqCst) > 0);

    s.seed(&format!(
        "INSERT INTO events (uid, project, rid, at, host, kind, data) VALUES \
         ('k3', 'kiln/a', 801, {}, 'devbox', 'closed', NULL);",
        ago(1)
    ))
    .await;
    on_cadence.store(0, SeqCst);
    let third = read("kiln/a").await;
    assert!(
        on_cadence.load(SeqCst) > 0,
        "a new event brings the series back"
    );
    assert_ne!(third, second);
}

#[tokio::test]
async fn test_show_finds_an_item_by_key_and_number_not_by_generated_id() {
    let (_, mut scratch) = seeded().await;
    let statements = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let seen = statements.clone();
    scratch.db.set_metric_callback(move |info| {
        seen.lock().unwrap().push(info.statement.sql.clone());
    });
    let app = app(&scratch.db, Keys::parse("devbox agent secret").unwrap());
    let req = Request::builder()
        .uri("/show/T2?project=o/p")
        .header(AUTHORIZATION, "Bearer secret")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let sql = statements.lock().unwrap().clone();
    let fetches: Vec<_> = sql
        .iter()
        .filter(|s| s.contains("items") && s.contains("key=$") && s.contains("num=$"))
        .collect();
    assert!(!fetches.is_empty(), "no fetch by key and number in {sql:?}");
    assert!(
        sql.iter()
            .all(|s| !s.contains("\"items\".\"id\" =") && !s.contains(" id=$")),
        "{sql:?}"
    );
}

#[tokio::test]
async fn moves_group_the_newest_minutes_with_item_ids() {
    let (status, body) = get("/moves?groups=6&kinds=opened,closed,claimed").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!([
            { "at": "2026-10-02T09:00:40Z", "verbs": [["closed", ["T11", "T4"]], ["claimed", ["T7"]]] },
            { "at": "2026-10-02T08:59:50Z", "verbs": [["opened", ["T1"]]] },
        ])
    );
    let (_, one) = get("/moves?groups=1&kinds=opened,closed,claimed").await;
    assert_eq!(one.as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn moves_without_groups_page_events_newest_first_with_title_and_word() {
    let (status, body) = get("/moves?kinds=closed,claimed&n=2").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let rows = body.as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["id"], "T11");
    assert_eq!(rows[0]["title"], "Synced thing");
    assert_eq!(rows[0]["word"], "done");
    assert_eq!(rows[0]["kind"], "closed");
    assert_eq!(rows[1]["id"], "T7");
    assert_eq!(rows[1]["word"], "in progress");
    assert_eq!(rows[1]["host"], "devbox");
    let (_, older) = get("/moves?kinds=closed,claimed&n=2&offset=2").await;
    assert_eq!(older[0]["id"], "T4");
    assert_eq!(older[0]["note"], "done at abc");
}

#[tokio::test]
async fn test_status_reads_the_queue_rows_once_with_joins() {
    let mut scratch = Scratch::new(2).await;
    scratch.seed(SEED).await;
    let rows = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = rows.clone();
    scratch.db.set_metric_callback(move |info| {
        if info.statement.sql.contains("FROM items LEFT JOIN releases") {
            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    });
    let app = app(&scratch.db, Keys::parse("devbox agent secret").unwrap());
    let req = Request::builder()
        .uri("/status?project=o/p")
        .header(AUTHORIZATION, "Bearer secret")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(rows.load(std::sync::atomic::Ordering::SeqCst), 1);
}

const AUDIT_PLAN_SEED: &str = r"
INSERT INTO projects (slug, skills, created_at, updated_at) VALUES ('o/u', '{}', 'c', 'u');
INSERT INTO items (rid, project, key, num, title, state, body, opened_at, updated_at) VALUES
  (900, 'o/u', 'A', 1, 'Plan', 'open', E'- **Principles.**\n  1. First rule\n  2. Second rule\n', 'o', 'u'),
  (901, 'o/u', 'T', 1, 'Cites the second', 'open', 'Serves A1#2.', 'o', 'u'),
  (902, 'o/u', 'T', 2, 'Cites nothing', 'open', '', 'o', 'u'),
  (903, 'o/u', 'T', 3, 'Also nothing', 'open', '', 'o', 'u');
INSERT INTO links (rid, kind, to_rid, to_line) VALUES (901, 'cites_principle', 900, 2);
UPDATE items SET parent_rid = 900 WHERE rid IN (901, 902, 903);
";

/// The statements a /audit read of the plan runs, and what it served.
async fn audit_of_plan(extra: i64) -> (Vec<String>, Value) {
    let mut s = Scratch::new(2).await;
    s.seed(AUDIT_PLAN_SEED).await;
    s.seed(crate::tests::TYPES_BY_KEY).await;
    s.seed(&format!(
        "INSERT INTO items (rid, project, key, num, title, state, body, parent_rid, opened_at, updated_at) \
         SELECT 1000 + n, 'o/u', 'T', 10 + n, 'Member ' || n, 'open', '', 900, 'o', 'u' \
         FROM generate_series(1, {extra}) AS n"
    ))
    .await;
    let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = log.clone();
    s.db.set_metric_callback(move |info| sink.lock().unwrap().push(info.statement.sql.clone()));
    let app = app(&s.db, Keys::parse("devbox agent secret").unwrap());
    let req = Request::builder()
        .uri("/audit?project=o/u&id=A1")
        .header(AUTHORIZATION, "Bearer secret")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    let ran = log.lock().unwrap().clone();
    (ran, body)
}

#[tokio::test]
async fn test_audit_of_a_plan_finds_principle_citations_through_links_in_fixed_statements() {
    let (few, body) = audit_of_plan(2).await;
    assert_eq!(body["served"]["2"][0]["id"], "T1", "{body}");
    assert_eq!(body["served"].as_object().unwrap().len(), 1, "{body}");
    assert!(few.iter().all(|q| !q.contains("ILIKE")), "{few:?}");
    let (many, _) = audit_of_plan(20).await;
    assert_eq!(many.len(), few.len());
}

/// Scenario: `/files` with a prefix holding `_`, and with other letter case.
/// Expected behaviour: `_` and `%` match themselves, and case is ignored.
#[tokio::test]
async fn test_files_prefix_escapes_wildcards_and_ignores_case() {
    let s = Scratch::new(2).await;
    s.seed(
        "INSERT INTO projects (slug, skills, created_at, updated_at) VALUES ('o/w', '{}', 'c', 'u');
         INSERT INTO items (rid, project, key, num, title, state, body, opened_at, updated_at) VALUES
           (900, 'o/w', 'T', 1, 'First', 'open', '', 'o1', 'u1'),
           (901, 'o/w', 'T', 2, 'Second', 'open', '', 'o2', 'u2');
         INSERT INTO links (rid, kind, to_path, to_line) VALUES
           (900, 'cites_file', 'src/a_b.rs', 1), (901, 'cites_file', 'src/axb.rs', 1);",
    )
    .await;
    let app = app(&s.db, Keys::parse("devbox agent secret").unwrap());
    for (prefix, want) in [
        ("src/a_b", vec!["T1"]),
        ("SRC/A_B", vec!["T1"]),
        ("src/a", vec!["T1", "T2"]),
        ("src/a%25", vec![]),
    ] {
        let req = Request::builder()
            .uri(format!("/files?project=o/w&prefix={prefix}"))
            .header(AUTHORIZATION, "Bearer secret")
            .body(Body::empty())
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        let body: Value =
            serde_json::from_slice(&to_bytes(resp.into_body(), usize::MAX).await.unwrap()).unwrap();
        let got: Vec<&str> = body
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["id"].as_str().unwrap())
            .collect();
        assert_eq!(got, want, "prefix {prefix}");
    }
}

const HELD: &str = r#"
INSERT INTO projects (slug, skills, created_at, updated_at) VALUES ('o/h', '{}', 'c', 'u');
INSERT INTO releases (id, project, name, position) VALUES (90, 'o/h', '1.0', 0);
INSERT INTO items (rid, project, key, num, title, state, body, opened_at, updated_at) VALUES
  (910, 'o/h', 'A', 1, 'Glaze the kiln shelves', 'open', '', 'o10', 'u10'),
  (911, 'o/h', 'T', 1, 'Mix the glaze', 'open', '', 'o11', 'u11'),
  (912, 'o/h', 'I', 1, 'Which clay body', 'open', '', 'o12', 'u12'),
  (913, 'o/h', 'Q', 1, 'Matte or gloss', 'open', '', 'o13', 'u13'),
  (915, 'o/h', 'T', 2, 'Sweep the studio', 'open', '', 'o15', 'u15'),
  (916, 'o/h', 'A', 2, 'Build a second wheel', 'open', '', 'o16', 'u16'),
  (917, 'o/h', 'I', 2, 'How hot the kiln runs', 'open', '', 'o17', 'u17');
INSERT INTO items (rid, project, key, num, title, state, decision, decided_at, body, opened_at, updated_at) VALUES
  (914, 'o/h', 'Q', 2, 'Cone six or ten', 'open', 'Derived from the clay: cone six', 'd14', '', 'o14', 'u14');
UPDATE items SET parent_rid=910 WHERE rid IN (911, 912, 913, 914, 917);
UPDATE items SET release_id=90 WHERE project='o/h';
INSERT INTO dependencies (rid, on_rid, created_at) VALUES (911, 915, 'w11');
INSERT INTO assignments (rid, assignee, kind, started_at, branch, host) VALUES
  (913, 'owner', 'ask', 'o13', NULL, '');
INSERT INTO events (uid, project, rid, at, host, kind, note, data) VALUES
  ('h1', 'o/h', 911, 'e11', 'devbox', 'decided', 'chose ash', '{"derived": "the clay"}');
INSERT INTO proposals (rid, proposed_at, shelved_until, lodged_at) VALUES
  (910, 'p10', NULL, NULL), (916, 'p16', 'spring', NULL);
INSERT INTO explorations (rid, at, host) VALUES (917, 'x17', 'devbox');
INSERT INTO anchors (rid, repo, sha, at, drift) VALUES
  (911, '.', '0123456789abcdef0123456789abcdef01234567', 'a11', '[{"cite": "src/kiln.rs:3", "drift": "changed"}]');
"#;

/// A router over the held project, with the proposal lodged when `lodged`.
async fn held_app(lodged: bool) -> (Router, Scratch) {
    let s = Scratch::new(2).await;
    s.seed(HELD).await;
    s.seed(crate::tests::TYPES_BY_KEY).await;
    if lodged {
        s.seed("UPDATE proposals SET lodged_at='l10' WHERE rid=910;")
            .await;
    }
    (app(&s.db, Keys::parse("devbox agent secret").unwrap()), s)
}

async fn held_read(app: &Router, path: &str) -> Value {
    let sep = if path.contains('?') { '&' } else { '?' };
    let req = Request::builder()
        .uri(format!("{path}{sep}project=o/h"))
        .header(AUTHORIZATION, "Bearer secret")
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let body: Value =
        serde_json::from_slice(&to_bytes(resp.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(status, StatusCode::OK, "{path}: {body}");
    body
}

async fn held_ids(app: &Router, path: &str) -> Vec<String> {
    let body = held_read(app, path).await;
    body.as_array()
        .unwrap_or_else(|| panic!("{path} gave {body}"))
        .iter()
        .map(|r| r["id"].as_str().unwrap().to_string())
        .collect()
}

/// Scenario: a proposal the owner has not lodged holds a ticket waiting on an ordinary one, an
/// investigation, an asked question and a derived one; a second proposal is shelved, and one
/// investigation under the first was explored.
/// Expected behaviour: no queue, owner list or count reaches a held item, the summary counts the
/// proposals, and lodging the first brings each held item back.
#[tokio::test]
async fn test_held_items_stay_out_of_every_list_and_count_until_lodged() {
    let (app, _s) = held_app(false).await;
    let mut next = held_ids(&app, "/next?any_release=true").await;
    next.sort();
    assert_eq!(next, ["I2", "T2"]);
    assert_eq!(held_ids(&app, "/next?id=T1").await, Vec::<String>::new());
    assert_eq!(held_ids(&app, "/todo").await, Vec::<String>::new());
    assert_eq!(held_ids(&app, "/questions").await, Vec::<String>::new());
    assert_eq!(held_ids(&app, "/questions?proposal=A1").await, ["Q1"]);
    assert_eq!(held_ids(&app, "/research").await, Vec::<String>::new());
    assert_eq!(held_ids(&app, "/waiting").await, Vec::<String>::new());
    assert_eq!(held_ids(&app, "/derived").await, Vec::<String>::new());
    let shown = held_read(&app, "/show/T1").await;
    assert_eq!(shown["word"], "proposed", "{shown}");
    let list = held_read(&app, "/open").await;
    let word = |id: &str| {
        list.as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == id)
            .map(|r| r["word"].clone())
    };
    assert_eq!(word("A1"), Some(json!("proposed")));
    assert_eq!(word("Q1"), Some(json!("proposed")));
    assert_eq!(word("A2"), Some(json!("shelved")));
    assert_eq!(word("I2"), Some(json!("ready")));
    let status = held_read(&app, "/status?full=true").await;
    assert_eq!(status["total"], 2, "{status}");
    assert_eq!(status["by_word"], json!({"ready": 2}));
    assert_eq!(
        status["summary"]["proposals"],
        json!({"held": 2, "shelved": 1, "drifted": 1, "items": 6})
    );
    assert_eq!(status["whole"]["progress"]["total"], 2);
    assert_eq!(status["metrics"]["forecast"]["open"], 2);
    let releases = held_read(&app, "/metrics?scope=releases").await;
    assert_eq!(releases["releases"][0]["open"], 2, "{releases}");

    let (app, _s) = held_app(true).await;
    let mut next = held_ids(&app, "/next?any_release=true").await;
    next.sort();
    assert_eq!(next, ["I1", "I2", "Q2", "T2"]);
    assert_eq!(held_ids(&app, "/todo").await, ["Q2", "Q1"]);
    assert_eq!(held_ids(&app, "/questions").await, ["Q1"]);
    assert_eq!(
        held_ids(&app, "/questions?proposal=A1").await,
        Vec::<String>::new()
    );
    assert_eq!(held_ids(&app, "/research").await, ["Q2"]);
    assert_eq!(held_ids(&app, "/waiting").await, ["T1"]);
    assert_eq!(held_ids(&app, "/derived").await, ["T1", "Q2"]);
    let status = held_read(&app, "/status?full=true").await;
    assert_eq!(
        status["summary"]["proposals"],
        json!({"held": 1, "shelved": 1, "drifted": 0, "items": 1})
    );
}

/// Scenario: one proposal holds a ticket, two investigations (one explored and open) and two
/// questions; a second is shelved; a third was dropped with a reason and a fourth was lodged.
/// Expected behaviour: `/proposals` lists the two live ones with their stage and counts, the
/// filters narrow them, `declined` returns the dropped one with its reason and no live one, and
/// `lodged` the lodged one with its release.
#[tokio::test]
async fn test_proposals_digest_reads_stage_counts_declined_and_lodged() {
    let s = Scratch::new(2).await;
    s.seed(HELD).await;
    s.seed(crate::tests::TYPES_BY_KEY).await;
    s.seed(
        "INSERT INTO items (rid, project, key, num, title, state, resolution, body, opened_at, updated_at) VALUES
           (920, 'o/h', 'A', 3, 'Retire the old kiln', 'dropped', 'the owner declined it', '', 'o20', 'u20'),
           (921, 'o/h', 'A', 4, 'Stock the glaze shelf', 'open', NULL, '**Value.** Glazes stay findable. Second line.', 'o21', 'u21');
         UPDATE items SET release_id=90 WHERE rid=921;
         INSERT INTO proposals (rid, proposed_at, shelved_until, lodged_at) VALUES
           (920, 'p20', NULL, NULL), (921, 'p21', NULL, 'l21');",
    )
    .await;
    let app = app(&s.db, Keys::parse("devbox agent secret").unwrap());
    let rows = held_read(&app, "/proposals").await;
    let rows = rows.as_array().unwrap();
    let ids: Vec<&str> = rows.iter().map(|r| r["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["A1", "A2"]);
    assert_eq!(rows[0]["stage"], "exploring", "{rows:?}");
    assert_eq!(rows[1]["stage"], "shelved");
    assert_eq!(
        rows[0]["counts"],
        json!([{"key": "T", "n": 1}, {"key": "I", "n": 2}, {"key": "Q", "n": 2}])
    );
    assert_eq!(rows[0]["explored"], json!({"open": 1, "closed": 0}));
    assert_eq!(held_ids(&app, "/proposals?stage=shelved").await, ["A2"]);
    assert_eq!(
        held_ids(&app, "/proposals?drifted=true").await,
        Vec::<String>::new()
    );
    let declined = held_read(&app, "/proposals?declined=true").await;
    assert_eq!(declined.as_array().unwrap().len(), 1, "{declined}");
    assert_eq!(declined[0]["id"], "A3");
    assert_eq!(declined[0]["reason"], "the owner declined it");
    let lodged = held_read(&app, "/proposals?lodged=true").await;
    assert_eq!(lodged[0]["id"], "A4");
    assert_eq!(lodged[0]["release"], "1.0");
    assert_eq!(lodged[0]["value"], "Glazes stay findable.");
    let ctx = held_read(&app, "/context/A1").await;
    assert_eq!(ctx["proposal"]["stage"], "exploring");
    assert_eq!(ctx["proposal"]["tree"].as_array().unwrap().len(), 5);
    let first = &ctx["proposal"]["tree"][0];
    assert_eq!(
        (
            first["id"].as_str(),
            first["depth"].as_u64(),
            first["word"].as_str()
        ),
        (Some("T1"), Some(0), Some("waiting"))
    );
    assert_eq!(first["waits_on"], json!(["T2"]));
    assert!(held_read(&app, "/context/T2").await["proposal"].is_null());
}
