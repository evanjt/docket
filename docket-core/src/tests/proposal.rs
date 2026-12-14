use super::*;
use crate::member::Edge;

fn parent(rid: i64, to: i64) -> Tie {
    Tie {
        rid,
        edge: Edge::Parent,
        to,
    }
}

fn proposed(rid: i64) -> Proposal {
    Proposal {
        rid,
        ..Proposal::default()
    }
}

/// A proposal 1 holds plan 2, which holds plan 3 and investigation 5; plan 3 holds ticket 4. Plan 6
/// was never proposed and holds ticket 7.
fn tree() -> Vec<Tie> {
    vec![
        parent(2, 1),
        parent(3, 2),
        parent(4, 3),
        parent(5, 2),
        parent(7, 6),
    ]
}

#[test]
fn test_a_proposal_holds_itself_and_its_tree_at_any_depth() {
    let props = HashMap::from([(1, proposed(1))]);
    let none = HashSet::new();
    let want = Some(Hold {
        proposal: 1,
        shelved: false,
    });
    for rid in [1, 2, 3, 4, 5] {
        assert_eq!(held(rid, &tree(), &props, &none), want, "{rid}");
    }
    assert_eq!(held(6, &tree(), &props, &none), None);
    assert_eq!(held(7, &tree(), &props, &none), None);
}

#[test]
fn test_an_explored_investigation_is_not_held_and_what_is_under_it_still_is() {
    let props = HashMap::from([(1, proposed(1))]);
    let mut ties = tree();
    ties.push(parent(8, 5));
    let explored = HashSet::from([5]);
    assert_eq!(held(5, &ties, &props, &explored), None);
    assert_eq!(
        held(8, &ties, &props, &explored).map(|h| h.proposal),
        Some(1)
    );
}

#[test]
fn test_a_lodged_proposal_holds_nothing_and_a_shelved_one_says_so() {
    let none = HashSet::new();
    let lodged = HashMap::from([(
        1,
        Proposal {
            lodged_at: Some("2026-12-14T00:00:00Z".into()),
            ..proposed(1)
        },
    )]);
    assert_eq!(held(1, &tree(), &lodged, &none), None);
    assert_eq!(held(4, &tree(), &lodged, &none), None);
    let shelved = HashMap::from([(
        1,
        Proposal {
            shelved_until: Some("2027-03-01".into()),
            ..proposed(1)
        },
    )]);
    assert_eq!(
        held(4, &tree(), &shelved, &none),
        Some(Hold {
            proposal: 1,
            shelved: true
        })
    );
}

#[test]
fn test_the_nearest_proposal_above_an_item_decides_its_hold() {
    let none = HashSet::new();
    let props = HashMap::from([
        (1, proposed(1)),
        (
            3,
            Proposal {
                lodged_at: Some("2026-12-14T00:00:00Z".into()),
                ..proposed(3)
            },
        ),
    ]);
    assert_eq!(held(4, &tree(), &props, &none), None);
    assert_eq!(held(2, &tree(), &props, &none).map(|h| h.proposal), Some(1));
}

#[test]
fn test_a_parent_cycle_ends_the_walk() {
    let props = HashMap::from([(9, proposed(9))]);
    let ties = vec![parent(1, 2), parent(2, 1)];
    assert_eq!(held(1, &ties, &props, &HashSet::new()), None);
}

#[test]
fn test_audit_due_needs_a_closed_tree_and_no_hold() {
    assert!(audit_due(0, 3, false));
    assert!(!audit_due(0, 3, true));
    assert!(!audit_due(1, 3, false));
    assert!(!audit_due(0, 0, false));
}

#[test]
fn test_holds_reads_a_whole_board_as_held_reads_each_item() {
    let mut props = HashMap::from([(1, proposed(1))]);
    props.insert(
        3,
        Proposal {
            rid: 3,
            lodged_at: Some("l".into()),
            ..Proposal::default()
        },
    );
    let explored = HashSet::from([5]);
    let all = holds(1..=7, &tree(), &props, &explored);
    for rid in 1..=7 {
        assert_eq!(
            all.get(&rid).copied(),
            held(rid, &tree(), &props, &explored),
            "{rid}"
        );
    }
    let mut got: Vec<i64> = all.into_keys().collect();
    got.sort_unstable();
    assert_eq!(got, [1, 2]);
    assert!(holds(1..=7, &tree(), &HashMap::new(), &explored).is_empty());
}

fn shape(members: u64, anchored: bool, open: u64, closed: u64, shelved: bool) -> Shape {
    Shape {
        members,
        anchored,
        explored_open: open,
        explored_closed: closed,
        shelved,
    }
}

#[test]
fn test_the_stage_is_derived_from_what_hangs_under_a_proposal() {
    assert_eq!(stage(&shape(0, false, 0, 0, false)), Stage::Sketch);
    assert_eq!(stage(&shape(3, false, 0, 0, false)), Stage::Drafted);
    assert_eq!(stage(&shape(0, true, 0, 0, false)), Stage::Drafted);
    assert_eq!(stage(&shape(4, true, 1, 2, false)), Stage::Exploring);
    assert_eq!(stage(&shape(4, true, 0, 2, false)), Stage::Explored);
    assert_eq!(stage(&shape(4, true, 1, 0, true)), Stage::Shelved);
    assert_eq!(Stage::Exploring.word(), "exploring");
}
