//! The style sweep: a command run on the work branch's head at most once in an interval, whose
//! findings are kept in one open item. These are the decisions; running the command and writing
//! the item are the client's.

use std::collections::BTreeMap;

use crate::fact;

/// The open sweep item, as far as the decision needs it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Open {
    /// Whether a job holds the item.
    pub claimed: bool,
}

/// What a sweep's verdict does to its item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// No item is open and the sweep failed: one is filed.
    File,
    /// The sweep failed and an item is open: its body is replaced with the newest findings.
    Replace,
    /// The sweep passed and the open item is unclaimed: it is dropped.
    Drop,
    Nothing,
}

/// Whether a sweep is due: none has run, or the last ran `every_hours` or more ago. A clock that
/// reads before the last run is not due.
#[must_use]
pub fn due(last: Option<i64>, now: i64, every_hours: i64) -> bool {
    last.is_none_or(|at| now >= at && now - at >= every_hours.saturating_mul(3600))
}

/// The item's fate after a sweep that `passed` or failed, given the open item if there is one.
#[must_use]
pub fn step(open: Option<Open>, passed: bool) -> Step {
    match (open, passed) {
        (None, false) => Step::File,
        (Some(_), false) => Step::Replace,
        (Some(Open { claimed: false }), true) => Step::Drop,
        (Some(_) | None, true) => Step::Nothing,
    }
}

/// The hours between sweeps: the `sweep_every` fact, or its default.
#[must_use]
pub fn every_hours(skills: &BTreeMap<String, String>) -> i64 {
    fact::effective(skills, "sweep_every")
        .and_then(|v| v.trim().parse().ok())
        .filter(|n| *n > 0)
        .unwrap_or(24)
}

/// The title of the one sweep item of a work branch.
#[must_use]
pub fn title(work: &str) -> String {
    format!("style sweep of {work}")
}

#[cfg(test)]
#[path = "tests/sweep.rs"]
mod tests;
