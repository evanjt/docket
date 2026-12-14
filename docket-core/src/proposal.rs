//! The one rule that says whether a proposal holds an item away from every agent. A proposal is a
//! plan the owner has not lodged: it and everything under it, at any depth, is held, so no queue
//! offers it, no claim takes it and no audit falls due on it. An investigation the owner explored
//! is the one exception: it is worked while what it files stays held.

use std::collections::{HashMap, HashSet};
use std::hash::BuildHasher;

use serde::{Deserialize, Serialize};

use crate::member::{Tie, climb, parents};

/// A plan filed as a proposal: shelved until a date or a condition, lodged once the owner releases
/// its tree into a release.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proposal {
    pub rid: i64,
    pub shelved_until: Option<String>,
    pub lodged_at: Option<String>,
}

/// The proposal that holds an item, and whether the owner has shelved it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hold {
    pub proposal: i64,
    pub shelved: bool,
}

/// The hold on an item: the item itself when it is a proposal not lodged, else the nearest
/// proposal above it along the parent edges when that one is not lodged. An item under a lodged
/// proposal is not held, nor is anything under a plan that was never proposed, nor an explored
/// investigation. A closed item reads its state before its hold, so the caller asks only of open
/// ones.
#[must_use]
pub fn held<S: BuildHasher, T: BuildHasher>(
    rid: i64,
    ties: &[Tie],
    proposals: &HashMap<i64, Proposal, S>,
    explored: &HashSet<i64, T>,
) -> Option<Hold> {
    if proposals.is_empty() {
        return None;
    }
    hold_of(rid, &parents(ties), proposals, explored)
}

/// The hold on each of `rids` that one holds, as [`held`] reads it, the parent edges read once for
/// all of them: the form a whole board is read with.
#[must_use]
pub fn holds<S: BuildHasher, T: BuildHasher>(
    rids: impl IntoIterator<Item = i64>,
    ties: &[Tie],
    proposals: &HashMap<i64, Proposal, S>,
    explored: &HashSet<i64, T>,
) -> HashMap<i64, Hold> {
    if !holds_any(proposals) {
        return HashMap::new();
    }
    let up = parents(ties);
    rids.into_iter()
        .filter_map(|rid| Some((rid, hold_of(rid, &up, proposals, explored)?)))
        .collect()
}

/// Whether any of the proposals holds anything: one is not lodged. A reader with none skips the
/// walk, and the reads it would need.
#[must_use]
pub fn holds_any<S: BuildHasher>(proposals: &HashMap<i64, Proposal, S>) -> bool {
    proposals.values().any(|p| p.lodged_at.is_none())
}

/// The rule [`held`] and [`holds`] share, over the parents' map.
fn hold_of<S: BuildHasher, T: BuildHasher, U: BuildHasher>(
    rid: i64,
    up: &HashMap<i64, i64, U>,
    proposals: &HashMap<i64, Proposal, S>,
    explored: &HashSet<i64, T>,
) -> Option<Hold> {
    if explored.contains(&rid) {
        return None;
    }
    std::iter::once(rid)
        .chain(climb(up, rid))
        .find_map(|at| proposals.get(&at))
        .filter(|p| p.lodged_at.is_none())
        .map(|p| Hold {
            proposal: p.rid,
            shelved: p.shelved_until.is_some(),
        })
}

/// Whether a plan is due for its audit: it holds something, nothing it holds at any depth is open,
/// and no proposal holds it. The one audit-due rule the queue, the word and the board read.
#[must_use]
pub fn audit_due(open_members: u64, closed_members: u64, held: bool) -> bool {
    !held && open_members == 0 && closed_members > 0
}

/// How far a proposal has come, derived from what hangs under it and never stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Stage {
    Sketch,
    Drafted,
    Exploring,
    Explored,
    Shelved,
}

impl Stage {
    /// The name the owner filters by.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Sketch => "sketch",
            Self::Drafted => "drafted",
            Self::Exploring => "exploring",
            Self::Explored => "explored",
            Self::Shelved => "shelved",
        }
    }
}

/// What a proposal holds, as its stage reads it: the items under it at any depth, whether it is
/// anchored, the explored investigations under it open and closed, and whether it is shelved.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Shape {
    pub members: u64,
    pub anchored: bool,
    pub explored_open: u64,
    pub explored_closed: u64,
    pub shelved: bool,
}

/// The stage of a proposal: shelved first, then exploring while an explored investigation is
/// open, explored once every one is closed, sketch while nothing is under it and nothing anchored,
/// else drafted.
#[must_use]
pub const fn stage(s: &Shape) -> Stage {
    if s.shelved {
        Stage::Shelved
    } else if s.explored_open > 0 {
        Stage::Exploring
    } else if s.explored_closed > 0 {
        Stage::Explored
    } else if s.members == 0 && !s.anchored {
        Stage::Sketch
    } else {
        Stage::Drafted
    }
}

/// Why a held item is refused a claim: the proposal that holds it and the verbs that release it.
#[must_use]
pub fn refusal(item: &str, proposal: &str) -> String {
    format!(
        "{item} is held by proposal {proposal}, which the owner has not lodged: docket lodge \
         {proposal}, or docket explore for one of its investigations."
    )
}

#[cfg(test)]
#[path = "tests/proposal.rs"]
mod tests;
