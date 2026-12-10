use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;

/// A build that counts itself and answers with its count.
fn counted(builds: &AtomicUsize) -> std::future::Ready<Result<usize, ()>> {
    std::future::ready(Ok(builds.fetch_add(1, Ordering::SeqCst) + 1))
}

#[tokio::test]
async fn test_a_board_is_built_once_per_version() {
    let shared = Shared::default();
    let builds = AtomicUsize::new(0);
    let first = shared.get("o/p", Some(4), || counted(&builds)).await;
    let again = shared.get("o/p", Some(4), || counted(&builds)).await;
    assert_eq!((*first.unwrap(), *again.unwrap()), (1, 1));
    let moved = shared.get("o/p", Some(9), || counted(&builds)).await;
    assert_eq!(*moved.unwrap(), 2);
}

#[tokio::test]
async fn test_projects_keep_boards_of_their_own() {
    let shared = Shared::default();
    let builds = AtomicUsize::new(0);
    shared
        .get("o/p", Some(4), || counted(&builds))
        .await
        .unwrap();
    let other = shared.get("o/q", Some(4), || counted(&builds)).await;
    assert_eq!(*other.unwrap(), 2);
}

#[tokio::test]
async fn test_an_older_version_never_replaces_a_newer_board() {
    let shared = Shared::default();
    let builds = AtomicUsize::new(0);
    shared
        .get("o/p", Some(9), || counted(&builds))
        .await
        .unwrap();
    let older = shared.get("o/p", Some(4), || counted(&builds)).await;
    assert_eq!(*older.unwrap(), 2);
    let newer = shared.get("o/p", Some(9), || counted(&builds)).await;
    assert_eq!(*newer.unwrap(), 1);
}

#[tokio::test]
async fn test_an_unknown_project_is_built_and_never_kept() {
    let shared = Shared::default();
    let builds = AtomicUsize::new(0);
    shared.get("o/p", None, || counted(&builds)).await.unwrap();
    let again = shared.get("o/p", None, || counted(&builds)).await;
    assert_eq!(*again.unwrap(), 2);
}

#[tokio::test]
async fn test_a_failed_build_keeps_nothing() {
    let shared: Shared<usize> = Shared::default();
    let failed = shared
        .get("o/p", Some(4), || async { Err::<usize, ()>(()) })
        .await;
    assert!(failed.is_err());
    let builds = AtomicUsize::new(0);
    let built = shared.get("o/p", Some(4), || counted(&builds)).await;
    assert_eq!(*built.unwrap(), 1);
}

#[tokio::test]
async fn test_reads_that_miss_together_share_one_build() {
    let shared = Arc::new(Shared::default());
    let builds = Arc::new(AtomicUsize::new(0));
    let reads = (0..8).map(|_| {
        let (shared, builds) = (Arc::clone(&shared), Arc::clone(&builds));
        tokio::spawn(async move {
            *shared
                .get("o/p", Some(4), || async {
                    tokio::task::yield_now().await;
                    counted(&builds).await
                })
                .await
                .unwrap()
        })
    });
    for read in reads.collect::<Vec<_>>() {
        assert_eq!(read.await.unwrap(), 1);
    }
}
