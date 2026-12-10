use super::*;

fn run(head: &str, step: &str, at: &str, wall: Option<i64>) -> Run {
    Run {
        head: head.to_string(),
        step: step.to_string(),
        at: at.to_string(),
        wall,
        replaced: None,
        machine: Some("kiln".to_string()),
    }
}

#[test]
fn test_the_last_verdict_is_the_newest_run_that_ended_not_a_queued_head() {
    let runs = [
        run("aaaaaaaaaa", "failed", "2026-03-01T10:00:00Z", Some(600)),
        run("bbbbbbbbbb", "passed", "2026-03-01T11:00:00Z", Some(580)),
        run("cccccccccc", "queued", "2026-03-01T12:00:00Z", None),
    ];
    let last = last_verdict(&runs).unwrap();
    assert_eq!(last.head, "bbbbbbbbbb");
    let now = epoch("2026-03-01T13:05:00Z").unwrap();
    assert_eq!(last.line(now), "passed bbbbbbb in 9m on kiln, 2h 05m ago");
    assert_eq!(last_verdict(&runs[2..]), None);
}

#[test]
fn test_a_queued_head_is_a_mark_without_a_verdict() {
    let queued = run("cccccccccc", "queued", "2026-03-01T12:00:00Z", None)
        .mark()
        .unwrap();
    assert!(!queued.verdict);
    assert_eq!(queued.at, epoch("2026-03-01T12:00:00Z").unwrap());
    assert!(run("c", "failed", "t", None).mark().is_none());
}

fn skills(pairs: &[(&str, &str)]) -> std::collections::BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
}

#[test]
fn test_a_run_over_the_budget_asks_for_an_item_unless_one_is_open() {
    assert!(over_budget(12 * 60, Some(10), false));
    assert!(!over_budget(12 * 60, Some(10), true));
    assert!(!over_budget(10 * 60, Some(10), false));
    assert!(!over_budget(12 * 60, None, false));
}

#[test]
fn test_the_budget_is_the_fact_in_minutes_and_unset_by_default() {
    assert_eq!(budget(&skills(&[])), None);
    assert_eq!(budget(&skills(&[("suite_budget", "10")])), Some(10));
    assert_eq!(budget(&skills(&[("suite_budget", "0")])), None);
    assert_eq!(budget(&skills(&[("suite_budget", "ten")])), None);
}

#[test]
fn test_the_trend_is_the_median_of_the_last_week_against_the_week_four_weeks_back() {
    let now = epoch("2026-03-31T12:00:00Z").unwrap();
    let runs = [
        run("a", "passed", "2026-03-30T10:00:00Z", Some(600)),
        run("b", "passed", "2026-03-28T10:00:00Z", Some(660)),
        run("c", "passed", "2026-03-26T10:00:00Z", Some(720)),
        run("d", "failed", "2026-03-29T10:00:00Z", Some(9000)),
        run("e", "queued", "2026-03-29T11:00:00Z", None),
        run("f", "passed", "2026-03-02T10:00:00Z", Some(300)),
        run("g", "passed", "2026-03-01T10:00:00Z", Some(400)),
        run("h", "passed", "2026-03-10T10:00:00Z", Some(5000)),
    ];
    let t = trend(&runs, now);
    assert_eq!(t.recent, Some(660));
    assert_eq!(t.before, Some(350));
    assert_eq!(
        t.line(),
        "suite 11m over the last 7 days, 5m over the 7 days ending 4 weeks ago"
    );
}

#[test]
fn test_a_trend_with_no_runs_in_a_week_names_it_unknown() {
    let t = trend(&[], epoch("2026-03-31T12:00:00Z").unwrap());
    assert_eq!(t, Trend::default());
    assert_eq!(
        t.line(),
        "suite run time unknown over the last 7 days, unknown over the 7 days ending 4 weeks ago"
    );
}
