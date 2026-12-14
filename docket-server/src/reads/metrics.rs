//! `/metrics`: the numbers `docket-core` works out over a release or a plan, served as they come.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;

use axum::Json;
use axum::extract::{Extension, Query, State};
use sea_orm::{ConnectionTrait, DatabaseConnection, FromQueryResult};
use serde::Deserialize;
use serde_json::{Value, json};

use docket_core::assignment::{Kind as Attempt, Outcome};
use docket_core::board::Board;
use docket_core::clock::now as clock_now;
use docket_core::clock::stamp;
use docket_core::metrics::{
    self, Dates, Life, Records, Span, Step, Stretch, Subject, Unshipped, WINDOW, Wait,
};
use docket_core::pace::epoch;
use docket_core::release::{self, Listed, Release};
use docket_core::rows::ItemRow;

use crate::reads::board::{held_later_ids, shared_core_board};
use crate::reads::public::sql;
use crate::reads::rows::project_model;
use crate::reads::shared::Boards;
use crate::verbs::Failure;

/// The seed every forecast is drawn with, so a read repeats until the data moves.
const SEED: u64 = 0x646f_636b_6574;

#[derive(Deserialize)]
pub struct Params {
    project: String,
    scope: Option<String>,
    /// A release name or `current`; the current release when absent.
    release: Option<String>,
    /// The plan, for the plan scope.
    plan: Option<String>,
    days: Option<u32>,
    /// `hour` or `day`, for the cadence scope.
    step: Option<String>,
    /// An area name, for the cadence scope: only the items of that area.
    area: Option<String>,
}

#[derive(FromQueryResult)]
struct Closed {
    rid: i64,
    at: String,
}

#[derive(FromQueryResult)]
struct Attempted {
    rid: i64,
    kind: String,
    runner: Option<String>,
    started_at: String,
    ended_at: Option<String>,
    outcome: Option<String>,
    tokens_in: Option<i64>,
    tokens_out: Option<i64>,
    cost_reported: Option<f64>,
    model: Option<String>,
}

fn at(stamp: &str) -> i64 {
    epoch(stamp).unwrap_or(0)
}

/// Progress, throughput, cycle and lead time, time spent and cost over the items of a release or a
/// plan, and for a release the forecast of its clearing.
///
/// # Errors
/// 400 for a scope or release not offered, 404 for an unknown project or plan.
pub async fn metrics(
    State(db): State<DatabaseConnection>,
    Extension(boards): Extension<Boards>,
    Query(q): Query<Params>,
) -> Result<Json<Value>, Failure> {
    if !matches!(
        q.scope.as_deref(),
        None | Some("release" | "plan" | "releases" | "project" | "cadence")
    ) {
        return Err(Failure::Invalid(
            "scope: choose from release, plan, releases, project, cadence".into(),
        ));
    }
    let model = project_model(&db, &q.project).await?;
    if q.scope.as_deref() == Some("cadence") {
        return cadence(&db, &q).await;
    }
    let board = shared_core_board(&db, &boards, &model).await?;
    let listed = crate::verbs::releases::listed(&db, &q.project).await?;
    let mut order = listed.all();
    order.sort_by_key(|r| r.position);
    let prices = model
        .skills
        .get("prices")
        .and_then(|v| v.as_str())
        .and_then(|v| docket_core::fact::prices_of(v).ok())
        .unwrap_or_default();
    let dates = Dates::read(
        &first_claims(&db, &q.project).await?,
        &closes(&db, &q.project).await?,
    );
    let kept: Vec<&ItemRow> = board.items.iter().filter(|i| i.held_by.is_none()).collect();
    let counted = subjects(&board, &kept, &listed, &order, &dates);
    let now = at(&clock_now());
    let days = q.days.unwrap_or(WINDOW).clamp(1, 366);
    if q.scope.as_deref() == Some("releases") {
        let held = held_later_ids(&db, &q.project, &board).await?;
        return Ok(Json(json!({
            "project": q.project,
            "scope": "releases",
            "releases": metrics::release_rows(&counted, &unshipped(&order), &held, now, days, SEED),
        })));
    }
    let plan = q.scope.as_deref() == Some("plan");
    let whole = q.scope.as_deref() == Some("project");
    let given = q.release.as_deref().unwrap_or(release::CURRENT);
    let name = if whole || plan {
        String::new()
    } else {
        release::resolve(&listed.all(), given)?.unwrap_or_default()
    };
    let mut held: HashSet<i64> = if whole {
        board.items.iter().map(|i| i.rid).collect()
    } else if plan {
        plan_rids(&board, q.plan.as_deref())?
    } else {
        let id = listed.id(&name);
        board
            .items
            .iter()
            .filter(|i| i.release_id == id)
            .map(|i| i.rid)
            .collect()
    };
    held.retain(|rid| board.by_rid(*rid).is_some_and(|i| i.held_by.is_none()));
    let items: Vec<Subject> = kept
        .iter()
        .zip(&counted)
        .filter(|(i, _)| held.contains(&i.rid))
        .map(|(_, s)| s.clone())
        .collect();
    let spans = spans_held(attempts(&db, &q.project).await?, &held, &board, &dates);
    let mut out = json!({
        "project": q.project,
        "scope": q.scope.as_deref().unwrap_or("release"),
        "progress": metrics::progress(&items),
        "throughput": metrics::throughput(&items, now, days),
        "daily": metrics::daily(&items, now, days),
        "cycle_time": metrics::cycle_time(&items),
        "lead_time": metrics::lead_time(&items),
        "time_spent": metrics::time_spent(&spans, now),
        "cost": metrics::cost(&spans, now, &prices),
    });
    if whole {
        let areas = crate::verbs::areas::listed(&db, &q.project).await?;
        out["areas"] = json!(metrics::area_progress(&areas, &items));
    } else if plan {
        out["plan"] = json!(q.plan);
    } else {
        out["release"] = json!(name);
        if let Some(upto) = order.iter().position(|r| r.name == name) {
            let target = order[upto].target_date.as_deref();
            let forecast = metrics::forecast(&counted, upto, now, days, SEED, target);
            out["forecast"] = json!(forecast);
        }
    }
    Ok(Json(out))
}

/// The cadence of the project by hour or day: its own SQL over the rows of the window, with no board.
async fn cadence<C: ConnectionTrait>(db: &C, q: &Params) -> Result<Json<Value>, Failure> {
    let only = Only::read(db, q).await?;
    let step = match q.step.as_deref() {
        None => Step::Day,
        Some(word) => Step::parse(word)
            .ok_or_else(|| Failure::Invalid("step: choose from hour, day".into()))?,
    };
    let days = q.days.unwrap_or(WINDOW).max(1);
    let buckets = match step {
        Step::Hour => days.min(31) * 24,
        Step::Day => days.min(step.most()),
    };
    let now = at(&clock_now());
    let width = step.seconds();
    let first = (now.div_euclid(width) - i64::from(buckets) + 1) * width;
    let from = stamp(u64::try_from(first).unwrap_or(0));
    let slug = &q.project;
    let seq = newest_event(db, slug).await?;
    let key = (
        slug.clone(),
        step.seconds(),
        buckets,
        first,
        only.release,
        only.area,
    );
    if let Some(seq) = seq
        && let Some(kept) = KEPT.lock().map_or(None, |mut m| m.get(&key, seq))
    {
        return Ok(Json(kept));
    }
    let records = Records {
        lives: lives(db, slug, &only).await?,
        closes: window_events(db, slug, "closed", &from, &only).await?,
        drops: window_events(db, slug, "dropped", &from, &only).await?,
        claims: claim_stretches(db, slug, &from, &only).await?,
        jobs: job_stretches(db, slug, &from, &only).await?,
        gates: gate_runs(db, slug, &from, now, &only).await?,
        waits: waits(db, slug, &only).await?,
    };
    let c = metrics::cadence(&records, now, step, buckets);
    let answer = json!({ "project": q.project, "scope": "cadence", "start": c.start,
        "step": c.step, "closed": c.closed, "opened": c.opened, "dropped": c.dropped,
        "open": c.open, "waiting": c.waiting, "ready": c.ready, "claimed": c.claimed, "running": c.running,
        "running_by_machine": c.running_by_machine, "landed": c.landed,
        "sent_back": c.sent_back, "failed": c.failed, "claim_close_p50": c.claim_close_p50,
        "claim_close_p90": c.claim_close_p90, "gate_p50": c.gate_p50 });
    if let Some(seq) = seq
        && let Ok(mut kept) = KEPT.lock()
    {
        kept.put(key, seq, answer.clone());
    }
    Ok(Json(answer))
}

/// The most answers the cadence memo holds.
const KEPT_ENTRIES: usize = 64;

/// A cadence answer is told apart by its project, step width, bucket count, window start, and
/// release and area row ids.
type KeptKey = (String, i64, u32, i64, Option<i64>, Option<i64>);

/// The last answers served, each with the seq of its project's newest event when it was worked out.
/// A read finding the same seq is served the stored answer; the least recently used entry goes
/// first once the memo is full.
#[derive(Default)]
struct Kept {
    entries: Vec<(KeptKey, i64, Value)>,
}

impl Kept {
    /// The stored answer for the key when it was worked out at `seq`, made the most recent.
    fn get(&mut self, key: &KeptKey, seq: i64) -> Option<Value> {
        let at = self.entries.iter().position(|e| &e.0 == key)?;
        let entry = self.entries.remove(at);
        let hit = (entry.1 == seq).then(|| entry.2.clone());
        if hit.is_some() {
            self.entries.push(entry);
        }
        hit
    }

    fn put(&mut self, key: KeptKey, seq: i64, answer: Value) {
        self.entries.retain(|e| e.0 != key);
        if self.entries.len() >= KEPT_ENTRIES {
            self.entries.remove(0);
        }
        self.entries.push((key, seq, answer));
    }
}

static KEPT: std::sync::LazyLock<std::sync::Mutex<Kept>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(Kept::default()));

#[derive(FromQueryResult)]
struct Newest {
    seq: i64,
}

/// The seq of the project's newest event, read off `events_project_at`; `max(seq)` would walk the
/// primary key instead.
async fn newest_event<C: ConnectionTrait>(db: &C, slug: &str) -> Result<Option<i64>, Failure> {
    Ok(Newest::find_by_statement(sql(
        "SELECT seq FROM events WHERE project=? ORDER BY at DESC, seq DESC LIMIT 1",
        vec![slug.into()],
    ))
    .one(db)
    .await?
    .map(|n| n.seq))
}

#[cfg(test)]
mod kept_tests {
    use super::*;

    fn key(n: u32) -> KeptKey {
        (format!("p{n}"), 3600, 24, 0, None, None)
    }

    #[test]
    fn test_kept_serves_only_the_seq_it_was_stored_at() {
        let mut kept = Kept::default();
        kept.put(key(1), 7, json!(1));
        assert_eq!(kept.get(&key(1), 7), Some(json!(1)));
        assert_eq!(kept.get(&key(1), 8), None);
        assert_eq!(kept.get(&key(2), 7), None);
    }

    #[test]
    fn test_kept_drops_the_least_recently_used_past_its_bound() {
        let mut kept = Kept::default();
        for n in 0..64 {
            kept.put(key(n), 1, json!(n));
        }
        assert_eq!(kept.get(&key(0), 1), Some(json!(0)));
        kept.put(key(64), 1, json!(64));
        assert_eq!(kept.entries.len(), 64);
        assert_eq!(kept.get(&key(1), 1), None);
        assert_eq!(kept.get(&key(0), 1), Some(json!(0)));
    }
}

/// The release and the area a cadence read is limited to, by row id. An item belongs to the
/// release and area it holds now, so moving an item moves its history.
#[derive(Clone, Copy)]
struct Only {
    release: Option<i64>,
    area: Option<i64>,
}

impl Only {
    async fn read<C: ConnectionTrait>(db: &C, q: &Params) -> Result<Self, Failure> {
        let release = match q.release.as_deref() {
            None => None,
            Some(given) => {
                let listed = crate::verbs::releases::listed(db, &q.project).await?;
                let name = release::resolve(&listed.all(), given)
                    .map_err(|e| Failure::Invalid(e.0))?
                    .unwrap_or_default();
                Some(
                    listed
                        .id(&name)
                        .ok_or_else(|| Failure::Invalid(format!("release: no release {given}")))?,
                )
            }
        };
        let area = match q.area.as_deref() {
            None => None,
            Some(name) => {
                let listed = crate::verbs::areas::listed(db, &q.project).await?;
                Some(
                    listed
                        .id(name)
                        .ok_or_else(|| Failure::Invalid(format!("area: no area {name}")))?,
                )
            }
        };
        Ok(Only { release, area })
    }

    /// The SQL limiting the items named by `rid` (a column or expression), and its parameters.
    fn clause(&self, item: &str) -> (String, Vec<sea_orm::Value>) {
        let mut text = String::new();
        let mut args = Vec::new();
        if let Some(r) = self.release {
            let _ = write!(text, " AND {item}.release_id=?");
            args.push(r.into());
        }
        if let Some(a) = self.area {
            let _ = write!(text, " AND {item}.area_id=?");
            args.push(a.into());
        }
        (text, args)
    }

    /// The same limit for a table with a `rid` column and no item join.
    fn rids(&self, table: &str) -> (String, Vec<sea_orm::Value>) {
        let (text, args) = self.clause("x");
        if text.is_empty() {
            return (text, args);
        }
        (
            format!(" AND {table}.rid IN (SELECT x.rid FROM items x WHERE x.project=?{text})"),
            args,
        )
    }
}

#[derive(FromQueryResult)]
struct Dated {
    rid: i64,
    opened_at: String,
    open: bool,
    updated_at: String,
}

/// Each item's time as open: opened at `opened_at`, settled at its last close or drop, else at its
/// last update, as `Dates::settled` reads it.
async fn lives<C: ConnectionTrait>(db: &C, slug: &str, only: &Only) -> Result<Vec<Life>, Failure> {
    let dates = Dates::read(&[], &closes(db, slug).await?);
    let (text, mut args) = only.clause("items");
    args.insert(0, slug.into());
    Ok(Dated::find_by_statement(sql(
        &format!("SELECT rid, opened_at, state = 'open' AS open, updated_at FROM items WHERE project=?{text}"),
        args,
    ))
    .all(db)
    .await?
    .into_iter()
    .map(|i| Life {
        opened: at(&i.opened_at),
        settled: dates.settled(i.rid, i.open, at(&i.updated_at)),
    })
    .collect())
}

#[derive(FromQueryResult)]
struct Dependency {
    rid: i64,
    created_at: String,
    on_open: bool,
    on_updated_at: String,
    on_rid: i64,
    open: bool,
    updated_at: String,
}

/// Each item with dependencies as a wait: from its earliest dependency to the latest settle of the
/// items it waits on, none while one is open. The wait ends no later than the waiting item settles.
async fn waits<C: ConnectionTrait>(db: &C, slug: &str, only: &Only) -> Result<Vec<Wait>, Failure> {
    let dates = Dates::read(&[], &closes(db, slug).await?);
    let (text, mut args) = only.clause("w");
    args.insert(0, slug.into());
    let rows = Dependency::find_by_statement(sql(
        &format!("SELECT d.rid, d.created_at, o.state = 'open' AS on_open, o.updated_at AS on_updated_at, \
         d.on_rid, w.state = 'open' AS open, w.updated_at \
         FROM dependencies d JOIN items w ON w.rid=d.rid JOIN items o ON o.rid=d.on_rid \
         WHERE w.project=?{text}"),
        args,
    ))
    .all(db)
    .await?;
    // Per waiting item: its earliest dependency, the latest settle among the awaited items (none
    // once one is open) and its own settle time.
    let mut by_item: BTreeMap<i64, (i64, Option<i64>, Option<i64>)> = BTreeMap::new();
    for d in rows {
        let settled = dates.settled(d.on_rid, d.on_open, at(&d.on_updated_at));
        let own = dates.settled(d.rid, d.open, at(&d.updated_at));
        let created = at(&d.created_at);
        let e = by_item
            .entry(d.rid)
            .or_insert((created, Some(i64::MIN), own));
        e.0 = e.0.min(created);
        e.1 = e.1.zip(settled).map(|(a, b)| a.max(b));
    }
    Ok(by_item
        .into_values()
        .map(|(from, last, own)| Wait {
            from,
            until: match (last, own) {
                (Some(l), Some(o)) => Some(l.min(o)),
                (l, o) => l.or(o),
            },
        })
        .collect())
}

#[derive(FromQueryResult)]
struct Stamped {
    at: String,
}

/// When each event of a kind happened, from the start of the window.
async fn window_events<C: ConnectionTrait>(
    db: &C,
    slug: &str,
    kind: &str,
    from: &str,
    only: &Only,
) -> Result<Vec<i64>, Failure> {
    let (text, rest) = only.rids("events");
    let mut args = vec![slug.into(), kind.into(), from.into()];
    if !text.is_empty() {
        args.push(slug.into());
        args.extend(rest);
    }
    Ok(Stamped::find_by_statement(sql(
        &format!("SELECT at FROM events WHERE project=? AND kind=? AND at>=?{text}"),
        args,
    ))
    .all(db)
    .await?
    .into_iter()
    .map(|e| at(&e.at))
    .collect())
}

#[derive(FromQueryResult)]
struct Claimed {
    machine: Option<String>,
    started_at: String,
    ended_at: Option<String>,
    outcome: Option<String>,
    job_started_at: Option<String>,
    job_ended_at: Option<String>,
}

/// The claims of the project that were held at any time of the window.
async fn claims_of<C: ConnectionTrait>(
    db: &C,
    slug: &str,
    from: &str,
    only: &Only,
) -> Result<Vec<Claimed>, Failure> {
    let (text, rest) = only.clause("i");
    let mut args = vec![slug.into(), from.into()];
    args.extend(rest);
    Ok(Claimed::find_by_statement(sql(
        &format!("SELECT a.machine, a.started_at, a.ended_at, a.outcome, a.job_started_at, a.job_ended_at \
         FROM assignments a JOIN items i ON i.rid=a.rid \
         WHERE i.project=? AND a.kind='claim' AND (a.ended_at IS NULL OR a.ended_at>=?){text}"),
        args,
    ))
    .all(db)
    .await?)
}

async fn claim_stretches<C: ConnectionTrait>(
    db: &C,
    slug: &str,
    from: &str,
    only: &Only,
) -> Result<Vec<Stretch>, Failure> {
    Ok(claims_of(db, slug, from, only)
        .await?
        .into_iter()
        .map(|c| Stretch {
            machine: c.machine,
            start: at(&c.started_at),
            end: c.ended_at.as_deref().map(at),
            outcome: c.outcome.as_deref().and_then(Outcome::parse),
        })
        .collect())
}

/// The job spans of the claims: from the job's start to its end, or to the end of its claim.
async fn job_stretches<C: ConnectionTrait>(
    db: &C,
    slug: &str,
    from: &str,
    only: &Only,
) -> Result<Vec<Stretch>, Failure> {
    Ok(claims_of(db, slug, from, only)
        .await?
        .into_iter()
        .filter_map(|c| {
            let start = at(c.job_started_at.as_deref()?);
            Some(Stretch {
                machine: c.machine,
                start,
                end: c.job_ended_at.or(c.ended_at).as_deref().map(at),
                outcome: None,
            })
        })
        .collect())
}

#[derive(FromQueryResult)]
struct Run {
    at: String,
    until: Option<String>,
}

/// Each gate run as its start and end. A run starts at a batch's first `land_gating` of an item and
/// ends at the item's next close, release, failed or conflicting gate, or later `land_gating`.
async fn gate_runs<C: ConnectionTrait>(
    db: &C,
    slug: &str,
    from: &str,
    now: i64,
    only: &Only,
) -> Result<Vec<(i64, i64)>, Failure> {
    let (text, rest) = only.rids("events");
    let mut args = vec![slug.into(), from.into()];
    if !text.is_empty() {
        args.push(slug.into());
        args.extend(rest);
    }
    Ok(Run::find_by_statement(sql(
        &format!(
            "SELECT at, until FROM (SELECT kind, at, data->>'batch' AS batch, \
                lead(at) OVER w AS until, \
                lag(kind) OVER w AS before, lag(data->>'batch') OVER w AS before_batch \
           FROM events WHERE project=? AND at>=? AND rid IS NOT NULL{text} \
            AND kind IN ('land_gating', 'closed', 'released', 'land_failed', 'land_conflict') \
           WINDOW w AS (PARTITION BY rid ORDER BY at, seq)) g \
         WHERE kind='land_gating' \
           AND NOT (before='land_gating' AND before_batch IS NOT DISTINCT FROM batch)"
        ),
        args,
    ))
    .all(db)
    .await?
    .into_iter()
    .map(|r| (at(&r.at), r.until.as_deref().map_or(now, at)))
    .collect())
}

/// The spans of the held items, each named by its item's id and settled with the item.
fn spans_held(
    spans_of: Vec<(i64, Span)>,
    held: &HashSet<i64>,
    board: &Board,
    dates: &Dates,
) -> Vec<Span> {
    spans_of
        .into_iter()
        .filter(|(rid, _)| held.contains(rid))
        .map(|(rid, s)| {
            let item = board.by_rid(rid);
            Span {
                item: item.map(|i| i.id.clone()).unwrap_or_default(),
                settled: item
                    .and_then(|i| dates.settled(rid, i.state == "open", at(&i.updated_at))),
                ..s
            }
        })
        .collect()
}

/// The rids a plan holds at any depth.
fn plan_rids(board: &Board, plan: Option<&str>) -> Result<HashSet<i64>, Failure> {
    let id = plan.ok_or_else(|| Failure::Invalid("plan: name the plan to read".into()))?;
    let item = board
        .get(id)
        .ok_or_else(|| Failure::NotFound(format!("no item {id}")))?;
    Ok(board.holds(item))
}

/// The releases not yet shipped, with their place in the whole order.
fn unshipped(order: &[Release]) -> Vec<Unshipped> {
    order
        .iter()
        .enumerate()
        .filter(|(_, r)| r.shipped_at.is_none())
        .map(|(position, r)| Unshipped {
            position,
            name: r.name.clone(),
            target: r.target_date.clone(),
        })
        .collect()
}

/// Each of `kept`, the items no proposal holds, as the metrics read it, in the board's order: a held
/// item counts in no progress, pace, forecast or release row.
fn subjects(
    board: &Board,
    kept: &[&ItemRow],
    listed: &Listed,
    order: &[Release],
    dates: &Dates,
) -> Vec<Subject> {
    kept.iter()
        .map(|i| {
            let name = listed.name(i.release_id);
            Subject {
                release: order.iter().position(|r| Some(r.name.as_str()) == name),
                opened_at: at(&i.opened_at),
                closed_at: dates.settled(i.rid, i.state == "open", at(&i.updated_at)),
                started_at: dates.started.get(&i.rid).copied(),
                ..board.subject(i)
            }
        })
        .collect()
}

/// The latest close or drop of each item of the project, by rid.
async fn closes<C: ConnectionTrait>(db: &C, slug: &str) -> Result<Vec<(i64, i64)>, Failure> {
    Ok(Closed::find_by_statement(sql(
        "SELECT rid, MAX(at) AS at FROM events \
         WHERE project=? AND kind IN ('closed', 'dropped') AND rid IS NOT NULL GROUP BY rid",
        vec![slug.into()],
    ))
    .all(db)
    .await?
    .into_iter()
    .map(|c| (c.rid, at(&c.at)))
    .collect())
}

/// The start of the earliest claim of each item of the project that was claimed, by rid.
///
/// # Errors
/// A database failure.
pub async fn first_claims<C: ConnectionTrait>(
    db: &C,
    slug: &str,
) -> Result<Vec<(i64, i64)>, Failure> {
    Ok(Closed::find_by_statement(sql(
        "SELECT a.rid, MIN(a.started_at) AS at FROM assignments a JOIN items i ON i.rid=a.rid \
         WHERE i.project=? AND a.kind='claim' GROUP BY a.rid ORDER BY a.rid",
        vec![slug.into()],
    ))
    .all(db)
    .await?
    .into_iter()
    .map(|c| (c.rid, at(&c.at)))
    .collect())
}

/// Every assignment of the project with its item's rid.
async fn attempts<C: ConnectionTrait>(db: &C, slug: &str) -> Result<Vec<(i64, Span)>, Failure> {
    Ok(Attempted::find_by_statement(sql(
        "SELECT a.rid, a.kind, a.runner, a.started_at, a.ended_at, a.outcome, a.tokens_in, \
         a.tokens_out, a.cost_reported, a.model FROM assignments a JOIN items i ON i.rid=a.rid \
         WHERE i.project=? ORDER BY a.started_at, a.id",
        vec![slug.into()],
    ))
    .all(db)
    .await?
    .into_iter()
    .map(|a| {
        (
            a.rid,
            Span {
                item: String::new(),
                kind: Attempt::parse(&a.kind).unwrap_or(Attempt::Claim),
                runner: a.runner,
                start: at(&a.started_at),
                end: a.ended_at.as_deref().map(at),
                outcome: a.outcome.as_deref().and_then(Outcome::parse),
                settled: None,
                tokens_in: a.tokens_in,
                tokens_out: a.tokens_out,
                cost_reported: a.cost_reported,
                model: a.model,
            },
        )
    })
    .collect())
}
