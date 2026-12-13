use super::*;

fn release(name: &str, position: i64, shipped: bool) -> Release {
    Release {
        name: name.to_string(),
        position,
        shipped_at: shipped.then(|| "2026-01-01T00:00:00Z".to_string()),
        ..Release::default()
    }
}

#[test]
fn test_a_release_name_is_one_version_word_and_never_the_alias() {
    assert!(check_name("1.0.0").is_ok());
    assert!(check_name("2.0.0-rc.1").is_ok());
    for bad in [
        "", "1.0 beta", "current", "upkeep", "7", "1.0", "v1.0.0", "01.0.0", "alpha", "1.1",
    ] {
        assert!(check_name(bad).is_err(), "{bad} was taken");
    }
}

#[test]
fn test_a_name_that_is_no_semantic_version_is_refused_with_an_example() {
    assert_eq!(
        check_name("1.1"),
        Err(Refused(
            "1.1 is not a semantic version: give MAJOR.MINOR.PATCH, as 1.1.0".to_string()
        ))
    );
}

#[test]
fn test_two_names_of_equal_precedence_are_one_release() {
    let all = vec![release("1.0.0+a", 0, false)];
    assert_eq!(
        place(&all, "1.0.0+b"),
        Err(Refused("1.0.0+b is already a release".to_string()))
    );
}

#[test]
fn test_a_prerelease_sorts_before_its_release() {
    let all = vec![release("1.0.0", 0, false)];
    assert_eq!(place(&all, "1.0.0-rc.1"), Ok(0));
}

#[test]
fn test_a_new_release_takes_the_place_its_version_gives_it() {
    let all = vec![release("1.0.0", 0, false), release("1.2.0", 1, false)];
    assert_eq!(place(&all, "1.1.0"), Ok(1));
    assert_eq!(place(&all, "2.0.0"), Ok(2));
    assert_eq!(place(&all, "0.9.0"), Ok(0));
    assert_eq!(
        place(&all, "1.2.0"),
        Err(Refused("1.2.0 is already a release".to_string()))
    );
}

#[test]
fn test_current_is_the_first_release_not_shipped_and_an_unknown_name_is_refused() {
    let all = vec![
        release("1.0.0", 0, true),
        release("1.2.0", 2, false),
        release("1.1.0", 1, false),
    ];
    assert_eq!(unshipped(&all), vec!["1.1.0", "1.2.0"]);
    assert_eq!(resolve(&all, "current"), Ok(Some("1.1.0".to_string())));
    assert_eq!(resolve(&all, "1.2.0"), Ok(Some("1.2.0".to_string())));
    assert_eq!(resolve(&all, ""), Ok(None));
    assert_eq!(
        resolve(&all, "0.42.0"),
        Err(Refused(
            "0.42.0 is not a release here: give current or one of 1.1.0 1.2.0".to_string()
        ))
    );
    assert!(
        resolve(&all, "1.0.0")
            .unwrap_err()
            .0
            .starts_with("1.0.0 has shipped")
    );
    assert!(resolve(&[], "current").is_err());
}

#[test]
fn test_a_ship_moves_what_is_open_to_the_next_release_not_shipped_and_the_last_to_the_backlog() {
    let all = [
        release("1.0.0", 0, true),
        release("1.1.0", 1, false),
        release("1.2.0", 2, false),
    ];
    assert_eq!(ship_destination(&all, "1.1.0"), Some("1.2.0".to_string()));
    assert_eq!(ship_destination(&all, "1.0.0"), Some("1.1.0".to_string()));
    assert_eq!(ship_destination(&all, "1.2.0"), None);
}

#[test]
fn test_a_rename_is_placed_by_its_version_among_the_other_releases() {
    let all = [
        release("1.0.0", 0, true),
        release("1.1.0", 1, false),
        release("2.0.0", 2, false),
    ];
    assert_eq!(rename_place(&all, "1.1.0", "2.1.0"), Ok(2));
    assert_eq!(rename_place(&all, "1.1.0", "1.0.5"), Ok(1));
    assert_eq!(rename_place(&all, "2.0.0", "0.9.0"), Ok(0));
}

#[test]
fn test_a_rename_is_refused_to_a_taken_name_a_bad_name_or_the_same_name() {
    let all = [release("1.0.0", 0, false), release("1.1.0", 1, false)];
    assert_eq!(
        rename_place(&all, "1.1.0", "1.0.0"),
        Err(Refused("1.0.0 is already a release".to_string()))
    );
    assert_eq!(
        rename_place(&all, "1.1.0", "1.1.0"),
        Err(Refused("1.1.0 already has that name".to_string()))
    );
    assert!(rename_place(&all, "1.1.0", "1.2").is_err());
    assert!(rename_place(&all, "1.1.0", "current").is_err());
}

#[test]
fn test_a_merge_is_refused_into_itself_or_into_a_shipped_release_while_items_are_open() {
    assert_eq!(
        merge_refusal("1.0.0", "1.0.0", false, &[]),
        Some("1.0.0 cannot be merged into itself".to_string())
    );
    assert_eq!(
        merge_refusal(
            "1.1.0",
            "1.0.0",
            true,
            &["T4".to_string(), "T5".to_string()]
        ),
        Some(
            "1.0.0 has shipped and 1.1.0 still holds 2 open: T4, T5. Close them or move them \
             to a release not shipped first."
                .to_string()
        )
    );
    assert_eq!(merge_refusal("1.1.0", "1.0.0", true, &[]), None);
    assert_eq!(
        merge_refusal("1.0.0", "1.1.0", false, &["T4".to_string()]),
        None
    );
}

#[test]
fn test_a_release_is_removed_only_when_nothing_is_in_it() {
    assert_eq!(rm_refusal("1.0.0", &[]), None);
    assert_eq!(
        rm_refusal("1.0.0", &["T1".to_string(), "T2".to_string()]),
        Some(
            "1.0.0 holds 2 items: T1, T2. Merge it into another release with docket releases \
             merge, or move them first."
                .to_string()
        )
    );
}

#[test]
fn test_a_tag_of_a_release_s_name_or_v_and_its_name_ships_it() {
    let all = vec![release("0.2.2", 0, false), release("0.3.0", 1, false)];
    assert_eq!(tagged(&all, &["0.2.2".to_string()]), vec!["0.2.2"]);
    assert_eq!(tagged(&all, &["v0.2.2".to_string()]), vec!["0.2.2"]);
    for other in ["0.2.2-rc1", "checkpoint-0.2.2", "0.3"] {
        assert!(tagged(&all, &[other.to_string()]).is_empty(), "{other}");
    }
}

#[test]
fn test_two_tagged_releases_keep_ship_order_and_a_shipped_one_is_left() {
    let all = vec![
        release("0.1.0", 0, true),
        release("0.2.2", 1, false),
        release("0.3.0", 2, false),
    ];
    let tags: Vec<String> = ["v0.3.0", "0.1.0", "0.2.2"].map(String::from).to_vec();
    assert_eq!(tagged(&all, &tags), vec!["0.2.2", "0.3.0"]);
}
