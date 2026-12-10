//! The numbers a project is read by: progress, throughput, cycle and lead time, time spent, cost and
//! the forecast of a release. Each is one function over plain rows; a surface prints what they return
//! and works nothing out itself.

// Counts of items and days are far below the widths these casts could lose.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss
)]

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::assignment::{Kind, Outcome};
use crate::clock::stamp;
use crate::fact::Prices;

const DAY: i64 = 86_400;
/// Calendar days the throughput and the forecast read by default.
pub const WINDOW: u32 = 28;
/// Resampled futures the forecast draws.
pub const TRIALS: usize = 1000;
/// Days a resampled future may run before it counts as never finishing.
pub const HORIZON: u32 = 730;

/// One item as the metrics read it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Subject {
    pub id: String,
    /// The status word.
    pub word: String,
    /// The position of its release in the project's order; none is the backlog.
    pub release: Option<usize>,
    pub opened_at: i64,
    /// When it was closed or dropped, for an item that is.
    pub closed_at: Option<i64>,
    /// When its first assignment started.
    pub started_at: Option<i64>,
    /// Whether an agent or a person holds a claim on it now.
    pub claimed: bool,
    /// The row id of its area.
    pub area: Option<i64>,
    /// A kind that holds other items: an area counts the work in it, not it.
    pub holder: bool,
}

impl Subject {
    /// An item as a plan's members are counted: its word and whether it is claimed, no dates.
    #[must_use]
    pub fn member(id: &str, word: &str, claimed: bool) -> Self {
        Subject {
            id: id.to_string(),
            word: word.to_string(),
            release: None,
            opened_at: 0,
            closed_at: None,
            started_at: None,
            claimed,
            area: None,
            holder: false,
        }
    }

    fn done(&self) -> bool {
        self.word == "done"
    }

    fn open(&self) -> bool {
        self.word != "done" && self.word != "dropped"
    }
}

/// How far a set of items is: how many are done, dropped and claimed now, and how many stand under
/// each open status word.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Progress {
    pub done: u64,
    pub dropped: u64,
    /// Every item, dropped ones included.
    pub total: u64,
    /// Every item but the dropped: what a bar is done of.
    #[serde(default)]
    pub counted: u64,
    /// Every item neither done nor dropped.
    #[serde(default)]
    pub remaining: u64,
    /// Items claimed now.
    #[serde(default)]
    pub live: u64,
    #[serde(default)]
    pub open: BTreeMap<String, u64>,
}

impl Progress {
    /// Whether the set holds an item and none of them is open.
    #[must_use]
    pub fn settled(&self) -> bool {
        self.total > 0 && self.done + self.dropped == self.total
    }
}

#[must_use]
pub fn progress(items: &[Subject]) -> Progress {
    let mut out = Progress::default();
    for i in items {
        out.total += 1;
        if i.claimed && i.open() {
            out.live += 1;
        }
        match i.word.as_str() {
            "done" => out.done += 1,
            "dropped" => out.dropped += 1,
            word => *out.open.entry(word.to_string()).or_default() += 1,
        }
    }
    out.counted = out.total - out.dropped;
    out.remaining = out.counted - out.done;
    out
}

/// One area with what it holds: its open items, its done ones and how many of the open are claimed
/// now. Plans and other holders are not counted, nor are dropped items.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AreaProgress {
    pub name: String,
    pub description: Option<String>,
    pub priority: Option<String>,
    pub open: u64,
    pub done: u64,
    #[serde(default)]
    pub live: u64,
}

/// Each area in position order with its counts.
#[must_use]
pub fn area_progress(areas: &crate::area::Listed, items: &[Subject]) -> Vec<AreaProgress> {
    let mut rows: Vec<&(i64, crate::area::Area)> = areas.rows.iter().collect();
    rows.sort_by_key(|(_, a)| a.position);
    rows.into_iter()
        .map(|(id, a)| {
            let mine = || items.iter().filter(|i| i.area == Some(*id) && !i.holder);
            AreaProgress {
                name: a.name.clone(),
                description: a.description.clone(),
                priority: a.priority.clone(),
                open: mine().filter(|i| i.open()).count() as u64,
                done: mine().filter(|i| i.done()).count() as u64,
                live: mine().filter(|i| i.open() && i.claimed).count() as u64,
            }
        })
        .collect()
}

/// Items opened, done and dropped on one calendar day, UTC.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Flow {
    pub date: String,
    pub opened: u64,
    pub closed: u64,
    pub dropped: u64,
}

/// Items opened, done and dropped per calendar day over the `days` ending with the day of `now`,
/// oldest first; a day with none reads zero.
#[must_use]
pub fn daily(items: &[Subject], now: i64, days: u32) -> Vec<Flow> {
    let today = now.div_euclid(DAY);
    let first = today - i64::from(days.max(1)) + 1;
    (first..=today)
        .map(|d| {
            let closed_on = |word: &str| {
                items
                    .iter()
                    .filter(|i| {
                        i.word == word && i.closed_at.is_some_and(|c| c.div_euclid(DAY) == d)
                    })
                    .count() as u64
            };
            Flow {
                date: date_of(d),
                opened: items
                    .iter()
                    .filter(|i| i.opened_at.div_euclid(DAY) == d)
                    .count() as u64,
                closed: closed_on("done"),
                dropped: closed_on("dropped"),
            }
        })
        .collect()
}

/// What `/metrics?scope=project` serves of the whole project: its progress, its days and its areas.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Whole {
    #[serde(default)]
    pub progress: Progress,
    #[serde(default)]
    pub daily: Vec<Flow>,
    #[serde(default)]
    pub areas: Vec<AreaProgress>,
}

/// Items done on one calendar day, UTC.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Day {
    pub date: String,
    pub done: u64,
}

fn date_of(day: i64) -> String {
    stamp(u64::try_from(day.max(0) * DAY).unwrap_or(0))[..10].to_string()
}

/// Items done per calendar day over the `days` ending with the day of `now`, oldest first; a day with
/// none reads zero.
#[must_use]
pub fn throughput(items: &[Subject], now: i64, days: u32) -> Vec<Day> {
    let today = now.div_euclid(DAY);
    let first = today - i64::from(days.max(1)) + 1;
    (first..=today)
        .map(|d| Day {
            date: date_of(d),
            done: items
                .iter()
                .filter(|i| i.done() && i.closed_at.is_some_and(|c| c.div_euclid(DAY) == d))
                .count() as u64,
        })
        .collect()
}

/// A span of seconds over the items counted.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Spread {
    pub n: u64,
    pub median: i64,
    pub mean: i64,
}

fn spread(mut seconds: Vec<i64>) -> Option<Spread> {
    if seconds.is_empty() {
        return None;
    }
    seconds.sort_unstable();
    let n = seconds.len();
    let median = if n % 2 == 1 {
        seconds[n / 2]
    } else {
        (seconds[n / 2 - 1] + seconds[n / 2]) / 2
    };
    Some(Spread {
        n: n as u64,
        median,
        mean: seconds.iter().sum::<i64>() / n as i64,
    })
}

/// First assignment start to done, over the done items that had an assignment.
#[must_use]
pub fn cycle_time(items: &[Subject]) -> Option<Spread> {
    spread(
        items
            .iter()
            .filter(|i| i.done())
            .filter_map(|i| Some(i.closed_at? - i.started_at?))
            .filter(|s| *s >= 0)
            .collect(),
    )
}

/// Opened to closed, over the done items.
#[must_use]
pub fn lead_time(items: &[Subject]) -> Option<Spread> {
    spread(
        items
            .iter()
            .filter(|i| i.done())
            .filter_map(|i| Some(i.closed_at? - i.opened_at))
            .filter(|s| *s >= 0)
            .collect(),
    )
}

/// One assignment as the metrics read it.
#[derive(Clone, Debug, PartialEq)]
pub struct Span {
    pub item: String,
    pub kind: Kind,
    /// The runner of a claim; none is a claim made by hand.
    pub runner: Option<String>,
    pub start: i64,
    /// None is under way now.
    pub end: Option<i64>,
    pub outcome: Option<Outcome>,
    /// When the item was closed, for the time a blocked claim stays blocked.
    pub settled: Option<i64>,
    pub tokens_in: Option<i64>,
    pub tokens_out: Option<i64>,
    pub cost_reported: Option<f64>,
    pub model: Option<String>,
}

/// When each item was first claimed and when it was last closed or dropped, by rid.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Dates {
    /// The start of its earliest claim.
    pub started: HashMap<i64, i64>,
    /// The latest of its closes and drops.
    pub closed: HashMap<i64, i64>,
}

impl Dates {
    /// The dates read from each item's first claim and its latest close or drop, each by rid.
    #[must_use]
    pub fn read(firsts: &[(i64, i64)], closes: &[(i64, i64)]) -> Self {
        let mut dates = Dates::default();
        for &(rid, start) in firsts {
            let at = dates.started.entry(rid).or_insert(start);
            *at = (*at).min(start);
        }
        for &(rid, close) in closes {
            let at = dates.closed.entry(rid).or_insert(close);
            *at = (*at).max(close);
        }
        dates
    }

    /// When an item settled: never while it is open, else at its last close or drop, or at its last
    /// update when none was recorded.
    #[must_use]
    pub fn settled(&self, rid: i64, open: bool, updated: i64) -> Option<i64> {
        (!open).then(|| self.closed.get(&rid).copied().unwrap_or(updated))
    }
}

/// Seconds worked by an agent and by a person, apart from the seconds an item waited on the owner
/// and the seconds it sat blocked after a claim ended on a block.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct TimeSpent {
    pub agent: i64,
    pub person: i64,
    pub waiting_owner: i64,
    pub blocked: i64,
}

#[must_use]
pub fn time_spent(spans: &[Span], now: i64) -> TimeSpent {
    let mut out = TimeSpent::default();
    let mut starts: HashMap<&str, Vec<i64>> = HashMap::new();
    for s in spans {
        starts.entry(s.item.as_str()).or_default().push(s.start);
    }
    for v in starts.values_mut() {
        v.sort_unstable();
    }
    for s in spans {
        let len = (s.end.unwrap_or(now) - s.start).max(0);
        match (s.kind, &s.runner) {
            (Kind::Ask, _) => out.waiting_owner += len,
            (Kind::Claim, Some(_)) => out.agent += len,
            (Kind::Claim, None) => out.person += len,
        }
        if let (Kind::Claim, Some(Outcome::Blocked), Some(end)) = (s.kind, s.outcome, s.end) {
            let item = &starts[s.item.as_str()];
            let next = item.get(item.partition_point(|&t| t < end)).copied();
            out.blocked += (next.or(s.settled).unwrap_or(now) - end).max(0);
        }
    }
    out
}

/// What the agent attempts used: tokens, seconds, the cost the runners reported, and the money the
/// project's `prices` fact puts on their tokens. An attempt whose runner reported no cost adds none
/// to the reported sum; one on a model with no price adds none to the money.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Cost {
    pub tokens_in: i64,
    pub tokens_out: i64,
    pub agent_seconds: i64,
    /// The sum over the attempts that reported one; none when none did.
    pub cost_reported: Option<f64>,
    pub attempts: u64,
    /// Attempts that reported a cost; below `attempts` the sum covers only part of them.
    pub attempts_reported: u64,
    /// Tokens at the `prices` fact's rates, summed over the attempts on a priced model; none when none was.
    pub money: Option<f64>,
    /// Attempts on a priced model; below `attempts` the money covers only part of them.
    pub attempts_priced: u64,
}

#[must_use]
pub fn cost(spans: &[Span], now: i64, prices: &Prices) -> Cost {
    let mut out = Cost::default();
    for s in spans
        .iter()
        .filter(|s| s.kind == Kind::Claim && s.runner.is_some())
    {
        out.attempts += 1;
        out.tokens_in += s.tokens_in.unwrap_or(0);
        out.tokens_out += s.tokens_out.unwrap_or(0);
        out.agent_seconds += (s.end.unwrap_or(now) - s.start).max(0);
        if let Some(c) = s.cost_reported {
            *out.cost_reported.get_or_insert(0.0) += c;
            out.attempts_reported += 1;
        }
        if let Some(&(input, output)) = s.model.as_ref().and_then(|m| prices.get(m)) {
            let tokens = |n: Option<i64>| n.unwrap_or(0) as f64 / 1_000_000.0;
            *out.money.get_or_insert(0.0) +=
                tokens(s.tokens_in) * input + tokens(s.tokens_out) * output;
            out.attempts_priced += 1;
        }
    }
    out
}

/// When a release is expected to be clear.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Forecast {
    /// Items still open up to and including the release.
    pub open: u64,
    /// Mean closes less opens a day over the window.
    pub burn: f64,
    /// False when the burn is not above zero: the set is not shrinking.
    pub converging: bool,
    pub p50: Option<String>,
    pub p85: Option<String>,
    pub target: Option<String>,
    /// The P85 date falls after the target, or the set is not converging; none without a target.
    pub late: Option<bool>,
}

impl Forecast {
    /// The line a person reads: when the release clears, or that it is not converging.
    #[must_use]
    pub fn line(&self) -> String {
        if self.open == 0 {
            return "nothing open".into();
        }
        let dates = match (&self.p50, &self.p85) {
            (Some(p50), Some(p85)) if self.converging => format!("clear by P50 {p50}, P85 {p85}"),
            _ => "not converging: closes do not outrun opens".to_string(),
        };
        let target = match (&self.target, self.late) {
            (Some(t), Some(true)) => format!("; late for the target {t}"),
            (Some(t), Some(false)) => format!("; on course for the target {t}"),
            _ => String::new(),
        };
        format!("{} open, {dates}{target}", self.open)
    }
}

/// The next draw of a splitmix64 stream.
fn next(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// The days to clear `open` items when each day takes a burn drawn with replacement from `burn`; none
/// when it takes longer than the horizon.
fn days_to_clear(open: i64, burn: &[i64], state: &mut u64) -> Option<u32> {
    let mut left = open;
    for day in 1..=HORIZON {
        left -= burn[(next(state) % burn.len() as u64) as usize];
        if left <= 0 {
            return Some(day);
        }
    }
    None
}

/// The forecast of the items up to and including a release (`upto` is its position): open items, the
/// daily burn over the last `days`, and P50 and P85 dates from `TRIALS` seeded resamples of that burn,
/// the same for the same seed. `target` is the release's target date, `YYYY-MM-DD`.
#[must_use]
pub fn forecast(
    items: &[Subject],
    upto: usize,
    now: i64,
    days: u32,
    seed: u64,
    target: Option<&str>,
) -> Forecast {
    let set: Vec<&Subject> = items
        .iter()
        .filter(|i| i.release.is_some_and(|r| r <= upto))
        .collect();
    let open = set.iter().filter(|i| i.open()).count();
    let today = now.div_euclid(DAY);
    let first = today - i64::from(days.max(1)) + 1;
    let burn: Vec<i64> = (first..=today)
        .map(|d| {
            let on = |at: i64| at.div_euclid(DAY) == d;
            let closed = set.iter().filter(|i| i.closed_at.is_some_and(on)).count();
            let opened = set.iter().filter(|i| on(i.opened_at)).count();
            closed as i64 - opened as i64
        })
        .collect();
    let mean = burn.iter().sum::<i64>() as f64 / burn.len() as f64;
    let mut out = Forecast {
        open: open as u64,
        burn: mean,
        converging: open == 0 || mean > 0.0,
        target: target.map(str::to_string),
        ..Forecast::default()
    };
    if open == 0 {
        out.p50 = Some(date_of(today));
        out.p85 = out.p50.clone();
    } else if out.converging {
        let mut state = seed;
        let mut runs: Vec<Option<u32>> = (0..TRIALS)
            .map(|_| days_to_clear(open as i64, &burn, &mut state))
            .collect();
        runs.sort_by_key(|r| r.unwrap_or(u32::MAX));
        let at =
            |p: usize| runs[(TRIALS * p).div_ceil(100) - 1].map(|d| date_of(today + i64::from(d)));
        out.p50 = at(50);
        out.p85 = at(85);
    }
    out.late = target.map(|t| match &out.p85 {
        Some(p) => p.as_str() > t,
        None => true,
    });
    out
}

/// A release not yet shipped, as its row is asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unshipped {
    /// The position of the release in the project's whole order, as `Subject::release` counts it.
    pub position: usize,
    pub name: String,
    pub target: Option<String>,
}

/// One unshipped release as every surface reads it: what is open under each word, what is closed,
/// the items a later release holds up, and the pace its forecast runs on.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ReleaseRow {
    pub name: String,
    pub open: u64,
    pub ready: u64,
    /// Items with a claim whose job runs now.
    pub in_progress: u64,
    /// Items whose claim's job reported DONE, waiting to land.
    #[serde(default)]
    pub to_land: u64,
    /// Items whose claim's job ended with any other report or none.
    #[serde(default)]
    pub job_failed: u64,
    /// Plans with open tickets: not running work themselves.
    pub under_way: u64,
    pub waiting_owner: u64,
    pub blocked: u64,
    /// Items closed as done; dropped ones are not counted.
    pub closed: u64,
    /// Open items of the release that an item of a later release holds.
    pub held_later: u64,
    /// Mean closes less opens a day over the window, the burn the forecast draws from.
    pub pace: f64,
    pub forecast: Forecast,
}

/// One row per unshipped release, in the order they ship. `held` holds the ids of the items a later
/// release holds up; `seed` fixes the forecast draws.
#[must_use]
pub fn release_rows<S: std::hash::BuildHasher>(
    items: &[Subject],
    releases: &[Unshipped],
    held: &HashSet<String, S>,
    now: i64,
    days: u32,
    seed: u64,
) -> Vec<ReleaseRow> {
    releases
        .iter()
        .map(|r| {
            let mine: Vec<&Subject> = items
                .iter()
                .filter(|i| i.release == Some(r.position))
                .collect();
            let words = |w: &[&str]| {
                mine.iter()
                    .filter(|i| i.open() && w.contains(&i.word.as_str()))
                    .count() as u64
            };
            let forecast = forecast(items, r.position, now, days, seed, r.target.as_deref());
            ReleaseRow {
                name: r.name.clone(),
                open: mine.iter().filter(|i| i.open()).count() as u64,
                ready: words(&["ready"]),
                in_progress: words(&["in progress"]),
                to_land: words(&["to land"]),
                job_failed: words(&["job failed"]),
                under_way: words(&["under way"]),
                waiting_owner: words(&["parked", "waiting on owner"]),
                blocked: words(&["blocked"]),
                closed: mine.iter().filter(|i| i.done()).count() as u64,
                held_later: mine
                    .iter()
                    .filter(|i| i.open() && held.contains(&i.id))
                    .count() as u64,
                pace: forecast.burn,
                forecast,
            }
        })
        .collect()
}

/// The width of a cadence bucket.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Hour,
    Day,
}

impl Step {
    /// The step named `hour` or `day`.
    #[must_use]
    pub fn parse(word: &str) -> Option<Step> {
        match word {
            "hour" => Some(Step::Hour),
            "day" => Some(Step::Day),
            _ => None,
        }
    }

    #[must_use]
    pub fn word(self) -> &'static str {
        match self {
            Step::Hour => "hour",
            Step::Day => "day",
        }
    }

    /// Seconds in one bucket.
    #[must_use]
    pub fn seconds(self) -> i64 {
        match self {
            Step::Hour => 3600,
            Step::Day => DAY,
        }
    }

    /// The most buckets one answer holds: 31 days of hours, 366 days.
    #[must_use]
    pub fn most(self) -> u32 {
        match self {
            Step::Hour => 31 * 24,
            Step::Day => 366,
        }
    }
}

/// One item's time as open: from when it was opened to when it settled, none while it is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Life {
    pub opened: i64,
    pub settled: Option<i64>,
}

/// One item's time waiting on other items: from its earliest dependency to when the last item it
/// waits on settled, none while one of them is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wait {
    pub from: i64,
    pub until: Option<i64>,
}

/// A claim or a job as a stretch of time; none for the end is under way now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stretch {
    /// The machine a job ran on.
    pub machine: Option<String>,
    pub start: i64,
    pub end: Option<i64>,
    /// How a claim ended.
    pub outcome: Option<Outcome>,
}

/// What a cadence series is drawn from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Records {
    pub lives: Vec<Life>,
    /// When each close happened.
    pub closes: Vec<i64>,
    /// When each drop happened.
    pub drops: Vec<i64>,
    pub claims: Vec<Stretch>,
    pub jobs: Vec<Stretch>,
    /// Each gate run as its start and end.
    pub gates: Vec<(i64, i64)>,
    /// The items that wait on others. A wait removed before its item settled is not kept, so the
    /// waiting series is a floor for the past and exact for now.
    pub waits: Vec<Wait>,
}

/// The cadence of a project: one entry per bucket in each array, oldest first. A bucket with nothing
/// in it reads 0.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cadence {
    /// Epoch seconds at which the first bucket starts.
    pub start: i64,
    pub step: String,
    pub closed: Vec<u64>,
    pub opened: Vec<u64>,
    pub dropped: Vec<u64>,
    /// Items open when the bucket ends.
    pub open: Vec<u64>,
    /// Items waiting on open items when the bucket ends, from their dependencies. A wait removed
    /// before its item settled is not kept, so this is a floor for the past and exact for now.
    pub waiting: Vec<u64>,
    /// `open` less `claimed` less `waiting`, floored at 0.
    pub ready: Vec<u64>,
    /// Claims held at any moment of the bucket.
    pub claimed: Vec<u64>,
    /// Jobs running at any moment of the bucket.
    pub running: Vec<u64>,
    /// `running` by machine.
    pub running_by_machine: BTreeMap<String, Vec<u64>>,
    pub landed: Vec<u64>,
    /// Claims that ended with the gate sending the build back.
    pub sent_back: Vec<u64>,
    /// Claims that ended failed or in conflict.
    pub failed: Vec<u64>,
    /// Seconds from claim to close, over the landed claims ending in the bucket.
    pub claim_close_p50: Vec<i64>,
    pub claim_close_p90: Vec<i64>,
    /// Seconds a gate run took, over the runs starting in the bucket.
    pub gate_p50: Vec<i64>,
}

/// The value at a rank of the sorted seconds, 0 for none; `per_cent` of 50 is the median.
fn percentile(seconds: &mut [i64], per_cent: usize) -> i64 {
    if seconds.is_empty() {
        return 0;
    }
    seconds.sort_unstable();
    let rank = (seconds.len() * per_cent).div_ceil(100).max(1);
    seconds[rank - 1]
}

/// Per bucket, how many of `spans` (a start and an end, none while under way) are on at the bucket's
/// end.
fn depth<T>(
    n: usize,
    start: i64,
    width: i64,
    spans: &[T],
    of: impl Fn(&T) -> (i64, Option<i64>),
) -> Vec<u64> {
    (0..n)
        .map(|b| {
            let ends = start + (b as i64 + 1) * width;
            spans
                .iter()
                .map(&of)
                .filter(|&(from, until)| from < ends && until.is_none_or(|u| u >= ends))
                .count() as u64
        })
        .collect()
}

/// The cadence over the `buckets` ending with the bucket of `now`.
#[must_use]
pub fn cadence(records: &Records, now: i64, step: Step, buckets: u32) -> Cadence {
    let width = step.seconds();
    let n = buckets.clamp(1, step.most()) as usize;
    let start = (now.div_euclid(width) - n as i64 + 1) * width;
    let at = |t: i64| {
        usize::try_from((t - start).div_euclid(width))
            .ok()
            .filter(|b| *b < n)
    };
    let count = |times: &[i64]| {
        let mut out = vec![0u64; n];
        for b in times.iter().filter_map(|t| at(*t)) {
            out[b] += 1;
        }
        out
    };
    let held = |stretches: &[&Stretch]| {
        let mut out = vec![0u64; n];
        for s in stretches {
            let end = s.end.unwrap_or(now).max(s.start + 1);
            let first = usize::try_from((s.start - start).div_euclid(width)).unwrap_or(0);
            let last = usize::try_from((end - 1 - start).div_euclid(width)).unwrap_or(0);
            for slot in out.iter_mut().take(last + 1).skip(first) {
                *slot += 1;
            }
        }
        out
    };
    let ended_as = |wanted: &[Outcome]| {
        let times: Vec<i64> = records
            .claims
            .iter()
            .filter(|c| c.outcome.is_some_and(|o| wanted.contains(&o)))
            .filter_map(|c| c.end)
            .collect();
        count(&times)
    };
    let mut landed_for = vec![Vec::new(); n];
    for c in &records.claims {
        if let (Some(Outcome::Landed), Some(end)) = (c.outcome, c.end)
            && let Some(b) = at(end)
        {
            landed_for[b].push((end - c.start).max(0));
        }
    }
    let mut gate_for = vec![Vec::new(); n];
    for &(from, to) in &records.gates {
        if let Some(b) = at(from) {
            gate_for[b].push((to - from).max(0));
        }
    }
    let open = depth(n, start, width, &records.lives, |l| (l.opened, l.settled));
    let waiting = depth(n, start, width, &records.waits, |w| (w.from, w.until));
    let claimed = held(&records.claims.iter().collect::<Vec<_>>());
    let ready = (0..n)
        .map(|b| {
            open[b]
                .saturating_sub(claimed[b])
                .saturating_sub(waiting[b])
        })
        .collect();
    let all_jobs: Vec<&Stretch> = records.jobs.iter().collect();
    let mut machines: BTreeMap<String, Vec<u64>> = BTreeMap::new();
    for machine in records
        .jobs
        .iter()
        .map(|j| j.machine.clone().unwrap_or_default())
    {
        machines.entry(machine.clone()).or_insert_with(|| {
            let of: Vec<&Stretch> = records
                .jobs
                .iter()
                .filter(|j| j.machine.clone().unwrap_or_default() == machine)
                .collect();
            held(&of)
        });
    }
    Cadence {
        start,
        step: step.word().to_string(),
        closed: count(&records.closes),
        opened: count(&records.lives.iter().map(|l| l.opened).collect::<Vec<_>>()),
        dropped: count(&records.drops),
        open,
        waiting,
        ready,
        claimed,
        running: held(&all_jobs),
        running_by_machine: machines,
        landed: ended_as(&[Outcome::Landed]),
        sent_back: ended_as(&[Outcome::Gate]),
        failed: ended_as(&[Outcome::Failed, Outcome::Conflict]),
        claim_close_p50: landed_for.iter_mut().map(|v| percentile(v, 50)).collect(),
        claim_close_p90: landed_for.iter_mut().map(|v| percentile(v, 90)).collect(),
        gate_p50: gate_for.iter_mut().map(|v| percentile(v, 50)).collect(),
    }
}

#[cfg(test)]
#[path = "tests/metrics.rs"]
mod tests;
