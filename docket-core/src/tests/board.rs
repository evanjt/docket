use super::{Board, PlanCount};
use crate::member::{Edge, Tie};
use crate::rows::{ItemRow, ProjectRow};
use crate::word::ItemType;

/// A project whose stored key list is empty: every item is read by its type.
fn project() -> ProjectRow {
    ProjectRow {
        slug: "o/p".into(),
        ..ProjectRow::default()
    }
}

fn item(rid: i64, id: &str, state: &str) -> ItemRow {
    let key: String = id.chars().take_while(char::is_ascii_alphabetic).collect();
    let item_type = ItemType::filed_under(&key).unwrap_or_default().as_str();
    ItemRow {
        rid,
        project: "o/p".into(),
        num: id[key.len()..].parse().unwrap(),
        key,
        id: id.into(),
        state: state.into(),
        turn: Some("agent".into()),
        item_type: item_type.into(),
        ..ItemRow::default()
    }
}

fn parent(rid: i64, to: i64) -> Tie {
    Tie {
        rid,
        edge: Edge::Parent,
        to,
    }
}

/// A1 is the parent of T1 and of plan A2, both closed; A2 is the parent of T3, whose state is given.
fn plan_with_grandchild(t3: &str) -> Board {
    let items = vec![
        item(1, "A1", "open"),
        item(2, "T1", "done"),
        item(3, "A2", "done"),
        item(4, "T3", t3),
    ];
    Board::new(
        project(),
        items,
        vec![parent(2, 1), parent(3, 1), parent(4, 3)],
    )
}

#[test]
fn test_a_plan_counts_everything_under_it_at_any_depth() {
    let b = plan_with_grandchild("open");
    let a1 = b.get("A1").unwrap();
    let g = b.held_progress(a1);
    assert_eq!((g.done, g.dropped, g.total, g.live), (2, 0, 3, 0));
    assert!(!b.due(a1));
}

#[test]
fn test_a_plan_is_due_once_everything_under_it_is_closed() {
    let b = plan_with_grandchild("done");
    assert!(b.due(b.get("A1").unwrap()));
    assert!(!b.due(b.get("A2").unwrap()));
}

#[test]
fn test_a_held_plan_whose_tree_has_closed_is_not_due() {
    let mut b = plan_with_grandchild("done");
    b.items[0].held_by = Some(crate::proposal::Hold {
        proposal: 1,
        shelved: false,
    });
    let a1 = b.get("A1").unwrap();
    assert!(!b.due(a1));
    assert_eq!(b.word(a1), "proposed");
    assert_eq!(b.due_audits().len(), 0);
}

#[test]
fn test_a_claimed_plan_is_not_due() {
    let mut b = plan_with_grandchild("done");
    b.items[0].claim_branch = Some("audit/a1".into());
    assert!(!b.due(b.get("A1").unwrap()));
}

#[test]
fn test_a_plan_with_open_members_reads_under_way_without_a_wait() {
    let b = plan_with_grandchild("open");
    let a1 = b.get("A1").unwrap();
    assert!(a1.wait_on.is_none());
    assert_eq!(b.word(a1), "under way");
    let done = plan_with_grandchild("done");
    assert_eq!(done.word(done.get("A1").unwrap()), "audit due");
}

#[test]
fn test_the_plan_count_takes_open_and_audit_due_from_the_word() {
    let open = plan_with_grandchild("open");
    assert_eq!(
        open.plan_count(),
        PlanCount {
            open: 1,
            audit_due: 0
        }
    );
    let closed = plan_with_grandchild("done");
    assert_eq!(
        closed.plan_count(),
        PlanCount {
            open: 0,
            audit_due: 1
        }
    );
}

#[test]
fn test_a_plan_whose_tickets_are_all_closed_is_not_listed_as_under_way() {
    let closed = plan_with_grandchild("done");
    assert_eq!(closed.plans_under_way().len(), 0);
    let open = plan_with_grandchild("open");
    assert_eq!(open.plans_under_way().len(), 1);
}

#[test]
fn test_a_dropped_member_is_counted_apart_by_the_board_as_by_the_metrics() {
    let b = plan_with_grandchild("dropped");
    let g = b.held_progress(b.get("A1").unwrap());
    assert_eq!((g.done, g.dropped, g.total, g.counted), (2, 1, 3, 2));
    assert_eq!(
        g,
        crate::metrics::progress(&b.held_subjects(b.get("A1").unwrap()))
    );
}

#[test]
fn test_a_plan_holds_what_the_ties_say_at_any_depth() {
    let b = plan_with_grandchild("open");
    let ties = b.ties.clone();
    for i in &b.items {
        let walked = crate::member::descendants(&ties, i.rid);
        let held = b.holds(i);
        assert!(held.is_empty() || held == walked, "{}", i.id);
    }
    assert_eq!(b.holds(b.get("A1").unwrap()).len(), 3);
}

#[test]
fn test_a_board_of_many_parented_items_builds_in_linear_time() {
    let n: i64 = 40_000;
    let items: Vec<ItemRow> = (1..=n)
        .map(|r| {
            let mut i = item(r, &format!("T{r}"), "open");
            i.parent_rid = Some(n + 1);
            i
        })
        .collect();
    let origins: Vec<Tie> = (1..=n)
        .map(|r| Tie {
            rid: r,
            edge: Edge::Origin,
            to: n + 1,
        })
        .collect();
    let started = std::time::Instant::now();
    let board = Board::new(project(), items, origins);
    assert!(started.elapsed() < std::time::Duration::from_secs(1));
    assert_eq!(board.ties.len(), 80_000);
}

#[test]
fn test_a_parent_tie_already_given_is_not_added_again() {
    let mut a = item(1, "A1", "open");
    a.parent_rid = Some(2);
    let mut b = item(3, "T1", "open");
    b.parent_rid = Some(1);
    let ties = vec![parent(1, 2), parent(1, 2)];
    let board = Board::new(project(), vec![a, b], ties);
    assert_eq!(board.ties, vec![parent(1, 2), parent(1, 2), parent(3, 1)]);
}

#[test]
fn test_the_proposal_count_reads_held_shelved_and_drifted_proposals_and_their_open_items() {
    use crate::proposal::Hold;
    let hold = |proposal, shelved| Some(Hold { proposal, shelved });
    let mut items = vec![
        item(1, "A1", "open"),
        item(2, "T1", "open"),
        item(3, "Q1", "open"),
        item(4, "A2", "open"),
        item(5, "T2", "open"),
    ];
    items[2].turn = Some("user".into());
    for (i, h) in [
        (0, hold(1, false)),
        (1, hold(1, false)),
        (2, hold(1, false)),
    ] {
        items[i].held_by = h;
    }
    items[3].held_by = hold(4, true);
    let b = Board::new(project(), items, vec![parent(2, 1), parent(3, 1)]);
    let c = b.proposal_count(&std::collections::HashSet::from([2, 5]));
    assert_eq!(
        c,
        super::ProposalCount {
            held: 2,
            shelved: 1,
            drifted: 1,
            items: 4
        }
    );
    assert_eq!(b.on_owner(), 0);
    assert_eq!(b.undecided(), 0);
}
