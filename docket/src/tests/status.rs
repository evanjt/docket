use serde_json::json;

use super::*;

#[test]
fn test_flow_line_reads_the_flow_then_what_is_aside() {
    let total = vec![
        ("done".to_string(), 4),
        ("ready".to_string(), 2),
        ("waiting on owner".to_string(), 1),
    ];
    assert_eq!(
        flow_line(&total),
        "ready 2 > in progress 0 > to land 0 > done 4    waiting on owner 1"
    );
}

#[test]
fn test_flow_line_counts_to_land_and_names_job_failed_aside() {
    let total = vec![
        ("to land".to_string(), 3),
        ("job failed".to_string(), 1),
        ("blocked".to_string(), 2),
    ];
    assert_eq!(
        flow_line(&total),
        "ready 0 > in progress 0 > to land 3 > done 0    job failed 1  blocked 2"
    );
}

#[test]
fn test_the_flow_line_names_no_plan_count_and_the_plans_line_reads_open_and_due() {
    let r = read();
    let text = render("o/p", &r).join("\n");
    assert!(!flow_line(&r.total).contains("under way"), "{text}");
    assert!(text.contains("Plans: 1 open, 0 audit due"), "{text}");
}

#[test]
fn test_bar_rounds_half_to_even_and_handles_nothing() {
    assert_eq!(bar(0.0, 0.0), "..........");
    // 2.5 cells round to 2
    assert_eq!(bar(1.0, 4.0), "##........");
    assert_eq!(bar(9.0, 4.0), "##########");
}

#[test]
fn test_problem_lines_word_each_kind() {
    let problems = json!([
        {"kind": "foreign_keys", "n": 2},
        {"kind": "stale_wait", "id": "T3", "since": "2026-01-01T00:00:00Z", "until": "rain"},
    ]);
    assert_eq!(
        problem_lines(&problems),
        [
            "2 foreign key violations",
            "T3 has waited since 2026-01-01T00:00:00Z until: rain",
        ]
    );
}

fn read() -> Read {
    Read {
        total: vec![
            ("ready".to_string(), 3),
            ("done".to_string(), 4),
            ("parked".to_string(), 1),
        ],
        summary: json!({
            "skills": {"mode": "pause", "pool": "local=2"},
            "claims": [{"id": "T2", "title": "Second member", "branch": "audit/t2-1",
                        "host": "devbox", "since": 1000, "flag": "no event for 3h"}],
            "plan_count": {"open": 1, "audit_due": 0},
            "plans": [{"id": "A1", "title": "Loaves stay put", "done": 1, "total": 4, "live": 1}],
            "due": [{"id": "A2", "title": "Orders print at the till"}],
            "problems": [],
        }),
        metrics: Value::Null,
        whole: docket_core::metrics::Whole {
            progress: docket_core::metrics::Progress {
                done: 4,
                total: 9,
                counted: 8,
                ..Default::default()
            },
            ..Default::default()
        },
        yours: json!([{"id": "Q1", "title": "Which shelf holds the loaves"}]),
        next: json!([{"id": "T3", "title": "Fix the loaf count", "complexity": "low"}]),
        now: 1000 + 3 * 3600,
        squash: None,
        stalls: Vec::new(),
        canary: None,
        trend: None,
    }
}

#[test]
fn test_status_text_shows_the_last_canary_verdict_and_its_run_time() {
    let mut r = read();
    assert!(!render("o/p", &r).join("\n").contains("Canary"));
    r.canary = Some(docket_core::canary::Run {
        head: "aaaaaaaaaa".to_string(),
        step: "failed".to_string(),
        at: "1970-01-01T00:16:40Z".to_string(),
        wall: Some(125),
        replaced: None,
        machine: Some("kiln".to_string()),
    });
    let lines = render("o/p", &r);
    assert!(
        lines.contains(&"Canary: failed aaaaaaa in 2m on kiln, 3h 00m ago".to_string()),
        "{lines:?}"
    );
}

#[test]
fn test_status_text_shows_the_canary_run_time_against_four_weeks_ago() {
    let mut r = read();
    r.trend = Some(docket_core::canary::Trend {
        recent: Some(720),
        before: Some(300),
    });
    let lines = render("o/p", &r);
    assert!(
        lines.contains(
            &"Canary: suite 12m over the last 7 days, 5m over the 7 days ending 4 weeks ago"
                .to_string()
        ),
        "{lines:?}"
    );
}

#[test]
fn test_status_text_shows_claims_owner_items_and_due_audits() {
    let text = render("o/p", &read()).join("\n");
    assert!(text.starts_with("o/p"), "{text}");
    assert!(text.contains("4 of 8 closed"), "{text}");
    assert!(text.contains("CLAIMED NOW  1"), "{text}");
    assert!(
        text.contains(" T2     audit/t2-1 on devbox  3h 00m  [no event for 3h] Second member"),
        "{text}"
    );
    assert!(text.contains("YOURS  1  (docket todo)"), "{text}");
    assert!(
        text.contains(" Q1     Which shelf holds the loaves"),
        "{text}"
    );
    assert!(text.contains("AUDITS DUE  1"), "{text}");
    assert!(text.contains(" A2     Orders print at the till"), "{text}");
    assert!(text.contains("PLANS  1 under way"), "{text}");
    assert!(
        text.contains("   1. T3     Fix the loaf count [low]"),
        "{text}"
    );
    assert!(text.contains("/plan") && text.contains("/work") && text.contains("/audit"));
}

#[test]
fn test_status_text_has_no_loop_pool_or_release() {
    let text = render("o/p", &read()).join("\n");
    for gone in [
        "loop", "Loop", "pool", "slots", "MACHINES", "JOBS", "CHORES", "PACKAGES", "Release",
        "NO LOOP",
    ] {
        assert!(!text.contains(gone), "{gone}: {text}");
    }
}

#[test]
fn test_status_text_says_when_nothing_is_claimed_waiting_or_due() {
    let mut r = read();
    r.summary["claims"] = json!([]);
    r.summary["due"] = json!([]);
    r.summary["plans"] = json!([]);
    r.summary["plan_count"] = json!({"open": 0, "audit_due": 0});
    r.yours = json!([]);
    let text = render("o/p", &r).join("\n");
    assert!(text.contains("CLAIMED NOW  nothing claimed"), "{text}");
    assert!(text.contains("YOURS  nothing waits on you"), "{text}");
    assert!(text.contains("AUDITS DUE  no plan is due"), "{text}");
    assert!(
        text.contains("PLANS  none under way") && text.contains("Plans: 0 open, 0 audit due"),
        "{text}"
    );
}

#[test]
fn test_status_text_prints_the_forecast_of_the_metrics_body() {
    let mut r = read();
    r.metrics = json!({
        "forecast": {
            "open": 12, "burn": 1.5, "converging": true,
            "p50": "2026-10-20", "p85": "2026-11-02", "target": null, "late": null
        }
    });
    let lines = render("o/p", &r);
    assert_eq!(lines[1], "12 open, clear by P50 2026-10-20, P85 2026-11-02");
}

#[test]
fn test_status_text_says_not_converging_for_a_zero_burn() {
    let mut r = read();
    r.metrics = json!({
        "forecast": {
            "open": 12, "burn": 0.0, "converging": false,
            "p50": null, "p85": null, "target": null, "late": null
        }
    });
    assert_eq!(
        render("o/p", &r)[1],
        "12 open, not converging: closes do not outrun opens"
    );
}

#[test]
fn test_status_text_prints_no_forecast_line_without_one() {
    assert!(render("o/p", &read())[1].starts_with("ready "));
}

#[test]
fn test_a_hold_by_a_later_release_names_both_releases() {
    let problems = json!([
        {"kind": "held_later", "id": "A1", "by": "T4", "release": "1.0", "later": "1.1"},
    ]);
    assert_eq!(
        problem_lines(&problems),
        ["A1 (1.0) is held by T4, in the later release 1.1"]
    );
}

#[test]
fn test_many_problems_print_as_one_line_of_counts() {
    let mut problems: Vec<_> = (0..95)
        .map(|i| json!({"kind": "held_later", "id": format!("T{i}"), "by": "T1", "release": "1.0", "later": "1.1"}))
        .collect();
    problems.extend((0..5).map(|i| json!({"kind": "cycle", "id": format!("B{i}")})));
    let mut r = read();
    r.summary["problems"] = json!(problems);
    let text = render("o/p", &r).join("\n");
    assert!(
        text.contains("\nCheck:\n  95 release inversions, 5 cycles: docket check\n"),
        "{text}"
    );
    assert!(!text.contains("is held by"), "{text}");
}

#[test]
fn test_status_json_carries_every_section_of_the_text() {
    let json = json_status(&read());
    for key in ["yours", "next", "plans", "problems", "metrics"] {
        assert!(json.get(key).is_some(), "{key}: {json}");
    }
    assert_eq!(json["yours"][0]["id"], "Q1");
    assert_eq!(json["next"][0]["id"], "T3");
    assert_eq!(json["plans"][0]["id"], "A1");
}

#[test]
fn test_a_dependency_dropped_without_a_successor_names_the_repair() {
    let problems = json!([{"kind": "abandoned", "id": "T6", "on": "T7"}]);
    assert_eq!(
        problem_lines(&problems),
        [
            "T6 depends on T7, dropped with no successor: docket dep rm T6 T7, or wait on what replaced it"
        ]
    );
}

#[test]
fn test_counts_read_the_word_map_the_status_route_answers_with() {
    let by_word = json!({"done": 4, "ready": 2});
    assert_eq!(
        counts(&by_word),
        vec![("done".to_string(), 4), ("ready".to_string(), 2)]
    );
}

#[test]
fn test_status_text_prints_each_stall_line_under_the_flow_line() {
    let mut r = read();
    r.stalls = vec!["T9 has waited 20 minutes to land, no gate run going".to_string()];
    let text = render("o/p", &r).join("\n");
    assert!(
        text.contains("Stall: T9 has waited 20 minutes to land, no gate run going"),
        "{text}"
    );
    assert!(!render("o/p", &read()).join("\n").contains("Stall:"));
}

#[test]
fn test_status_text_prints_the_held_proposals_after_the_plans_line_and_nothing_without_one() {
    let mut r = read();
    let text = render("o/p", &r).join("\n");
    assert!(!text.contains("Proposals:"), "{text}");
    r.summary["proposals"] = json!({"held": 0, "shelved": 0, "drifted": 0, "items": 0});
    assert!(!render("o/p", &r).join("\n").contains("Proposals:"));
    r.summary["proposals"] = json!({"held": 14, "shelved": 2, "drifted": 3, "items": 60});
    let lines = render("o/p", &r);
    let plans = lines.iter().position(|l| l.starts_with("Plans: ")).unwrap();
    assert_eq!(
        lines[plans + 1],
        "Proposals: 14 held (2 shelved, 3 drifted): docket proposals"
    );
    assert_eq!(json_status(&r)["proposals"]["held"], 14);
}
