use std::collections::{HashMap, HashSet};

use crate::member::{Tie, below, children_of};
use crate::proposal::audit_due;
use crate::word::Kind;

/// The stored facts the ready queue filters and orders by; `tier` is the item's own, 0 for critical.
#[derive(Clone, Debug)]
#[allow(clippy::struct_excessive_bools)]
pub struct Candidate<'a> {
    pub rid: i64,
    pub key: &'a str,
    pub kind: Kind,
    pub open: bool,
    pub turn: Option<&'a str>,
    pub claimed: bool,
    pub waiting: bool,
    /// For a question, whether it has its decision; an undecided one is the owner's, never offered.
    pub decided: bool,
    pub complexity: Option<&'a str>,
    /// The release by name; none is the backlog.
    pub release: Option<&'a str>,
    pub tier: usize,
    /// The item's area's priority as a tier, 0 for critical; an area with none reads as normal.
    pub area_tier: usize,
    /// The item's area by name.
    pub area: Option<&'a str>,
    pub opened_at: &'a str,
    /// A proposal the owner has not lodged holds the item, as `proposal::held` reads it: no filter
    /// reaches it.
    pub held: bool,
}

/// The three roles a session takes from the queue with, in the order they rank within a release and
/// priority.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Role {
    /// A plan whose tickets are all closed.
    Audit,
    /// A goal into tickets: a plan with nothing under it yet, an investigation, a decided question.
    Plan,
    /// The tickets and bugs.
    Work,
}

impl Role {
    pub const NAMES: &[&str] = &["plan", "work", "audit"];

    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "plan" => Some(Role::Plan),
            "work" | "build" => Some(Role::Work),
            "audit" => Some(Role::Audit),
            _ => None,
        }
    }

    /// The name a job runs under: a build for the tickets.
    #[must_use]
    pub fn job(self) -> &'static str {
        match self {
            Role::Plan => "plan",
            Role::Work => "build",
            Role::Audit => "audit",
        }
    }
}

/// What `docket next` narrows the queue by.
#[derive(Clone, Debug, Default)]
pub struct Filter<'a> {
    /// The roles to take; empty takes any.
    pub roles: &'a [Role],
    pub priority: Option<usize>,
    pub key: Option<&'a str>,
    /// Only this item, when it is ready.
    pub rid: Option<i64>,
    pub under: Option<&'a HashSet<i64>>,
    pub complexity: Option<&'a str>,
    /// Only the items carrying a label, given or inherited from a plan above them.
    pub labelled: Option<&'a HashSet<i64>>,
    /// Only items in this area, matched ignoring case.
    pub area: Option<&'a str>,
    /// Only items of this release, a name already resolved.
    pub release: Option<&'a str>,
    /// The releases not yet shipped, in the order they ship.
    pub releases: &'a [String],
    /// Keep only items of the current release, the first of `releases`.
    pub current_release_only: bool,
    /// Each wait of one open item on another, as `(item, what it waits on)`; an item that holds
    /// others up ranks by how many it unblocks.
    pub dependencies: &'a [(i64, i64)],
}

/// One row the ready queue offers: the item, its tier, the role it is taken in and how many open
/// items, at any depth, wait on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ranked {
    pub rid: i64,
    pub tier: usize,
    pub role: Role,
    pub unblocks: usize,
}

/// Where an item's release falls among the releases not yet shipped: its position, and the backlog
/// after them all. `None` for a release they do not list, which no queue offers.
#[must_use]
pub fn release_rank(releases: &[String], release: Option<&str>) -> Option<usize> {
    match release {
        None => Some(releases.len()),
        Some(name) => releases.iter().position(|r| r == name),
    }
}

/// Whether an item is in the current release, the first not shipped. A project with no release
/// open reads its backlog as current.
#[must_use]
pub fn in_current(releases: &[String], release: Option<&str>) -> bool {
    release_rank(releases, release) == Some(0)
}

/// Whether a queue holds to the current release: it does unless every release is asked for, one is
/// named, or one item is named by its id.
#[must_use]
pub fn holds_to_current(any_release: bool, release: Option<&str>, rid: Option<i64>) -> bool {
    !any_release && release.is_none() && rid.is_none()
}

/// The role an open item is taken by: the one owner of the rule, which the job's role follows. A
/// plan with children is due for its audit as `proposal::audit_due` says; before that it belongs to
/// no role. A question without its decision belongs to the owner.
fn role_of(c: &Candidate, children: &HashMap<i64, Vec<i64>>, open: &HashSet<i64>) -> Option<Role> {
    match c.kind {
        Kind::Work => Some(Role::Work),
        Kind::Audit => {
            let under = below(children, c.rid);
            let open_members = under.iter().filter(|r| open.contains(r)).count();
            let closed_members = under.len() - open_members;
            if under.is_empty() {
                Some(Role::Plan)
            } else if audit_due(open_members as u64, closed_members as u64, c.held) {
                Some(Role::Audit)
            } else {
                None
            }
        }
        Kind::Decision if !c.decided => None,
        _ => Some(Role::Plan),
    }
}

/// How many open items wait on each item, directly or through others.
fn unblocked(deps: &[(i64, i64)], open: &HashSet<i64>) -> HashMap<i64, usize> {
    let mut waiters: HashMap<i64, Vec<i64>> = HashMap::new();
    for (rid, on) in deps
        .iter()
        .filter(|(r, o)| open.contains(r) && open.contains(o))
    {
        waiters.entry(*on).or_default().push(*rid);
    }
    let mut out = HashMap::new();
    for &root in waiters.keys() {
        let (mut seen, mut todo) = (HashSet::new(), vec![root]);
        while let Some(x) = todo.pop() {
            for &w in waiters.get(&x).into_iter().flatten() {
                if w != root && seen.insert(w) {
                    todo.push(w);
                }
            }
        }
        out.insert(root, seen.len());
    }
    out
}

fn takeable(
    c: &Candidate,
    f: &Filter,
    children: &HashMap<i64, Vec<i64>>,
    open: &HashSet<i64>,
) -> bool {
    c.open
        && !c.held
        && c.turn == Some("agent")
        && !c.claimed
        && !c.waiting
        && !c.kind.is_retired_plan()
        && role_of(c, children, open).is_some_and(|r| f.roles.is_empty() || f.roles.contains(&r))
        && f.under.is_none_or(|u| u.contains(&c.rid))
        && f.complexity.is_none_or(|x| c.complexity == Some(x))
        && f.key.is_none_or(|k| c.key == k)
        && f.rid.is_none_or(|r| c.rid == r)
        && release_rank(f.releases, c.release).is_some()
        && (!f.current_release_only || in_current(f.releases, c.release))
        && f.release.is_none_or(|r| c.release == Some(r))
        && f.labelled.is_none_or(|l| l.contains(&c.rid))
        && f.area
            .is_none_or(|a| c.area.is_some_and(|mine| mine.eq_ignore_ascii_case(a)))
}

/// The queue an agent takes from: the earliest release first, then the most urgent, then the item
/// whose area is more important (which never lifts the item's own priority), then the role
/// (audit, plan, build), then the item that unblocks the most, then the oldest.
#[must_use]
pub fn next(items: &[Candidate], ties: &[Tie], filter: &Filter, limit: usize) -> Vec<Ranked> {
    let open: HashSet<i64> = items.iter().filter(|c| c.open).map(|c| c.rid).collect();
    let unblocks = unblocked(filter.dependencies, &open);
    let children = children_of(ties);
    let mut rows: Vec<Ranked> = items
        .iter()
        .filter(|c| takeable(c, filter, &children, &open))
        .filter(|c| filter.priority.is_none_or(|p| c.tier <= p))
        .filter_map(|c| {
            Some(Ranked {
                rid: c.rid,
                tier: c.tier,
                role: role_of(c, &children, &open)?,
                unblocks: unblocks.get(&c.rid).copied().unwrap_or(0),
            })
        })
        .collect();
    let by_rid: HashMap<i64, &Candidate> = items.iter().map(|c| (c.rid, c)).collect();
    rows.sort_by_key(|r| {
        let c = by_rid[&r.rid];
        (
            release_rank(filter.releases, c.release),
            r.tier,
            c.area_tier,
            r.role,
            std::cmp::Reverse(r.unblocks),
            c.opened_at,
            r.rid,
        )
    });
    rows.truncate(limit);
    rows
}

/// The needs an ask can name, in the order the owner's queue groups them: a device or thing in
/// hand, an account or store, an action from the owner's machine, a judgement.
pub const NEEDS: &[&str] = &["hold", "access", "act", "judge"];

/// The open asks the owner's queue holds when the project sets no `owner_limit`.
pub const OWNER_LIMIT: usize = 20;

/// The stored facts the owner's queue orders by. `derived` marks a decision an agent derived and the
/// owner has not yet confirmed or overturned; `need` is the one its ask named.
#[derive(Clone, Debug)]
pub struct OwnerRow<'a> {
    pub rid: i64,
    pub key: &'a str,
    pub kind: Kind,
    pub waiting: bool,
    pub derived: bool,
    pub need: Option<&'a str>,
    pub area: Option<&'a str>,
    pub release: Option<&'a str>,
    pub tier: usize,
    pub asked_at: &'a str,
}

/// What `docket todo` narrows the owner's queue by.
#[derive(Clone, Debug, Default)]
pub struct OwnerFilter<'a> {
    pub priority: Option<usize>,
    pub key: Option<&'a str>,
    /// Only the items carrying a label, given or inherited from a plan above them.
    pub labelled: Option<&'a HashSet<i64>>,
    /// Only items in this area, matched ignoring case.
    pub area: Option<&'a str>,
    pub releases: &'a [String],
    pub limit: Option<usize>,
}

impl<'a> OwnerFilter<'a> {
    #[must_use]
    pub fn of(releases: &'a [String]) -> Self {
        OwnerFilter {
            releases,
            ..Self::default()
        }
    }
}

/// The owner's queue: each row's rid and group, and how many items wait on something first.
#[derive(Clone, Debug, Default)]
pub struct OwnerQueue {
    pub rows: Vec<(i64, &'static str)>,
    pub waiting: usize,
}

fn group_of(r: &OwnerRow) -> (usize, &'static str) {
    if r.derived {
        return (0, "derived");
    }
    if r.kind == Kind::Decision {
        return (1, "question");
    }
    match NEEDS.iter().position(|n| Some(*n) == r.need) {
        Some(i) => (2 + i, NEEDS[i]),
        None => (2 + NEEDS.len(), "other"),
    }
}

/// The queue the owner works from: derived answers to confirm, then questions, then asks by need;
/// within a group the earliest release, the most urgent, the oldest. Items waiting on something
/// else are left out and counted.
#[must_use]
pub fn owner_queue(items: &[OwnerRow], filter: &OwnerFilter) -> OwnerQueue {
    let mut rows: Vec<&OwnerRow> = items
        .iter()
        .filter(|r| filter.priority.is_none_or(|p| r.tier <= p))
        .filter(|r| filter.key.is_none_or(|k| r.key == k))
        .filter(|r| filter.labelled.is_none_or(|l| l.contains(&r.rid)))
        .filter(|r| {
            filter
                .area
                .is_none_or(|a| r.area.is_some_and(|mine| mine.eq_ignore_ascii_case(a)))
        })
        .collect();
    let waiting = rows.iter().filter(|r| r.waiting && !r.derived).count();
    rows.retain(|r| r.derived || !r.waiting);
    rows.sort_by_key(|r| {
        (
            group_of(r).0,
            release_rank(filter.releases, r.release).unwrap_or(usize::MAX),
            r.tier,
            r.asked_at,
            r.rid,
        )
    });
    OwnerQueue {
        rows: rows
            .into_iter()
            .take(filter.limit.unwrap_or(usize::MAX))
            .map(|r| (r.rid, group_of(r).1))
            .collect(),
        waiting,
    }
}

/// Why an ask or an undecided question is refused: the owner already holds `limit` open asks.
#[must_use]
pub fn owner_limit_refusal(open: usize, limit: usize) -> Option<String> {
    (open >= limit).then(|| {
        format!(
            "The owner already holds {open} open asks, the owner_limit of {limit}. Derive it from a \
             recorded decision (docket answer --derived) or depend on an ask already open."
        )
    })
}

#[cfg(test)]
#[path = "tests/queue.rs"]
mod tests;
