use std::collections::BTreeMap;

use super::*;

const HOUR: i64 = 3600;

fn skills(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
}

#[test]
fn test_a_sweep_is_due_once_the_interval_has_passed() {
    let now = 1_000_000;
    assert!(due(Some(now - 25 * HOUR), now, 24));
    assert!(!due(Some(now - 3 * HOUR), now, 24));
    assert!(due(Some(now - 24 * HOUR), now, 24));
}

#[test]
fn test_a_sweep_that_never_ran_is_due() {
    assert!(due(None, 1_000_000, 24));
}

#[test]
fn test_a_clock_before_the_last_sweep_is_not_due() {
    assert!(!due(Some(2_000_000), 1_000_000, 24));
}

#[test]
fn test_a_failing_sweep_with_no_open_item_files_one() {
    assert_eq!(step(None, false), Step::File);
}

#[test]
fn test_a_failing_sweep_with_an_open_item_replaces_its_body_and_files_nothing() {
    assert_eq!(step(Some(Open { claimed: false }), false), Step::Replace);
    assert_eq!(step(Some(Open { claimed: true }), false), Step::Replace);
}

#[test]
fn test_a_passing_sweep_drops_an_unclaimed_open_item() {
    assert_eq!(step(Some(Open { claimed: false }), true), Step::Drop);
}

#[test]
fn test_a_passing_sweep_leaves_a_claimed_item_and_files_nothing() {
    assert_eq!(step(Some(Open { claimed: true }), true), Step::Nothing);
    assert_eq!(step(None, true), Step::Nothing);
}

#[test]
fn test_the_interval_is_a_day_unless_set() {
    assert_eq!(every_hours(&skills(&[])), 24);
    assert_eq!(every_hours(&skills(&[("sweep_every", "6")])), 6);
}

#[test]
fn test_the_item_is_titled_for_the_work_branch() {
    assert_eq!(title("main"), "style sweep of main");
}
