use std::collections::{BTreeMap, BTreeSet};

use super::*;
use crate::assignment::{Land, Stage};
use crate::member::Edge;

fn holds(pairs: &[(i64, i64)]) -> BTreeMap<i64, Vec<i64>> {
    let mut out: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
    for (from, to) in pairs {
        out.entry(*from).or_default().push(*to);
    }
    out
}

#[test]
fn test_a_cycle_through_two_containers_and_their_members_is_found() {
    // Two packages each wait for their members; each holds a member that waits on the other.
    let edges = holds(&[(10, 11), (11, 20), (20, 21), (21, 10)]);
    assert_eq!(
        cycles(&edges).into_iter().collect::<Vec<_>>(),
        [10, 11, 20, 21]
    );
}

#[test]
fn test_a_chain_that_ends_is_no_cycle_and_a_tail_into_one_is_left_out() {
    assert!(cycles(&holds(&[(1, 2), (2, 3), (4, 2)])).is_empty());
    let edges = holds(&[(9, 1), (1, 2), (2, 1)]);
    assert_eq!(cycles(&edges).into_iter().collect::<Vec<_>>(), [1, 2]);
    assert_eq!(
        cycles(&holds(&[(5, 5)])).into_iter().collect::<Vec<_>>(),
        [5]
    );
}

#[test]
fn test_an_item_held_by_one_in_a_later_release_is_found() {
    // A container in the current release holds a later member; an item waits on a later item.
    let edges = holds(&[(10, 11), (10, 12), (20, 21), (30, 31)]);
    let rank = BTreeMap::from([
        (10, 0),
        (11, 0),
        (12, 1),
        (20, 0),
        (21, 2),
        (30, 1),
        (31, 0),
    ]);
    assert_eq!(held_later(&edges, &rank), [(10, 12), (20, 21)]);
}

#[test]
fn test_a_hold_runs_into_a_later_release_only_when_the_holder_ships_after_the_held() {
    let releases = ["0.4.1".to_string(), "0.4.2".to_string()];
    assert!(runs_later(&releases, Some("0.4.1"), Some("0.4.2")));
    assert!(!runs_later(&releases, Some("0.4.2"), Some("0.4.2")));
    assert!(!runs_later(&releases, Some("0.4.2"), Some("0.4.1")));
    assert!(runs_later(&releases, Some("0.4.2"), None));
    assert!(!runs_later(&releases, None, Some("0.4.2")));
}

#[test]
fn test_a_gated_plan_is_held_by_an_open_item_below_a_closed_one() {
    // Plan 1 holds closed item 2, which holds open item 3 in a later release.
    let ties = [
        Tie {
            rid: 2,
            edge: Edge::Parent,
            to: 1,
        },
        Tie {
            rid: 3,
            edge: Edge::Parent,
            to: 2,
        },
        Tie {
            rid: 4,
            edge: Edge::Related,
            to: 1,
        },
    ];
    let open = std::collections::HashSet::from([1, 3, 4]);
    let edges = plan_edges(&ties, &[1], &open);
    assert_eq!(edges, [(1, 3)]);
    let rank = BTreeMap::from([(1, 0), (3, 1)]);
    assert_eq!(held_later(&holds(&edges), &rank), [(1, 3)]);
}

const DAY: i64 = 86_400;

fn at(kind: &'static str, days_ago: i64) -> (&'static str, i64) {
    (kind, 100 * DAY - days_ago * DAY)
}

#[test]
fn test_an_edit_does_not_count_as_activity_but_an_unclaim_does() {
    let now = 100 * DAY;
    let edited = [at("claimed", 10), at("edited", 1)];
    assert_eq!((now - idle_since(&edited).unwrap()) / DAY, 10);
    let released = [at("claimed", 10), at("released", 1)];
    assert_eq!((now - idle_since(&released).unwrap()) / DAY, 1);
}

#[test]
fn test_only_events_that_move_an_item_forward_count() {
    for kind in ["edited", "renumbered", "claim_lost", "queue", "audited"] {
        assert_eq!(idle_since(&[at("opened", 5), at(kind, 1)]), Some(95 * DAY));
    }
    for kind in [
        "opened", "claimed", "released", "waited", "resumed", "asked", "replied", "decided",
        "closed", "dropped", "reopened",
    ] {
        assert_eq!(idle_since(&[at("opened", 5), at(kind, 1)]), Some(99 * DAY));
    }
    assert_eq!(idle_since(&[at("edited", 1)]), None);
}

#[test]
fn test_an_edge_that_would_close_a_cycle_returns_the_path_it_closes() {
    let (a, b, c) = (1, 2, 3);
    let graph = holds(&[(a, b), (b, c)]);
    assert_eq!(path(&graph, a, c), Some(vec![a, b, c]));
    assert_eq!(path(&graph, c, a), None);
    assert_eq!(path(&graph, a, a), Some(vec![a]));
}

#[test]
fn test_an_item_on_two_dependencies_is_free_only_when_both_are_satisfied() {
    let (a, b) = (1, 2);
    let mut targets = BTreeMap::from([(a, Target::Open), (b, Target::Open)]);
    assert_eq!(holders(&[a, b], &targets), [a, b]);
    targets.insert(a, Target::Done);
    assert_eq!(holders(&[a, b], &targets), [b]);
    targets.insert(b, Target::Done);
    assert_eq!(holders(&[a, b], &targets).len(), 0);
}

#[test]
fn test_a_decided_question_satisfies_its_dependants_while_it_is_still_open() {
    let q = 7;
    assert!(!satisfied(q, &BTreeMap::from([(q, Target::Open)])));
    assert!(satisfied(q, &BTreeMap::from([(q, Target::Decided)])));
}

#[test]
fn test_a_dropped_dependency_with_a_successor_holds_until_the_successor_closes() {
    let (gone, successor, last) = (1, 2, 3);
    let mut targets = BTreeMap::from([
        (gone, Target::Dropped(Some(successor))),
        (successor, Target::Open),
    ]);
    assert_eq!(holder(gone, &targets), Some(successor));
    assert!(!abandoned(gone, &targets));
    assert!(passes(gone, successor, &targets));
    assert!(!passes(successor, gone, &targets));
    targets.insert(successor, Target::Dropped(Some(last)));
    targets.insert(last, Target::Open);
    assert_eq!(holder(gone, &targets), Some(last));
    targets.insert(last, Target::Done);
    assert!(satisfied(gone, &targets));
    assert!(!abandoned(gone, &targets));
}

#[test]
fn test_a_dropped_dependency_without_a_successor_satisfies_it_and_is_abandoned() {
    let (gone, other) = (1, 2);
    let targets = BTreeMap::from([
        (gone, Target::Dropped(None)),
        (other, Target::Dropped(Some(other))),
    ]);
    assert!(satisfied(gone, &targets));
    assert!(abandoned(gone, &targets));
    assert!(satisfied(other, &targets), "a successor loop ends");
}

fn needs(pairs: &[(i64, i64)]) -> Vec<(i64, i64)> {
    pairs.to_vec()
}

#[test]
fn test_moving_a_plan_earlier_than_its_child_is_a_violation_listing_the_child() {
    // Plan 1 held by child 2, both in the second release, and 3 held by that child too.
    let held = needs(&[(1, 2), (3, 2)]);
    let rank = BTreeMap::from([(1, 1), (2, 1), (3, 1)]);
    let moved = BTreeMap::from([(1, 0)]);
    assert_eq!(order::violations(&held, &rank, &moved), [(1, 2)]);
    assert_eq!(order::introduced(&held, &rank, &moved), [(1, 2)]);
}

#[test]
fn test_an_inversion_that_stood_before_the_write_is_not_introduced_by_it() {
    let held = needs(&[(1, 2)]);
    let rank = BTreeMap::from([(1, 0), (2, 1), (3, 0)]);
    let moved = BTreeMap::from([(3, 1)]);
    assert_eq!(order::violations(&held, &rank, &moved), [(1, 2)]);
    assert_eq!(order::introduced(&held, &rank, &moved).len(), 0);
}

#[test]
fn test_carrying_an_item_later_takes_what_it_holds_up_and_earlier_takes_what_holds_it() {
    // 1 is held by 2, and 2 by 3: 3 must ship no later than 2, and 2 no later than 1.
    let held = needs(&[(1, 2), (2, 3), (9, 8)]);
    let flat = BTreeMap::from([(1, 0), (2, 0), (3, 0), (8, 0), (9, 0)]);
    assert_eq!(
        order::carry(&held, &flat, 3, 1),
        BTreeMap::from([(1, 1), (2, 1), (3, 1)])
    );
    assert_eq!(order::carry(&held, &flat, 1, 2), BTreeMap::from([(1, 2)]));
    let late = BTreeMap::from([(1, 2), (2, 2), (3, 2), (8, 0), (9, 0)]);
    assert_eq!(
        order::carry(&held, &late, 1, 0),
        BTreeMap::from([(1, 0), (2, 0), (3, 0)])
    );
}

#[test]
fn test_carrying_a_plan_earlier_moves_its_child_with_it() {
    let held = needs(&[(1, 2)]);
    let rank = BTreeMap::from([(1, 1), (2, 2)]);
    assert_eq!(
        order::carry(&held, &rank, 1, 0),
        BTreeMap::from([(1, 0), (2, 0)])
    );
}

#[test]
fn test_a_wait_is_the_oldest_dependency_still_held_by_what_holds_it() {
    let targets = BTreeMap::from([
        (1, Target::Done),
        (2, Target::Dropped(Some(3))),
        (3, Target::Open),
        (4, Target::Open),
        (5, Target::Decided),
    ]);
    let ids: BTreeMap<i64, String> = (1..=5).map(|r| (r, format!("T{r}"))).collect();
    let deps =
        |on: &[i64]| -> Vec<(i64, String)> { on.iter().map(|r| (*r, format!("t{r}"))).collect() };
    let none = BTreeSet::new();
    assert_eq!(wait(&deps(&[1, 5]), &targets, &ids, &none), None);
    let w = wait(&deps(&[1, 2, 4]), &targets, &ids, &none).unwrap();
    assert_eq!(
        (w.on, w.item, w.id.as_str(), w.since.as_str()),
        ("item", 3, "T3", "t2")
    );
    let owner = BTreeSet::from([4]);
    let w = wait(&deps(&[5, 4]), &targets, &ids, &owner).unwrap();
    assert_eq!((w.on, w.item), ("condition", 4));
    assert!(w.is_condition());
}

fn input() -> Input {
    Input {
        machines: vec![(4, 1), (2, 2)],
        ready: 3,
        lead: true,
        last_dispatch: Some(100 * DAY - 20 * 60),
        landing: vec![],
        gate_running: false,
        conflicts: vec![],
        canary: vec![],
    }
}

#[test]
fn test_free_slots_and_ready_items_with_no_dispatch_for_stall_after_give_the_slot_line() {
    let now = 100 * DAY;
    assert_eq!(
        stalls(now, 15, &input()),
        ["3 slots free and 3 items ready, no dispatch for 20 minutes"]
    );
    assert_eq!(stalls(now, 30, &input()).len(), 0);
}

#[test]
fn test_no_lead_no_free_slot_or_no_ready_item_gives_no_slot_line() {
    let now = 100 * DAY;
    let mut i = input();
    i.lead = false;
    assert_eq!(stalls(now, 15, &i).len(), 0);
    let mut i = input();
    i.machines = vec![(2, 2)];
    assert_eq!(stalls(now, 15, &i).len(), 0);
    let mut i = input();
    i.ready = 0;
    assert_eq!(stalls(now, 15, &i).len(), 0);
}

#[test]
fn test_a_build_waiting_to_land_with_no_gate_run_gives_the_landing_line() {
    let now = 100 * DAY;
    let mut i = input();
    i.lead = false;
    i.landing = vec![
        ("T14".to_string(), now - 20 * 60),
        ("T15".to_string(), now - 60),
    ];
    assert_eq!(
        stalls(now, 15, &i),
        ["T14 has waited 20 minutes to land, no gate run going"]
    );
    i.gate_running = true;
    assert_eq!(stalls(now, 15, &i).len(), 0);
}

#[test]
fn test_a_gating_stage_older_than_the_job_timeout_is_no_gate_run_going() {
    let now = 100 * DAY;
    let since = [now - 30 * 60, now - 130 * 60];
    assert!(gate_going(now, 120, &since[..1]));
    assert!(!gate_going(now, 120, &since[1..]));
    assert!(gate_going(now, 120, &since));
    assert!(!gate_going(now, 120, &[]));
}

fn idle_fleet() -> Input {
    Input {
        machines: vec![(2, 1)],
        lead: true,
        last_dispatch: Some(0),
        ..Input::default()
    }
}

#[test]
fn test_the_ready_count_is_needed_only_by_an_idle_lead_with_a_free_slot() {
    let now = 20 * 60;
    assert!(needs_ready(now, 15, &idle_fleet()));
    let no_lead = Input {
        lead: false,
        ..idle_fleet()
    };
    assert!(!needs_ready(now, 15, &no_lead));
    let full = Input {
        machines: vec![(2, 2)],
        ..idle_fleet()
    };
    assert!(!needs_ready(now, 15, &full));
    assert!(!needs_ready(10 * 60, 15, &idle_fleet()));
    let never = Input {
        last_dispatch: None,
        ..idle_fleet()
    };
    assert!(!needs_ready(now, 15, &never));
}

fn mark(head: &str, verdict: bool, at: i64) -> CanaryMark {
    CanaryMark {
        head: head.to_string(),
        verdict,
        at,
    }
}

#[test]
fn test_a_head_landed_past_stall_after_with_no_canary_verdict_gives_the_canary_line() {
    let now = 100 * DAY;
    let mut i = input();
    i.lead = false;
    i.canary = vec![mark("aaaaaaaaaa", false, now - 20 * 60)];
    assert_eq!(
        stalls(now, 15, &i),
        ["the head aaaaaaa landed 20 minutes ago and has no canary verdict"]
    );
    assert_eq!(stalls(now, 30, &i).len(), 0);
}

#[test]
fn test_a_verdict_on_the_landed_head_or_a_later_one_gives_no_canary_line() {
    let now = 100 * DAY;
    let landed = mark("aaaaaaaaaa", false, now - 20 * 60);
    let own = vec![landed.clone(), mark("aaaaaaaaaa", true, now - 2 * 60)];
    assert_eq!(unverdicted(&own), None);
    let later_landed = vec![
        landed.clone(),
        mark("bbbbbbbbbb", false, now - 19 * 60),
        mark("bbbbbbbbbb", true, now - 60),
    ];
    assert_eq!(unverdicted(&later_landed), None);
    let later_by_hand = vec![landed.clone(), mark("cccccccccc", true, now - 60)];
    assert_eq!(unverdicted(&later_by_hand), None);
}

#[test]
fn test_a_verdict_on_an_earlier_head_leaves_the_newest_without_one() {
    let now = 100 * DAY;
    let marks = vec![
        mark("aaaaaaaaaa", false, now - 30 * 60),
        mark("bbbbbbbbbb", false, now - 20 * 60),
        mark("aaaaaaaaaa", true, now - 10 * 60),
    ];
    assert_eq!(unverdicted(&marks), Some(("bbbbbbbbbb", now - 20 * 60)));
    assert_eq!(unverdicted(&[]), None);
    assert_eq!(unverdicted(&[mark("cccccccccc", true, now)]), None);
}

#[test]
fn test_a_build_in_the_conflict_stage_gives_a_line_at_once_with_its_files_and_the_rebase_command() {
    let now = 100 * DAY;
    let mut i = input();
    i.lead = false;
    i.conflicts = vec![(
        "T9".to_string(),
        Land {
            stage: Stage::Conflict,
            at: "2026-10-29T11:48:00Z".to_string(),
            note: Some("a.rs".to_string()),
            batch: None,
        },
    )];
    assert_eq!(
        stalls(now, 15, &i),
        ["T9 conflicts in a.rs: docket rebase T9"]
    );
    i.conflicts[0].1.stage = Stage::GateFailed;
    assert_eq!(stalls(now, 15, &i).len(), 0);
}
