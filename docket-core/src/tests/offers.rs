use super::*;
use crate::assignment::{Ask, Claim, Held};
use crate::proposal::Hold;

fn open(id: &str) -> Item {
    let (key, num) = crate::text::split_id(id).unwrap();
    Item {
        rid: 1,
        project: "test/proj".into(),
        key,
        num,
        id: id.into(),
        title: "x".into(),
        state: "open".into(),
        ..Item::default()
    }
}

fn held(id: &str, branch: &str) -> Item {
    let mut row = open(id);
    row.held = Some(Held::Claim(Box::new(Claim {
        branch: branch.into(),
        host: "box".into(),
        ..Claim::default()
    })));
    row
}

fn verbs(offers: &[Offer]) -> Vec<&'static str> {
    offers.iter().map(|o| o.verb).collect()
}

fn find<'a>(offers: &'a [Offer], verb: &str) -> &'a Offer {
    offers.iter().find(|o| o.verb == verb).unwrap()
}

#[test]
fn test_ready_item_offers_start_ask_wait_close_drop() {
    let o = offers(&open("T1"), Kind::Work, &[], None, None);
    assert_eq!(verbs(&o), ["start", "close", "ask", "wait", "drop"]);
    assert_eq!(find(&o, "close").needs, ["resolution"]);
    assert_eq!(find(&o, "drop").needs, ["why"]);
    assert_eq!(find(&o, "ask").needs, ["note"]);
    assert_eq!(find(&o, "wait").needs, ["until|on"]);
    assert!(o.iter().all(|x| x.branch.is_none()));
}

#[test]
fn test_claimed_item_sends_each_verb_with_the_holders_branch() {
    let o = offers(&held("T1", "audit/t1-1"), Kind::Work, &[], None, None);
    assert_eq!(verbs(&o), ["close", "release", "ask", "wait", "drop"]);
    assert!(o.iter().all(|x| x.branch.as_deref() == Some("audit/t1-1")));
}

#[test]
fn test_closed_item_offers_reopen_with_a_reason() {
    let mut row = open("T1");
    row.state = "done".into();
    let o = offers(&row, Kind::Work, &[], None, None);
    assert_eq!(verbs(&o), ["reopen"]);
    assert_eq!(o[0].needs, ["why"]);
}

#[test]
fn test_waiting_item_offers_resume_not_start_or_wait() {
    let wait = crate::stall::Wait {
        on: "item",
        item: 2,
        id: "T2".into(),
        since: "t".into(),
    };
    assert_eq!(
        verbs(&offers(&open("T1"), Kind::Work, &[], Some(&wait), None)),
        ["resume", "close", "ask", "drop"]
    );
}

#[test]
fn test_parked_item_offers_reply_and_a_question_offers_answer() {
    let mut row = open("T1");
    row.held = Some(Held::Ask(Ask::default()));
    let o = offers(&row, Kind::Work, &[], None, None);
    assert_eq!(verbs(&o), ["reply", "close", "wait", "drop"]);
    assert_eq!(find(&o, "reply").needs, ["note"]);
    let mut q = open("Q1");
    q.held = Some(Held::Ask(Ask::default()));
    let o = offers(&q, Kind::Decision, &[], None, None);
    assert_eq!(verbs(&o)[0], "answer");
    assert_eq!(find(&o, "answer").needs, ["decision"]);
    assert!(!verbs(&o).contains(&"close"));
    q.decision = Some("go".into());
    assert!(verbs(&offers(&q, Kind::Decision, &[], None, None)).contains(&"close"));
}

#[test]
fn test_plan_with_open_work_is_offered_close_only_while_held() {
    let plan = open("A1");
    let pending = ["T1".to_string()];
    assert!(!verbs(&offers(&plan, Kind::Audit, &pending, None, None)).contains(&"close"));
    let held = held("A1", "audit/a1-1");
    assert!(verbs(&offers(&held, Kind::Audit, &pending, None, None)).contains(&"close"));
    assert!(verbs(&offers(&plan, Kind::Audit, &[], None, None)).contains(&"close"));
}

fn holding(proposal: i64, shelved: bool) -> Hold {
    Hold { proposal, shelved }
}

#[test]
fn test_a_held_item_is_never_offered_start() {
    let o = offers(&open("T1"), Kind::Work, &[], None, Some(&holding(9, false)));
    assert!(!verbs(&o).contains(&"start"), "{:?}", verbs(&o));
    assert!(!verbs(&o).contains(&"lodge"));
}

#[test]
fn test_a_proposal_offers_the_owner_lodge_explore_shelve_and_drop() {
    let plan = open("A1");
    let o = offers(
        &plan,
        Kind::Audit,
        &[],
        None,
        Some(&holding(plan.rid, false)),
    );
    let v = verbs(&o);
    for verb in ["lodge", "explore", "shelve", "drop"] {
        assert!(v.contains(&verb), "{verb} in {v:?}");
    }
    assert!(!v.contains(&"start") && !v.contains(&"unshelve"), "{v:?}");
    assert_eq!(find(&o, "shelve").needs, ["until"]);
    let shelved = offers(
        &plan,
        Kind::Audit,
        &[],
        None,
        Some(&holding(plan.rid, true)),
    );
    let v = verbs(&shelved);
    assert!(v.contains(&"unshelve") && !v.contains(&"shelve"), "{v:?}");
}

#[test]
fn test_a_held_investigation_offers_explore() {
    let o = offers(
        &open("I2"),
        Kind::Research,
        &[],
        None,
        Some(&holding(9, false)),
    );
    assert!(verbs(&o).contains(&"explore"));
    assert!(!verbs(&o).contains(&"lodge"));
}
