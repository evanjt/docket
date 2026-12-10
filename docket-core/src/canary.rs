//! A canary run as the server records it: a project event of kind [`KIND`] for each head queued
//! after a landing, and one for each run that ends, with its verdict, wall time and machine.

use serde::{Deserialize, Serialize};

use crate::pace::{duration, epoch};
use crate::stall::CanaryMark;

/// The event kind a canary step writes, on the project with no item.
pub const KIND: &str = "canary";

/// The steps a canary event records: a head queued after a landing, then the run's verdict on it.
pub const STEPS: &[&str] = &["queued", "passed", "failed"];

/// The step a head queued after a landing records.
pub const QUEUED: &str = "queued";

/// One canary event, as the server answers it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub head: String,
    /// One of [`STEPS`].
    pub step: String,
    /// When it was recorded, as a docket stamp.
    pub at: String,
    /// The run's wall time in seconds; none for a queued head.
    #[serde(default)]
    pub wall: Option<i64>,
    /// The head this one replaced in the queue before a run took it.
    #[serde(default)]
    pub replaced: Option<String>,
    /// The machine that ran it or queued it.
    #[serde(default)]
    pub machine: Option<String>,
}

impl Run {
    /// Whether the event is a run's verdict rather than a queued head.
    #[must_use]
    pub fn is_verdict(&self) -> bool {
        self.step != QUEUED
    }

    /// The event as the stall rule reads it; none for a stamp that does not parse.
    #[must_use]
    pub fn mark(&self) -> Option<CanaryMark> {
        Some(CanaryMark {
            head: self.head.clone(),
            verdict: self.is_verdict(),
            at: epoch(&self.at)?,
        })
    }

    /// `passed abc1234 in 9m on host`: the step, its head, the run time and the machine.
    #[must_use]
    pub fn summary(&self) -> String {
        let head: String = self.head.chars().take(7).collect();
        let took = self
            .wall
            .map_or(String::new(), |w| format!(" in {}", duration(w)));
        let on = self
            .machine
            .as_deref()
            .filter(|m| !m.is_empty())
            .map_or(String::new(), |m| format!(" on {m}"));
        format!("{} {head}{took}{on}", self.step)
    }

    /// The summary and how long before `now` (epoch seconds) it was recorded.
    #[must_use]
    pub fn line(&self, now: i64) -> String {
        match epoch(&self.at) {
            Some(at) => format!("{}, {} ago", self.summary(), duration(now - at)),
            None => self.summary(),
        }
    }
}

/// The newest run's verdict among `runs`, whatever their order.
#[must_use]
pub fn last_verdict(runs: &[Run]) -> Option<&Run> {
    runs.iter()
        .filter(|r| r.is_verdict())
        .max_by(|a, b| a.at.cmp(&b.at))
}

/// The budget in minutes: the `suite_budget` fact, none when unset, zero or not a number.
#[must_use]
pub fn budget(skills: &std::collections::BTreeMap<String, String>) -> Option<i64> {
    crate::fact::effective(skills, "suite_budget")
        .and_then(|v| v.trim().parse().ok())
        .filter(|n| *n > 0)
}

/// Whether a passing run of `wall` seconds asks for an item: it is over the budget in minutes and
/// no item is open for it.
#[must_use]
pub fn over_budget(wall: i64, budget: Option<i64>, open: bool) -> bool {
    !open && budget.is_some_and(|m| wall > m.saturating_mul(60))
}

const WEEK: i64 = 7 * 86400;

/// The median canary run time, in seconds, of the last seven days and of the seven days ending four
/// weeks before.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trend {
    pub recent: Option<i64>,
    pub before: Option<i64>,
}

impl Trend {
    /// `suite 11m over the last 7 days, 5m over the 7 days ending 4 weeks ago`.
    #[must_use]
    pub fn line(&self) -> String {
        let show = |s: Option<i64>| s.map_or("unknown".to_string(), duration);
        let lead = if self.recent.is_some() {
            "suite"
        } else {
            "suite run time"
        };
        format!(
            "{lead} {} over the last 7 days, {} over the 7 days ending 4 weeks ago",
            show(self.recent),
            show(self.before)
        )
    }
}

/// The two medians over the passing runs in `runs`, as of `now` (epoch seconds).
#[must_use]
pub fn trend(runs: &[Run], now: i64) -> Trend {
    let walls = |from: i64, to: i64| {
        let mut w: Vec<i64> = runs
            .iter()
            .filter(|r| r.step == "passed")
            .filter_map(|r| Some((epoch(&r.at)?, r.wall?)))
            .filter(|(at, _)| *at > from && *at <= to)
            .map(|(_, w)| w)
            .collect();
        w.sort_unstable();
        match w.len() {
            0 => None,
            n if n % 2 == 1 => Some(w[n / 2]),
            n => Some((w[n / 2 - 1] + w[n / 2]) / 2),
        }
    };
    Trend {
        recent: walls(now - WEEK, now),
        before: walls(now - 5 * WEEK, now - 4 * WEEK),
    }
}

/// The body of the item a run over the budget files: the run time, the budget and the lane
/// timings the canary wrote, when it wrote any.
#[must_use]
pub fn budget_body(head: &str, work: &str, wall: i64, budget: i64, lanes: &str) -> String {
    let lanes = lanes.trim();
    let timings = if lanes.is_empty() {
        String::new()
    } else {
        let indent = lanes
            .lines()
            .map(|l| format!("    {l}"))
            .collect::<Vec<_>>()
            .join("\n");
        format!("\n\nThe canary's lane timings:\n\n{indent}")
    };
    format!(
        "**Evidence.** The canary on {} of {work} passed in {} against a `suite_budget` of {budget} min.{timings}\n\n**Fix.** Bring the suite's run time back under its budget, or raise `suite_budget` where the growth is intended.\n\n**Release.** current: the suite's run time grows in the release that adds to it.",
        head.chars().take(7).collect::<String>(),
        duration(wall)
    )
}

/// The title of the one item a run over the budget files.
#[must_use]
pub fn budget_title(wall: i64, budget: i64) -> String {
    format!(
        "the suite ran {} min on HEAD, over its budget of {budget} min",
        (wall + 59) / 60
    )
}

#[cfg(test)]
#[path = "tests/canary.rs"]
mod tests;
