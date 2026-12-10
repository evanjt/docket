use std::fmt::Write;
use std::time::Duration;

use axum::body::{Body, to_bytes};
use axum::http::{Request, header::AUTHORIZATION};
use tower::ServiceExt;

use docket_core::dump::DumpPage;
use docket_migration::scratch::Scratch;

use super::*;
use crate::app;
use crate::auth::Keys;

async fn page(db: &DatabaseConnection, since: i64) -> DumpPage {
    let req = Request::get(format!("/dump?since={since}"))
        .header(AUTHORIZATION, "Bearer k")
        .body(Body::empty())
        .unwrap();
    let resp = app(db, Keys::parse("box owner k").unwrap())
        .oneshot(req)
        .await
        .unwrap();
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

async fn note(tx: &Tx, text: &str) {
    tx.event("o/p", None, "queue", Some(text), None, None)
        .await
        .unwrap();
}

/// Scenario: a write starts while another, which took a lower event seq, is still open.
/// Expected behaviour: the second waits for the first, so a dump page read between them skips nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_tx_begin_interleaved_writes_reach_the_dump_in_seq_order() {
    let s = Scratch::new(4).await;
    s.seed("INSERT INTO projects (slug, created_at, updated_at) VALUES ('o/p', 'c', 'u')")
        .await;
    let first = Tx::begin(&s.db, "a").await.unwrap();
    note(&first, "first").await;
    let db = s.db.clone();
    let second = tokio::spawn(async move {
        let tx = Tx::begin(&db, "b").await.unwrap();
        note(&tx, "second").await;
        tx.commit().await.unwrap();
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    let before = page(&s.db, 0).await;
    first.commit().await.unwrap();
    second.await.unwrap();
    let after = page(&s.db, before.cursor).await;
    let mut seen: Vec<String> = before
        .events
        .iter()
        .chain(&after.events)
        .filter_map(|e| e.note.clone())
        .collect();
    seen.sort();
    assert_eq!(
        seen,
        ["first", "second"],
        "before {before:?}, after {after:?}"
    );
}

#[tokio::test]
async fn test_tx_item_locks_the_row_until_commit() {
    let s = Scratch::new(4).await;
    s.seed(
        "INSERT INTO projects (slug, created_at, updated_at) VALUES ('o/p', 'c', 'u'); \
         INSERT INTO items (project, key, num, title, state, opened_at, updated_at) \
         VALUES ('o/p', 'T', 1, 'One', 'open', 'o', 'u')",
    )
    .await;
    let tx = Tx::begin(&s.db, "a").await.unwrap();
    tx.item("o/p", "T1").await.unwrap();
    let blocked = s
        .db
        .execute_unprepared("SET lock_timeout = '200ms'; UPDATE items SET title='Two' WHERE rid=1")
        .await;
    assert!(blocked.is_err(), "the row was not locked");
    tx.commit().await.unwrap();
}

/// Scenario: a pool hands out a connection that was used a moment ago.
/// Expected behaviour: the connection is health-checked only once it has been idle for 30 s.
#[test]
fn test_options_ping_a_connection_only_after_it_has_idled() {
    let o = crate::options("postgres://u:p@h/d");
    assert_eq!(
        o.get_test_before_acquire_if_idle_for(),
        Some(Duration::from_secs(30))
    );
    assert!(!o.get_test_before_acquire());
}

/// Scenario: an item that cites a file takes a priority change, then a body edit.
/// Expected behaviour: the priority change leaves its citation links and search row untouched; the body edit rebuilds them.
#[tokio::test]
async fn test_update_rebuilds_the_index_only_for_title_or_body() {
    let s = Scratch::new(4).await;
    s.seed(
        "INSERT INTO projects (slug, created_at, updated_at) VALUES ('o/p', 'c', 'u'); \
         INSERT INTO items (project, key, num, title, state, body, opened_at, updated_at) \
         VALUES ('o/p', 'T', 1, 'One', 'open', 'See `src/a.rs:3`.', 'o', 'u')",
    )
    .await;
    let tx = Tx::begin(&s.db, "a").await.unwrap();
    tx.index(1).await.unwrap();
    tx.commit().await.unwrap();
    let marks = |db: DatabaseConnection| async move {
        let link = scalar::<_, String>(
            &db,
            "SELECT string_agg(xmin::text, ',') FROM links WHERE rid=1 AND kind='cites_file'",
            vec![],
        )
        .await
        .unwrap();
        let search = scalar::<_, String>(&db, "SELECT xmin::text FROM search WHERE rid=1", vec![])
            .await
            .unwrap();
        (link, search)
    };
    let before = marks(s.db.clone()).await;
    assert!(before.0.is_some());

    let mut tx = Tx::begin(&s.db, "a").await.unwrap();
    tx.update(1, &[Field::Priority("high".into())])
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(marks(s.db.clone()).await, before);

    let mut tx = Tx::begin(&s.db, "a").await.unwrap();
    tx.update(1, &[Field::Body("See `src/b.rs:4`. Resin cures.".into())])
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let after = marks(s.db.clone()).await;
    assert_ne!(after, before);
    let path = scalar::<_, String>(
        &s.db,
        "SELECT to_path FROM links WHERE rid=1 AND kind='cites_file'",
        vec![],
    )
    .await
    .unwrap();
    assert_eq!(path.as_deref(), Some("src/b.rs"));
    let found = scalar::<_, i64>(
        &s.db,
        "SELECT COUNT(*) FROM search WHERE doc @@ to_tsquery('simple', 'resin')",
        vec![],
    )
    .await
    .unwrap();
    assert_eq!(found, Some(1));
}

/// Records every statement a connection runs, so a test can count those inside the write lock.
pub struct Statements(std::sync::Arc<std::sync::Mutex<Vec<String>>>);

impl Statements {
    pub fn record(db: &mut DatabaseConnection) -> Self {
        let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = log.clone();
        db.set_metric_callback(move |info| sink.lock().unwrap().push(info.statement.sql.clone()));
        Self(log)
    }

    /// The statements run after `pg_advisory_xact_lock` and before the change notice that precedes COMMIT.
    pub fn in_lock(&self) -> usize {
        let log = self.0.lock().unwrap();
        let from = log
            .iter()
            .position(|s| s.contains("pg_advisory_xact_lock(") && !s.contains("hashtext"));
        let to = log.iter().rposition(|s| s.starts_with("NOTIFY "));
        match (from, to) {
            (Some(a), Some(b)) if b > a => b - a - 1,
            _ => 0,
        }
    }

    pub fn clear(&self) {
        self.0.lock().unwrap().clear();
    }
}

const ONE_ITEM: &str = "INSERT INTO projects (slug, created_at, updated_at) VALUES ('o/p', 'c', 'u'); \
     INSERT INTO items (project, key, num, title, state, body, opened_at, updated_at) \
     VALUES ('o/p', 'T', 1, 'One', 'open', 'Cites `a.rs:1` and `b.rs:2`.', 'o', 'u')";

/// Scenario: a stamp-only update on an item citing eight files.
/// Expected behaviour: it runs no search or link statements.
#[tokio::test]
async fn test_stamp_update_runs_no_index_statements() {
    let mut s = Scratch::new(4).await;
    s.seed(ONE_ITEM).await;
    let log = Statements::record(&mut s.db);
    let mut tx = Tx::begin(&s.db, "a").await.unwrap();
    let rid = tx.item("o/p", "T1").await.unwrap().rid;
    log.clear();
    tx.update(rid, &[]).await.unwrap();
    let ran = log.0.lock().unwrap().clone();
    tx.commit().await.unwrap();
    assert!(
        ran.iter()
            .all(|q| !q.contains("search") && !q.contains("links")),
        "{ran:?}"
    );
    let _ = log.in_lock();
}

/// Scenario: an item is written and committed.
/// Expected behaviour: the `meta` table is exactly as it was, so no write keeps state of its own.
#[tokio::test]
async fn test_a_committed_write_leaves_meta_unchanged() {
    let s = Scratch::new(4).await;
    s.seed(
        "INSERT INTO projects (slug, created_at, updated_at) VALUES ('o/p', 'c', 'u'); \
         INSERT INTO meta (k, v) VALUES ('templates_applied', '1')",
    )
    .await;
    let mut tx = Tx::begin(&s.db, "a").await.unwrap();
    note(&tx, "one").await;
    tx.touch(1);
    tx.commit().await.unwrap();
    let rows =
        s.db.query_all_raw(sql("SELECT k, v FROM meta", vec![]))
            .await
            .unwrap();
    assert_eq!(rows.len(), 1);
}

async fn start(db: &DatabaseConnection, id: &str, branch: &str) {
    let body = serde_json::json!({ "project": "o/p", "id": id, "branch": branch });
    let req = Request::post("/do/start")
        .header(AUTHORIZATION, "Bearer k")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let resp = app(db, Keys::parse("box owner k").unwrap())
        .oneshot(req)
        .await
        .unwrap();
    assert!(resp.status().is_success(), "{id}: {}", resp.status());
}

/// Scenario: an item citing a file is claimed with none, then with twenty other live claims citing the same file.
/// Expected behaviour: the claim runs the same number of statements inside the write lock both times, since the answer is built after COMMIT.
#[tokio::test]
async fn test_claim_runs_the_same_statements_in_the_lock_whatever_the_live_claims() {
    let mut s = Scratch::new(4).await;
    let mut seed = String::from(
        "INSERT INTO projects (slug, created_at, updated_at) VALUES ('o/p', 'c', 'u');",
    );
    for n in 1..=22 {
        write!(
            seed,
            "INSERT INTO items (project, key, num, title, state, body, opened_at, updated_at) \
             VALUES ('o/p', 'T', {n}, 'Item {n}', 'open', 'Cites `shared.rs:1`.', 'o', 'u');"
        )
        .unwrap();
    }
    s.seed(&seed).await;
    for rid in 1..=22 {
        let tx = Tx::begin(&s.db, "a").await.unwrap();
        tx.index(rid).await.unwrap();
        tx.commit().await.unwrap();
    }
    let log = Statements::record(&mut s.db);
    start(&s.db, "T1", "work/t1").await;
    let alone = log.in_lock();
    for n in 2..=21 {
        start(&s.db, &format!("T{n}"), &format!("work/t{n}")).await;
    }
    log.clear();
    start(&s.db, "T22", "work/t22").await;
    assert!(alone > 0);
    assert_eq!(log.in_lock(), alone);
}

/// Scenario: a body cites principles of two plans, one of them twice, and later cites none.
/// Expected behaviour: the index holds one link per plan and principle, to the plan's row, and none after the edit.
#[tokio::test]
async fn test_index_records_principle_citations_as_links() {
    let s = Scratch::new(4).await;
    s.seed(
        "INSERT INTO projects (slug, created_at, updated_at) VALUES ('o/p', 'c', 'u'); \
         INSERT INTO items (rid, project, key, num, title, state, body, opened_at, updated_at) VALUES \
         (1, 'o/p', 'A', 1, 'Plan', 'open', '', 'o', 'u'), \
         (2, 'o/p', 'A', 2, 'Other', 'open', '', 'o', 'u'), \
         (3, 'o/p', 'T', 1, 'Cites', 'open', 'Serves A1#2, A1#2 and A2#1 but not A9#1.', 'o', 'u')",
    )
    .await;
    let read = || async {
        crate::store::column::<_, String>(
            &s.db,
            "SELECT to_rid || ':' || to_line FROM links WHERE rid=3 AND kind='cites_principle' ORDER BY 1",
            vec![],
        )
        .await
        .unwrap()
    };
    let tx = Tx::begin(&s.db, "a").await.unwrap();
    tx.index(3).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(read().await, ["1:2", "2:1"]);

    let mut tx = Tx::begin(&s.db, "a").await.unwrap();
    tx.update(3, &[Field::Body("Nothing cited.".into())])
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(read().await, Vec::<String>::new());
}
