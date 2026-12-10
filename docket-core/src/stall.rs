//! What holds an item, and what stalls a queue for good: items that hold each other in a cycle, and
//! an item held by one that ships in a later release. An edge runs from an open item to what holds
//! it: each dependency not yet satisfied, or, for a plan, each of its open members. A write that
//! would close a cycle is refused with the path it closes.

use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::hash::BuildHasher;

use crate::assignment::{Land, conflict_line};
use crate::member::{Tie, below, children_of};
use crate::queue::release_rank;

/// Every item on a cycle of holds, a self-hold included. An item whose chain only runs into a cycle
/// is not on it.
#[must_use]
pub fn cycles(edges: &BTreeMap<i64, Vec<i64>>) -> BTreeSet<i64> {
    let mut out = BTreeSet::new();
    for &start in edges.keys() {
        let mut seen = BTreeSet::new();
        let mut stack: Vec<i64> = edges[&start].clone();
        while let Some(n) = stack.pop() {
            if n == start {
                out.insert(start);
                break;
            }
            if seen.insert(n)
                && let Some(next) = edges.get(&n)
            {
                stack.extend(next);
            }
        }
    }
    out
}

/// The path of holds from `from` to `to`, both ends included, when there is one. A new hold of `to`
/// on `from` would close a cycle along it, so the write that adds it is refused with this path.
#[must_use]
pub fn path(holds: &BTreeMap<i64, Vec<i64>>, from: i64, to: i64) -> Option<Vec<i64>> {
    let mut back: BTreeMap<i64, i64> = BTreeMap::new();
    let mut todo = VecDeque::from([from]);
    let mut seen = BTreeSet::from([from]);
    while let Some(x) = todo.pop_front() {
        if x == to {
            let mut out = vec![x];
            let mut at = x;
            while let Some(prev) = back.get(&at) {
                out.push(*prev);
                at = *prev;
            }
            out.reverse();
            return Some(out);
        }
        for n in holds.get(&x).into_iter().flatten() {
            if seen.insert(*n) {
                back.insert(*n, x);
                todo.push_back(*n);
            }
        }
    }
    None
}

/// What a dependency points at, as far as satisfying it goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Open,
    /// An open question with its decision recorded.
    Decided,
    Done,
    /// Dropped, with the item that superseded it, if any.
    Dropped(Option<i64>),
}

impl Target {
    #[must_use]
    pub fn of(state: &str, decided: bool, superseded_by: Option<i64>) -> Self {
        match state {
            "done" => Target::Done,
            "dropped" => Target::Dropped(superseded_by),
            _ if decided => Target::Decided,
            _ => Target::Open,
        }
    }
}

/// Where a chain of successors from `on` ends: the item it ends at and how that item stands. A loop
/// of successors ends where it comes back round.
fn settle(on: i64, targets: &BTreeMap<i64, Target>) -> (i64, Option<Target>) {
    let mut at = on;
    let mut seen = BTreeSet::new();
    loop {
        let t = targets.get(&at).copied();
        match t {
            Some(Target::Dropped(Some(next))) if seen.insert(at) && !seen.contains(&next) => {
                at = next;
            }
            _ => return (at, t),
        }
    }
}

/// The item that still holds a dependency on `on`: `on` itself while it is open and undecided, its
/// successor's holder when it was dropped for one, none once it is satisfied.
#[must_use]
pub fn holder(on: i64, targets: &BTreeMap<i64, Target>) -> Option<i64> {
    match settle(on, targets) {
        (at, Some(Target::Open)) => Some(at),
        _ => None,
    }
}

/// A dependency on `on` is satisfied once it is done or a decided question, or dropped without a
/// successor; a dropped item with a successor passes the dependency on to it.
#[must_use]
pub fn satisfied(on: i64, targets: &BTreeMap<i64, Target>) -> bool {
    holder(on, targets).is_none()
}

/// Whether the dependency on `on` was satisfied by a drop that named no successor: nothing was done
/// for it, so a check flags it.
#[must_use]
pub fn abandoned(on: i64, targets: &BTreeMap<i64, Target>) -> bool {
    matches!(settle(on, targets).1, Some(Target::Dropped(_)))
}

/// Whether a dependency on `on` reaches `via`: it is `via`, or a chain of successors runs from it to
/// `via`.
#[must_use]
pub fn passes(on: i64, via: i64, targets: &BTreeMap<i64, Target>) -> bool {
    let mut at = on;
    let mut seen = BTreeSet::new();
    loop {
        if at == via {
            return true;
        }
        match targets.get(&at) {
            Some(Target::Dropped(Some(next))) if seen.insert(at) => at = *next,
            _ => return false,
        }
    }
}

/// The items that still hold an item depending on each of `on`, in that order, each once.
#[must_use]
pub fn holders(on: &[i64], targets: &BTreeMap<i64, Target>) -> Vec<i64> {
    let mut out: Vec<i64> = Vec::new();
    for h in on.iter().filter_map(|d| holder(*d, targets)) {
        if !out.contains(&h) {
            out.push(h);
        }
    }
    out
}

/// What an open item waits on, read from its dependencies alone: the item that holds the oldest of
/// them not yet satisfied, and since when.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wait {
    /// `condition` when what holds it is on the owner's turn and not a question, else `item`.
    pub on: &'static str,
    /// The item that holds it.
    pub item: i64,
    /// That item's id.
    pub id: String,
    /// When the dependency it waits through was made.
    pub since: String,
}

impl Wait {
    /// Whether what holds it is a condition: on the owner's turn and not a question.
    #[must_use]
    pub fn is_condition(&self) -> bool {
        self.on == "condition"
    }
}

/// The wait of an item from its dependencies, each `(on, created_at)`, oldest first: the first not yet
/// satisfied, by the item that holds it. `ids` names the items and `conditions` are those on the
/// owner's turn that are not questions. None when nothing holds it.
#[must_use]
pub fn wait(
    deps: &[(i64, String)],
    targets: &BTreeMap<i64, Target>,
    ids: &BTreeMap<i64, String>,
    conditions: &BTreeSet<i64>,
) -> Option<Wait> {
    deps.iter().find_map(|(on, since)| {
        let h = holder(*on, targets)?;
        Some(Wait {
            on: if conditions.contains(&h) {
                "condition"
            } else {
                "item"
            },
            item: h,
            id: ids.get(&h).cloned().unwrap_or_default(),
            since: since.clone(),
        })
    })
}

/// The holds of each plan: an edge from the plan to every open item it opened, at any depth,
/// through items already closed. `ties` are the opened and related ties, `open` the open items.
#[must_use]
pub fn plan_edges<S: BuildHasher>(
    ties: &[Tie],
    plans: &[i64],
    open: &HashSet<i64, S>,
) -> Vec<(i64, i64)> {
    let mut out = Vec::new();
    let children = children_of(ties);
    for &plan in plans {
        let mut members: Vec<i64> = below(&children, plan)
            .into_iter()
            .filter(|m| open.contains(m))
            .collect();
        members.sort_unstable();
        out.extend(members.into_iter().map(|m| (plan, m)));
    }
    out
}

/// Each hold that runs into a later release, as `(held, holder)`: the held item can never close
/// before the later release's work is done. `rank` is each item's place in the releases.
#[must_use]
pub fn held_later(edges: &BTreeMap<i64, Vec<i64>>, rank: &BTreeMap<i64, usize>) -> Vec<(i64, i64)> {
    let at = |rid: &i64| rank.get(rid).copied().unwrap_or(0);
    let mut out = Vec::new();
    for (from, tos) in edges {
        for to in tos {
            if at(to) > at(from) {
                out.push((*from, *to));
            }
        }
    }
    out
}

/// Whether a hold of an item in `held` by one in `holder` runs into a later release. The backlog
/// ships after every release.
#[must_use]
pub fn runs_later(releases: &[String], held: Option<&str>, holder: Option<&str>) -> bool {
    let rank = |r| release_rank(releases, r).unwrap_or(usize::MAX);
    rank(holder) > rank(held)
}

/// Release order between items: an item held by another ships in the same release or a later one.
pub mod order {
    use std::collections::BTreeMap;

    /// Each `(held, holder)` pair, by item, whose holder ships after the item it holds, once `change`
    /// has moved items to new places. `rank` is each item's place in the releases, the backlog last;
    /// an item with no rank is the first release.
    #[must_use]
    pub fn violations(
        needs: &[(i64, i64)],
        rank: &BTreeMap<i64, usize>,
        change: &BTreeMap<i64, usize>,
    ) -> Vec<(i64, i64)> {
        let at = |rid: &i64| {
            change
                .get(rid)
                .or_else(|| rank.get(rid))
                .copied()
                .unwrap_or(0)
        };
        needs
            .iter()
            .filter(|(held, holder)| at(holder) > at(held))
            .copied()
            .collect()
    }

    /// The violations `change` adds: those out of order after it that were not before it, so
    /// inversions that already stood do not block an unrelated write.
    #[must_use]
    pub fn introduced(
        needs: &[(i64, i64)],
        rank: &BTreeMap<i64, usize>,
        change: &BTreeMap<i64, usize>,
    ) -> Vec<(i64, i64)> {
        let before = violations(needs, rank, &BTreeMap::new());
        violations(needs, rank, change)
            .into_iter()
            .filter(|v| !before.contains(v))
            .collect()
    }

    /// Every move that keeps the order when `rid` goes to place `to`: `rid` itself, and either each
    /// item it holds up, at any depth, moved later with it, or each item holding it moved earlier
    /// with it.
    #[must_use]
    pub fn carry(
        needs: &[(i64, i64)],
        rank: &BTreeMap<i64, usize>,
        rid: i64,
        to: usize,
    ) -> BTreeMap<i64, usize> {
        let mut moved = BTreeMap::from([(rid, to)]);
        let later = to > rank.get(&rid).copied().unwrap_or(0);
        loop {
            let mut grew = false;
            for &(held, holder) in needs {
                let at = |r: &i64| moved.get(r).or_else(|| rank.get(r)).copied().unwrap_or(0);
                let (h, o) = (at(&held), at(&holder));
                if o <= h {
                    continue;
                }
                let (item, place) = if later { (held, o) } else { (holder, h) };
                moved.insert(item, place);
                grew = true;
            }
            if !grew {
                return moved;
            }
        }
    }
}

/// The events that move an item forward. Edits, links, labels and release moves are bookkeeping and
/// leave an item as idle as it was.
const FORWARD: &[&str] = &[
    "opened", "claimed", "released", "waited", "resumed", "asked", "replied", "decided", "closed",
    "dropped", "reopened",
];

/// When an item last moved forward: the latest of its `(kind, epoch seconds)` events that is one of
/// the forward kinds; none when it has none.
#[must_use]
pub fn idle_since(events: &[(&str, i64)]) -> Option<i64> {
    events
        .iter()
        .filter(|(kind, _)| FORWARD.contains(kind))
        .map(|(_, at)| *at)
        .max()
}

/// What the stall lines read: the state of the fleet and of the landing queue at one moment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Input {
    /// Each machine as `(slots, running jobs)`; a claim whose job has reported no end is running.
    pub machines: Vec<(i64, i64)>,
    /// The ready items a lead could dispatch.
    pub ready: usize,
    /// Whether a lead holds the project.
    pub lead: bool,
    /// When the project's newest dispatch was made, in epoch seconds.
    pub last_dispatch: Option<i64>,
    /// Each build waiting to land as `(item id, epoch seconds since its job ended or it was queued)`.
    pub landing: Vec<(String, i64)>,
    /// Whether a gate run is going.
    pub gate_running: bool,
    /// Each open claim with its landing stage; one in the conflict stage is named at once.
    pub conflicts: Vec<(String, Land)>,
    /// The project's recent canary events, empty when no `canary` fact is set.
    pub canary: Vec<CanaryMark>,
}

/// One canary event as the stall rule reads it: a head queued after a landing, or a run's verdict.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CanaryMark {
    pub head: String,
    /// Whether a run ended on the head; a head queued after a landing has none.
    pub verdict: bool,
    /// When it was recorded, in epoch seconds.
    pub at: i64,
}

/// The newest landed head with no canary verdict, and when it landed. A verdict covers it when it
/// names that head, a head landed after it, or a head never recorded as landed (a run started by hand
/// on the branch's head) and came after it. None when no head landed.
#[must_use]
pub fn unverdicted(marks: &[CanaryMark]) -> Option<(&str, i64)> {
    let landed = marks.iter().filter(|m| !m.verdict).max_by_key(|m| m.at)?;
    let earlier = |head: &str| {
        marks
            .iter()
            .any(|m| !m.verdict && m.head == head && m.at < landed.at)
    };
    let later = |head: &str| {
        marks
            .iter()
            .any(|m| !m.verdict && m.head == head && m.at >= landed.at)
    };
    let covered = marks.iter().filter(|m| m.verdict).any(|v| {
        v.head == landed.head || later(&v.head) || (v.at >= landed.at && !earlier(&v.head))
    });
    (!covered).then_some((landed.head.as_str(), landed.at))
}

/// Whether a gate run is going: some build entered the `gating` stage (epoch seconds, in
/// `gating_since`) less than `job_timeout` minutes before `now`. A run that dies leaves its builds
/// gating, so an older stage is no run going.
#[must_use]
pub fn gate_going(now: i64, job_timeout: i64, gating_since: &[i64]) -> bool {
    gating_since.iter().any(|at| (now - at) / 60 < job_timeout)
}

/// Free slots across the machines, each `(slots, running jobs)`.
#[must_use]
pub fn free_slots(machines: &[(i64, i64)]) -> i64 {
    machines.iter().map(|(s, r)| (s - r).max(0)).sum()
}

/// Whether the ready count can change a line: a lead holds the project, a slot is free and the
/// newest dispatch is `after` minutes old at `now`. Otherwise the count is not read.
#[must_use]
pub fn needs_ready(now: i64, after: i64, input: &Input) -> bool {
    input.lead
        && free_slots(&input.machines) > 0
        && input
            .last_dispatch
            .is_some_and(|last| (now - last) / 60 >= after)
}

/// The lines that say work sits idle, once it has for `after` minutes at `now` (epoch seconds): free
/// slots and ready items under a lead that has dispatched nothing, each build in the conflict stage, each build waiting to land while
/// no gate run goes, and the newest landed head while it has no canary verdict.
#[must_use]
pub fn stalls(now: i64, after: i64, input: &Input) -> Vec<String> {
    let mut out = Vec::new();
    let free = free_slots(&input.machines);
    if input.lead
        && free > 0
        && input.ready > 0
        && let Some(last) = input.last_dispatch
    {
        let idle = (now - last) / 60;
        if idle >= after {
            out.push(format!(
                "{free} slots free and {} items ready, no dispatch for {idle} minutes",
                input.ready
            ));
        }
    }
    out.extend(
        input
            .conflicts
            .iter()
            .filter_map(|(id, land)| conflict_line(id, land)),
    );
    if !input.gate_running {
        for (id, since) in &input.landing {
            let waited = (now - since) / 60;
            if waited >= after {
                out.push(format!(
                    "{id} has waited {waited} minutes to land, no gate run going"
                ));
            }
        }
    }
    if let Some((head, at)) = unverdicted(&input.canary) {
        let waited = (now - at) / 60;
        if waited >= after {
            out.push(format!(
                "the head {} landed {waited} minutes ago and has no canary verdict",
                head.chars().take(7).collect::<String>()
            ));
        }
    }
    out
}

#[cfg(test)]
#[path = "tests/stall.rs"]
mod tests;
