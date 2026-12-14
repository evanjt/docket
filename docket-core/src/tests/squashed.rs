use super::*;

fn snap(sha: &str, tree: &str, brought: &[&str]) -> Snapshot {
    Snapshot {
        sha: sha.into(),
        tree: tree.into(),
        brought: brought.iter().map(|s| (*s).to_string()).collect(),
    }
}

fn pairs(p: &Placed) -> Vec<(&str, &str, Option<i64>)> {
    p.moved
        .iter()
        .map(|m| (m.old.as_str(), m.new.as_str(), m.behind))
        .collect()
}

#[test]
fn test_each_commit_of_the_old_chain_goes_to_the_first_published_commit_carrying_a_later_tree() {
    let old = [
        snap("m1", "t1", &["m1", "j1"]),
        snap("m2", "t2", &["m2", "j2"]),
        snap("m3", "t3", &["m3"]),
        snap("m4", "t4", &["m4", "j4"]),
    ];
    let published = [
        ("p1".to_string(), "t2".to_string()),
        ("p2".into(), "t4".into()),
    ];
    let placed = place(&old, &published);
    assert_eq!(
        pairs(&placed),
        vec![
            ("m1", "p1", Some(1)),
            ("j1", "p1", Some(2)),
            ("m2", "p1", Some(0)),
            ("j2", "p1", Some(1)),
            ("m3", "p2", Some(1)),
            ("m4", "p2", Some(0)),
            ("j4", "p2", Some(1)),
        ]
    );
    assert_eq!(placed.unplaced, Vec::<String>::new());
}

#[test]
fn test_a_commit_past_every_published_tree_is_unplaced_and_none_is_placed_twice() {
    let old = [
        snap("m1", "t1", &["m1", "j1"]),
        snap("m2", "t2", &["m2", "j1"]),
        snap("m3", "t3", &["m3"]),
    ];
    let published = [("p1".to_string(), "t2".to_string())];
    let placed = place(&old, &published);
    let olds: Vec<&str> = placed.moved.iter().map(|m| m.old.as_str()).collect();
    assert_eq!(olds, vec!["m1", "j1", "m2"]);
    assert_eq!(placed.unplaced, vec!["m3".to_string()]);
}

#[test]
fn test_a_resolved_sha_in_a_text_is_followed_by_the_commit_it_went_into() {
    let found = [
        Squash {
            sha: "135488f5d4".into(),
            old: "135488f5d4".repeat(4),
            into: "9a1c2e4b7f".repeat(4),
            exact: true,
            behind: Some(0),
            squashes: 1,
        },
        Squash {
            sha: "abcdef1".into(),
            old: "abcdef1".repeat(6)[..40].to_string(),
            into: "77aa88bb99".repeat(4),
            exact: false,
            behind: Some(2),
            squashes: 2,
        },
    ];
    let text = "re-audited at 135488f5d4, then abcdef1 and 1234567";
    assert_eq!(
        annotate(text, &found),
        "re-audited at 135488f5d4 (squashed into 9a1c2e4b7f), then abcdef1 \
         (squashed into 77aa88bb99, 2 commits later) and 1234567"
    );
    assert_eq!(
        tokens("a 1234567 b 1234567 deadbeef0"),
        vec!["1234567".to_string(), "deadbeef0".to_string()]
    );
}

#[test]
fn test_the_squash_map_file_round_trips_by_repo_then_old_sha() {
    let rows = vec![
        Row {
            repo: "glaze".into(),
            old: "b".repeat(40),
            new: "c".repeat(40),
            behind: None,
            published: None,
            at: "t".into(),
        },
        Row {
            repo: ".".into(),
            old: "d".repeat(40),
            new: "e".repeat(40),
            behind: Some(1),
            published: Some("e".repeat(40)),
            at: "t".into(),
        },
    ];
    let text = rows_text(&rows);
    assert!(text.starts_with("{\"repo\":\".\""), "{text}");
    let back = parse_rows(&text).unwrap();
    assert_eq!(back, vec![rows[1].clone(), rows[0].clone()]);
    assert!(parse_rows("{").is_err());
}
