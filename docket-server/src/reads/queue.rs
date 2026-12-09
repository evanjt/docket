use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use axum::extract::{Extension, Query, State};
use axum::{Json, http::StatusCode};
use sea_orm::{DatabaseConnection, FromQueryResult};
use serde::Deserialize;
use serde_json::{Value, json};

use docket_core::assignment::{Held, Land, Outcome, Stage};
use docket_core::flow::tally;
use docket_core::item::turn_of;
use docket_core::member::{Edge, Tie, descendants};
use docket_core::pace::epoch;
use docket_core::queue::{Candidate, Filter, Ranked, Role, next as queue};
use docket_core::stall::{Input, gate_going, stalls as stalls_of};
use docket_core::word::{JobEnd, Kind, PRIORITIES};

use crate::auth::Caller;
use crate::reads::public::{
    Failure, failure, internal, item_of, items_where, marks, member_counts, one_of, project_of,
    public, sql, word_of,
};
use crate::store::held_in;
use crate::verbs::graph::{open_dependencies, waits};
use docket_core::word::kind_of_type;

/// The columns the queue and the flow read, for every item of a project, in rid order.
#[derive(FromQueryResult)]
struct Slim {
    rid: i64,
    key: String,
    item_type: String,
    state: String,
    decided: bool,
    complexity: Option<String>,
    release: Option<String>,
    priority: String,
    opened_at: String,
    area_priority: Option<String>,
    area: Option<String>,
}

struct Board {
    items: Vec<Slim>,
    ties: Vec<Tie>,
    /// The open items their dependencies hold.
    waiting: BTreeSet<i64>,
    /// Each item's open assignment: its claim, or the owner's ask.
    held: HashMap<i64, Held>,
}

#[derive(FromQueryResult)]
struct TieRow {
    rid: i64,
    kind: String,
    to_rid: i64,
}

/// Every item of a project and every item-to-item link leaving one.
async fn board(db: &DatabaseConnection, slug: &str) -> Result<Board, Failure> {
    let items = Slim::find_by_statement(sql(
        "SELECT rid, key, type AS item_type, state, decision IS NOT NULL AS decided, complexity, \
         (SELECT r.name FROM releases r WHERE r.id=items.release_id) AS release, priority, opened_at, \
         (SELECT a.priority FROM areas a WHERE a.id=items.area_id) AS area_priority, \
         (SELECT a.name FROM areas a WHERE a.id=items.area_id) AS area \
         FROM items WHERE project=? ORDER BY rid",
        vec![slug.into()],
    ))
    .all(db)
    .await
    .map_err(|e| internal(&e))?;
    let ties = TieRow::find_by_statement(sql(
        "SELECT l.rid, l.kind, l.to_rid FROM links l JOIN items i ON i.rid=l.rid \
         WHERE i.project=? AND l.kind IN ('related', 'origin') AND l.to_rid IS NOT NULL \
         UNION ALL SELECT rid, 'parent', parent_rid FROM items WHERE project=? AND parent_rid IS NOT NULL \
         ORDER BY 1, 2, 3",
        vec![slug.into(), slug.into()],
    ))
    .all(db)
    .await
    .map_err(|e| internal(&e))?
    .into_iter()
    .filter_map(|t| {
        Some(Tie {
            rid: t.rid,
            edge: Edge::parse(&t.kind)?,
            to: t.to_rid,
        })
    })
    .collect();
    let waiting = waits(db, slug)
        .await
        .map_err(|e| internal(&e))?
        .into_keys()
        .collect();
    let held = held_in(db, slug).await.map_err(|e| internal(&e))?;
    Ok(Board {
        items,
        ties,
        waiting,
        held,
    })
}

fn candidate<'a>(row: &'a Slim, board: &Board) -> Candidate<'a> {
    let held = board.held.get(&row.rid);
    let asked = matches!(held, Some(Held::Ask(_)));
    Candidate {
        rid: row.rid,
        key: &row.key,
        kind: kind_of_type(&row.item_type),
        open: row.state == "open",
        turn: turn_of(&row.state, asked),
        claimed: matches!(held, Some(Held::Claim(_))),
        waiting: board.waiting.contains(&row.rid),
        decided: row.decided,
        complexity: row.complexity.as_deref(),
        release: row.release.as_deref(),
        tier: PRIORITIES
            .iter()
            .position(|p| *p == row.priority)
            .unwrap_or(2),
        area_tier: PRIORITIES
            .iter()
            .position(|p| Some(*p) == row.area_priority.as_deref())
            .unwrap_or(2),
        area: row.area.as_deref(),
        opened_at: &row.opened_at,
    }
}

#[derive(Deserialize)]
pub struct NextQuery {
    project: String,
    #[serde(default = "ten")]
    n: usize,
    complexity: Option<String>,
    key: Option<String>,
    /// One item's id, to read its row and role when it is ready.
    id: Option<String>,
    /// Only the items carrying this label; `theme` is the name it had.
    #[serde(alias = "theme")]
    label: Option<String>,
    area: Option<String>,
    /// Only the items changing this repository, by their repo label, else the `checkout` fact.
    repo: Option<String>,
    /// A release name or `current`.
    release: Option<String>,
    under: Option<String>,
    role: Option<String>,
    priority: Option<String>,
    #[serde(default)]
    current_release: bool,
}

fn ten() -> usize {
    10
}

/// The rids under a plan or story at any depth, .
async fn rids_under(
    db: &DatabaseConnection,
    board: &Board,
    slug: &str,
    id: &str,
) -> Result<HashSet<i64>, Failure> {
    let target = item_of(db, slug, id).await?;
    Ok(descendants(&board.ties, target.rid))
}

/// The condition and values keeping the rows of `column` that lie under the plan, story or concept `id`,
/// by the rule `next` applies; empty when no `id` is given.
///
/// # Errors
/// 404 for an unknown `id`.
pub(crate) async fn under_cond(
    db: &DatabaseConnection,
    slug: &str,
    id: Option<&str>,
    column: &str,
) -> Result<(String, Vec<sea_orm::Value>), Failure> {
    let Some(id) = id else {
        return Ok((String::new(), vec![]));
    };
    let board = board(db, slug).await?;
    let mut rids: Vec<i64> = rids_under(db, &board, slug, id)
        .await?
        .into_iter()
        .collect();
    rids.sort_unstable();
    if rids.is_empty() {
        return Ok((" AND FALSE".to_string(), vec![]));
    }
    Ok((
        format!(" AND {column} IN ({})", marks(rids.len())),
        rids.into_iter().map(Into::into).collect(),
    ))
}

/// `docket next`: the queue an agent takes from, most urgent first, narrowed to the roles asked, comma-separated,
/// which rank in the order given within a release.
///
/// # Errors
/// 400 for a choice outside its options, 404 for an unknown project or `under` id.
pub async fn next(
    State(db): State<DatabaseConnection>,
    Query(q): Query<NextQuery>,
) -> Result<Json<Value>, Failure> {
    let (board, picked) = picked(&db, &q).await?;
    Ok(Json(Value::Array(
        shaped(&db, &q.project, &board, picked).await?,
    )))
}

/// The board and the queue's rows for a `next` query, before they are shaped for the reader.
async fn picked(db: &DatabaseConnection, q: &NextQuery) -> Result<(Board, Vec<Ranked>), Failure> {
    let db = db.clone();
    one_of(
        "complexity",
        q.complexity.as_deref(),
        &["high", "medium", "low"],
    )?;
    let mut roles = Vec::new();
    for name in q.role.as_deref().into_iter().flat_map(|r| r.split(',')) {
        one_of("role", Some(name), &Role::NAMES)?;
        roles.extend(Role::parse(name));
    }
    one_of("priority", q.priority.as_deref(), &PRIORITIES)?;
    project_of(&db, &q.project).await?;
    let board = board(&db, &q.project).await?;
    let under = match &q.under {
        Some(id) => Some(rids_under(&db, &board, &q.project, id).await?),
        None => None,
    };
    let key = q.key.as_deref().map(str::to_uppercase);
    let rid = match &q.id {
        Some(id) => Some(item_of(&db, &q.project, id).await?.rid),
        None => None,
    };
    let dependencies = open_dependencies(&db, &q.project)
        .await
        .map_err(|e| internal(&e))?;
    let listed = crate::verbs::releases::listed(&db, &q.project)
        .await
        .map_err(|e| internal(&e))?;
    let release = match q.release.as_deref() {
        Some(given) => docket_core::release::resolve(&listed.all(), given)
            .map_err(|e| failure(StatusCode::BAD_REQUEST, &e.0))?,
        None => None,
    };
    let releases = listed.open;
    let mut labelled = crate::verbs::labels::narrowed(&db, &q.project, q.label.as_deref())
        .await
        .map_err(|e| internal(&e))?;
    if let Some(repo) = q.repo.as_deref() {
        let in_repo = repo_items(&db, &q.project, &board, repo).await?;
        labelled = Some(match labelled {
            Some(l) => l.intersection(&in_repo).copied().collect(),
            None => in_repo,
        });
    }
    let filter = Filter {
        roles: &roles,
        priority: q
            .priority
            .as_deref()
            .and_then(|p| PRIORITIES.iter().position(|x| *x == p)),
        key: key.as_deref(),
        rid,
        under: under.as_ref(),
        complexity: q.complexity.as_deref(),
        labelled: labelled.as_ref(),
        area: q.area.as_deref(),
        release: release.as_deref(),
        releases: &releases,
        current_release_only: q.current_release,
        dependencies: &dependencies,
    };
    let candidates: Vec<Candidate> = board.items.iter().map(|r| candidate(r, &board)).collect();
    let picked = queue(&candidates, &board.ties, &filter, q.n);
    Ok((board, picked))
}

/// The items of the board changing the repository `repo`: by their nearest repo label, else the
/// project's `checkout` fact.
///
/// # Errors
/// 400 for a path outside the project root.
async fn repo_items(
    db: &DatabaseConnection,
    slug: &str,
    board: &Board,
    repo: &str,
) -> Result<HashSet<i64>, Failure> {
    let Some(repo) =
        docket_core::label::repo_path(repo).map_err(|e| failure(StatusCode::BAD_REQUEST, &e.0))?
    else {
        return Err(failure(StatusCode::BAD_REQUEST, "repo names a path"));
    };
    let nearest = crate::verbs::labels::nearest_repos(db, slug)
        .await
        .map_err(|e| internal(&e))?;
    let skills = project_of(db, slug).await?.skills;
    let default = skills["checkout"]
        .as_str()
        .filter(|c| !c.is_empty())
        .or_else(|| docket_core::fact::default_of("checkout"))
        .unwrap_or(".");
    let all: Vec<i64> = board.items.iter().map(|r| r.rid).collect();
    Ok(docket_core::label::in_repo(&all, &nearest, &repo, default))
}

/// The picked rows in queue order, each carrying its effective tier as its priority, the role it is
/// taken in and how many items it unblocks. An audit also carries the runners already used under
/// its plan, with their counts, which the audit's runner is chosen from.
async fn shaped(
    db: &DatabaseConnection,
    slug: &str,
    board: &Board,
    picked: Vec<Ranked>,
) -> Result<Vec<Value>, Failure> {
    let rids: Vec<sea_orm::Value> = picked.iter().map(|r| r.rid.into()).collect();
    let tail = format!("AND rid IN ({})", marks(rids.len()));
    let rows = items_where(db, slug, &tail, rids).await?;
    let by_rid: HashMap<i64, _> = rows.into_iter().map(|r| (r.rid, r)).collect();
    let counts = member_counts(db, slug).await.map_err(|e| internal(&e))?;
    let overlaps = overlaps_of(db, slug, &picked).await?;
    let mut out = Vec::with_capacity(picked.len());
    for ranked in picked {
        let Some(row) = by_rid.get(&ranked.rid) else {
            return Err(failure(
                StatusCode::INTERNAL_SERVER_ERROR,
                &format!("rid {} vanished", ranked.rid),
            ));
        };
        let open = counts.get(&ranked.rid).copied().unwrap_or_default();
        let mut row = public(
            db,
            kind_of_type(&row.item_type),
            row.clone(),
            open,
            Some(ranked.tier),
        )
        .await
        .map_err(|e| internal(&e))?;
        row.insert("role".into(), json!(ranked.role.job()));
        row.insert("unblocks".into(), json!(ranked.unblocks));
        let (by, file) = match overlaps.get(&ranked.rid) {
            Some((by, file)) => (json!(by), json!(file)),
            None => (Value::Null, Value::Null),
        };
        row.insert("overlap_id".into(), by);
        row.insert("overlap_file".into(), file);
        if ranked.role == Role::Audit {
            let runs = runner_counts(db, board, ranked.rid).await?;
            row.insert("audit_runners".into(), json!(runs));
        }
        out.push(Value::Object(row));
    }
    Ok(out)
}

#[derive(FromQueryResult)]
struct Overlap {
    rid: i64,
    id: String,
    path: String,
}

/// For each picked item that cites a file another item with an open claim cites, the first such
/// claimed item and file. The claim covers a build queued to land, which stays claimed until it
/// lands. Empty when the project's `dispatch_overlap` fact is `allow`.
async fn overlaps_of(
    db: &DatabaseConnection,
    slug: &str,
    picked: &[Ranked],
) -> Result<HashMap<i64, (String, String)>, Failure> {
    let skills = docket_core::fact::merged(
        &crate::facts::stored(db, slug).await.map_err(lift)?,
        &crate::facts::owner(db).await.map_err(lift)?,
    );
    let allowed =
        docket_core::fact::effective(&skills, "dispatch_overlap").as_deref() == Some("allow");
    if allowed || picked.is_empty() {
        return Ok(HashMap::new());
    }
    let mut values: Vec<sea_orm::Value> = vec![slug.into()];
    values.extend(picked.iter().map(|r| sea_orm::Value::from(r.rid)));
    let found = Overlap::find_by_statement(sql(
        &format!(
            "SELECT l1.rid, i.key || i.num::text AS id, l1.to_path AS path FROM links l1 \
             JOIN links l2 ON l2.to_path=l1.to_path AND l2.rid<>l1.rid \
              AND l2.kind IN ('cites_file','cites_test') \
             JOIN items i ON i.rid=l2.rid AND i.project=? \
             JOIN assignments a ON a.rid=l2.rid AND a.kind='claim' AND a.ended_at IS NULL \
             WHERE l1.kind IN ('cites_file','cites_test') AND l1.rid IN ({}) \
             ORDER BY l1.rid, a.id, l1.to_path",
            marks(picked.len())
        ),
        values,
    ))
    .all(db)
    .await
    .map_err(|e| internal(&e))?;
    let mut out = HashMap::new();
    for o in found {
        out.entry(o.rid).or_insert((o.id, o.path));
    }
    Ok(out)
}

/// The assignments under a plan, itself included, by the runner that took them.
async fn runner_counts(
    db: &DatabaseConnection,
    board: &Board,
    plan: i64,
) -> Result<BTreeMap<String, usize>, Failure> {
    let mut rids: Vec<i64> = descendants(&board.ties, plan).into_iter().collect();
    rids.push(plan);
    let marks_in = marks(rids.len());
    let rows = RunnerCount::find_by_statement(sql(
        &format!(
            "SELECT runner, COUNT(*) AS n FROM assignments WHERE runner IS NOT NULL \
             AND rid IN ({marks_in}) GROUP BY runner"
        ),
        rids.into_iter().map(Into::into).collect(),
    ))
    .all(db)
    .await
    .map_err(|e| internal(&e))?;
    Ok(rows
        .into_iter()
        .map(|r| (r.runner, usize::try_from(r.n).unwrap_or(0)))
        .collect())
}

#[derive(FromQueryResult)]
struct RunnerCount {
    runner: String,
    n: i64,
}

#[derive(Deserialize)]
pub struct InProject {
    project: String,
}

/// `GET /next/halt`: why the queue should stop being worked, when the project's last ended attempts
/// all failed, else null.
///
/// # Errors
/// 404 for an unknown project.
pub async fn halt(
    State(db): State<DatabaseConnection>,
    Query(q): Query<InProject>,
) -> Result<Json<Value>, Failure> {
    project_of(&db, &q.project).await?;
    let rows = Ended::find_by_statement(sql(
        "SELECT a.outcome FROM assignments a JOIN items i ON i.rid=a.rid \
         WHERE i.project=? AND a.kind='claim' AND a.ended_at IS NOT NULL AND a.outcome IS NOT NULL \
         ORDER BY a.ended_at DESC, a.id DESC LIMIT 3",
        vec![q.project.clone().into()],
    ))
    .all(&db)
    .await
    .map_err(|e| internal(&e))?;
    let outcomes: Vec<Outcome> = rows
        .iter()
        .filter_map(|r| Outcome::parse(&r.outcome))
        .collect();
    Ok(Json(
        json!({ "halt": docket_core::assignment::halt(&outcomes) }),
    ))
}

/// `GET /next/stalls`: the lines that say a free slot and a ready item sit idle under a lead, or a
/// build waits to land with no gate run, for the project's `stall_after` minutes. Empty when none.
///
/// # Errors
/// 404 for an unknown project.
pub async fn stalls(
    State(db): State<DatabaseConnection>,
    Query(q): Query<InProject>,
) -> Result<Json<Value>, Failure> {
    project_of(&db, &q.project).await?;
    Ok(Json(
        json!({ "stalls": stall_lines(&db, &q.project).await? }),
    ))
}

/// The stall lines of a project that exists, as `/next/stalls` and `/status` serve them.
async fn stall_lines(db: &DatabaseConnection, slug: &str) -> Result<Vec<String>, Failure> {
    let db = db.clone();
    let q = InProject {
        project: slug.to_string(),
    };
    let skills = docket_core::fact::merged(
        &crate::facts::stored(&db, &q.project).await.map_err(lift)?,
        &crate::facts::owner(&db).await.map_err(lift)?,
    );
    let after: i64 = docket_core::fact::effective(&skills, "stall_after")
        .and_then(|v| v.parse().ok())
        .filter(|m: &i64| *m > 0)
        .unwrap_or(15);
    let claims = Open::find_by_statement(sql(
        "SELECT i.key || i.num::text AS id, a.machine, a.job, a.job_report, a.job_started_at, \
         a.job_ended_at, a.started_at, a.land FROM assignments a JOIN items i ON i.rid=a.rid \
         WHERE i.project=? AND a.kind='claim' AND a.ended_at IS NULL",
        vec![q.project.clone().into()],
    ))
    .all(&db)
    .await
    .map_err(|e| internal(&e))?;
    let machines = MachineSlots::find_by_statement(sql("SELECT name, slots FROM machines", vec![]))
        .all(&db)
        .await
        .map_err(|e| internal(&e))?;
    let last_dispatch = Newest::find_by_statement(sql(
        "SELECT MAX(a.started_at) AS at FROM assignments a JOIN items i ON i.rid=a.rid \
         WHERE i.project=? AND a.kind='claim' AND a.job IS NOT NULL",
        vec![q.project.clone().into()],
    ))
    .one(&db)
    .await
    .map_err(|e| internal(&e))?
    .and_then(|n| n.at)
    .and_then(|at| epoch(&at));
    let job_timeout: i64 = docket_core::fact::effective(&skills, "job_timeout")
        .and_then(|v| v.parse().ok())
        .filter(|m: &i64| *m > 0)
        .unwrap_or(120);
    let now = i64::try_from(super::board::now_secs()).unwrap_or(0);
    let gating: Vec<i64> = claims
        .iter()
        .filter_map(|c| c.land().filter(|l| l.stage == Stage::Gating))
        .filter_map(|l| epoch(&l.at))
        .collect();
    let gate_running = gate_going(now, job_timeout, &gating);
    let ready = picked(
        &db,
        &NextQuery {
            project: slug.to_string(),
            n: usize::MAX,
            complexity: None,
            key: None,
            id: None,
            label: None,
            area: None,
            repo: None,
            release: None,
            under: None,
            role: None,
            priority: None,
            current_release: false,
        },
    )
    .await?
    .1
    .len();
    let lead = crate::lead::held(&db, slug).await.map_err(lift)?;
    let input = Input {
        machines: machines
            .iter()
            .map(|m| {
                let used = claims
                    .iter()
                    .filter(|c| c.running() && c.machine.as_deref() == Some(m.name.as_str()))
                    .count();
                (m.slots, i64::try_from(used).unwrap_or(0))
            })
            .collect(),
        ready,
        lead: lead.is_some(),
        last_dispatch: last_dispatch.max(lead.as_ref().and_then(|l| epoch(&l.since))),
        landing: claims
            .iter()
            .filter_map(|c| Some((c.id.clone(), c.waiting_since()?)))
            .collect(),
        gate_running,
    };
    Ok(stalls_of(now, after, &input))
}

fn lift(f: crate::verbs::Failure) -> Failure {
    use crate::verbs::Failure as V;
    match f {
        V::NotFound(t) => failure(StatusCode::NOT_FOUND, &t),
        V::Db(e) => internal(&e),
        V::Refused(t) | V::Forbidden(t) | V::Invalid(t) => failure(StatusCode::BAD_REQUEST, &t),
    }
}

#[derive(FromQueryResult)]
struct Open {
    id: String,
    machine: Option<String>,
    job: Option<String>,
    job_report: Option<String>,
    job_ended_at: Option<String>,
    land: Option<Value>,
}

impl Open {
    fn land(&self) -> Option<Land> {
        self.land
            .clone()
            .and_then(|l| serde_json::from_value(l).ok())
    }

    fn job_end(&self) -> JobEnd {
        JobEnd::of_claim(
            self.job.as_deref(),
            self.job_report.as_deref(),
            self.land.is_some(),
        )
    }

    /// Whether a job runs the claim: it has one and it has reported no end.
    fn running(&self) -> bool {
        self.job.is_some() && self.job_end() == JobEnd::Running
    }

    /// When a finished build began waiting to land: its queueing, or the end of its job before it is
    /// queued. None for a claim not waiting, one gating or one that failed its gate.
    fn waiting_since(&self) -> Option<i64> {
        match self.land() {
            Some(l) => (l.stage == Stage::Queued).then(|| epoch(&l.at)).flatten(),
            None => (self.job_end() == JobEnd::Done)
                .then(|| self.job_ended_at.as_deref().and_then(epoch))
                .flatten(),
        }
    }
}

#[derive(FromQueryResult)]
struct MachineSlots {
    name: String,
    slots: i64,
}

#[derive(FromQueryResult)]
struct Newest {
    at: Option<String>,
}

#[derive(FromQueryResult)]
struct Ended {
    outcome: String,
}

/// `docket status --json`: the flow counts over the tickets and over every item by key. The host is
/// the caller's.
///
/// # Errors
/// 404 for an unknown project.
pub async fn status(
    State(db): State<DatabaseConnection>,
    Extension(caller): Extension<Caller>,
    Query(q): Query<InProject>,
) -> Result<Json<Value>, Failure> {
    project_of(&db, &q.project).await?;
    let board = board(&db, &q.project).await?;
    let open = member_counts(&db, &q.project)
        .await
        .map_err(|e| internal(&e))?;
    let words: Vec<(&str, Kind, &str)> = board
        .items
        .iter()
        .map(|r| {
            let kind = kind_of_type(&r.item_type);
            let word = word_of(
                &r.state,
                board.held.get(&r.rid),
                board.waiting.contains(&r.rid),
                kind,
                open.get(&r.rid).copied().unwrap_or_default(),
            );
            (r.key.as_str(), kind, word)
        })
        .collect();
    let (total, by_key) = tally(words);
    Ok(Json(json!({
        "project": q.project,
        "host": caller.host,
        "total": total.values().sum::<u64>(),
        "by_word": total,
        "by_key": by_key,
        "stalls": stall_lines(&db, &q.project).await?,
    })))
}
