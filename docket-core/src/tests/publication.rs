use super::*;

#[test]
fn test_check_sha_takes_only_a_full_lowercase_sha() {
    assert!(check_sha("published", &"0a".repeat(20)).is_ok());
    assert!(check_sha("published", &"f".repeat(64)).is_ok());
    for bad in [
        "",
        "abc1234",
        &"A".repeat(40),
        &"g".repeat(40),
        &"a".repeat(41),
    ] {
        let why = check_sha("work", bad).unwrap_err().0;
        assert!(why.starts_with("the work commit is a full sha"), "{why}");
    }
}

fn made(published: &str, work: &str) -> Publication {
    Publication {
        published: published.into(),
        work: work.into(),
        ..Publication::default()
    }
}

#[test]
fn test_an_item_is_named_under_the_first_publication_whose_snapshot_contains_it() {
    let newest_first = [made("p3", "w3"), made("p2", "w2"), made("p1", "w1")];
    let in_second = |work: &str| matches!(work, "w2" | "w3");
    assert_eq!(
        first_containing(&newest_first, in_second)
            .unwrap()
            .published,
        "p2"
    );
    assert!(first_containing(&newest_first, |_| false).is_none());
}

#[test]
fn test_a_squash_is_due_for_an_uncovered_finished_plan_or_an_old_landing() {
    const HOUR: i64 = 3600;
    let now = 1_000_000;
    let plans = vec!["A3".to_string()];
    let old = squash_due(&[], Some(now - 25 * HOUR), now).unwrap();
    assert!(old.contains("25 hours"), "{old}");
    assert!(squash_due(&[], Some(now - HOUR / 2), now).is_none());
    assert!(squash_due(&[], Some(now - 24 * HOUR + 1), now).is_none());
    assert!(squash_due(&[], Some(now - 24 * HOUR), now).is_some());
    let closed = squash_due(&plans, Some(now - 60), now).unwrap();
    assert!(closed.starts_with("A3 closed"));
    assert!(squash_due(&plans, None, now).is_none());
    assert!(squash_due(&[], None, now).is_none());
}

#[test]
fn test_the_push_ask_names_the_command() {
    assert_eq!(
        push_command("land", "upstream/trunk"),
        "git push upstream land:trunk"
    );
    assert_eq!(
        push_title("land", "upstream/trunk"),
        "Push land to upstream/trunk"
    );
}

/// A first-parent line `a b c d e`, each commit holding those before it.
fn line(older: &str, newer: &str) -> bool {
    const ORDER: &str = "abcdefg";
    match (ORDER.find(older), ORDER.find(newer)) {
        (Some(o), Some(n)) => o <= n,
        _ => false,
    }
}

#[test]
fn test_a_work_branch_holding_the_remote_with_no_publication_starts_on_the_remote() {
    assert_eq!(
        start_at("e", "b", &[], None, line).unwrap(),
        Start {
            parent: "b".into(),
            work: "b".into(),
        }
    );
}

#[test]
fn test_a_work_branch_holding_a_publication_past_the_remote_starts_on_it() {
    let newest_first = [made("d", "d"), made("c", "c")];
    assert_eq!(
        start_at("f", "b", &newest_first, None, line).unwrap(),
        Start {
            parent: "d".into(),
            work: "d".into(),
        }
    );
}

#[test]
fn test_a_remote_pushed_past_the_last_publication_is_the_start() {
    let newest_first = [made("c", "c")];
    assert_eq!(
        start_at("f", "d", &newest_first, None, line).unwrap(),
        Start {
            parent: "d".into(),
            work: "d".into(),
        }
    );
}

#[test]
fn test_a_work_branch_apart_from_the_remote_starts_after_its_last_pushed_publication() {
    // The two-ref setup: publications sit on the remote's line (p1, p2), their snapshots on the
    // work branch's (a..g); p2 was never pushed.
    let both = |older: &str, newer: &str| {
        line(older, newer) || older == newer || (older, newer) == ("p1", "r")
    };
    let newest_first = [made("p2", "e"), made("p1", "c")];
    assert_eq!(
        start_at("g", "r", &newest_first, Some("a"), both).unwrap(),
        Start {
            parent: "r".into(),
            work: "c".into(),
        }
    );
    assert_eq!(
        start_at("g", "r", &[], Some("a"), both).unwrap(),
        Start {
            parent: "r".into(),
            work: "a".into(),
        }
    );
    let why = start_at("g", "r", &[], None, both).unwrap_err().0;
    assert!(why.contains("shares no history"), "{why}");
}

#[test]
fn test_only_commits_a_publication_wrote_may_be_pushed_on_the_work_branch() {
    let newest_first = [made("c", "c"), made("b", "b")];
    let adds = ["b".to_string(), "c".to_string()];
    assert_eq!(unpublished(&adds, &newest_first), Vec::<String>::new());
    let adds = ["c".to_string(), "x".to_string()];
    assert_eq!(unpublished(&adds, &newest_first), ["x"]);
}
