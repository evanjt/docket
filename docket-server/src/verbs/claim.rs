//! `start`, `release`, `close`, `drop` and `reopen`: the claim and the end of an item.

use axum::Json;
use axum::extract::{Extension, State};
use sea_orm::{ConnectionTrait, DatabaseConnection};
use serde_json::{Map, Value as Json_, json};

use docket_core::api::{
    CloseRequest, Closed, DropRequest, Dropped, JobReportRequest, Moved, ReleaseRequest,
    ReopenRequest, Share, StartRequest, Started,
};
use docket_core::area;
use docket_core::assignment::{OUTCOMES, past_failure_limit};
use docket_core::item::{Field, Item};
use docket_core::rules;
use docket_core::text::gates_result;
use docket_core::word::Kind;

use crate::auth::Caller;
use crate::store::scalar;
use crate::verbs::areas;
use crate::verbs::fields::refuse_child_area;
use crate::verbs::graph::{
    Order, hold_waiters, live_overlaps, open_under, refuse_reopen_cycle, refuse_successor,
    release_list, release_waiters, wait_of,
};
use crate::verbs::proposals;
use crate::verbs::releases::{name_of, release_id};
use crate::verbs::view::{brief, item_view};
use crate::verbs::{Call, Committed, Failure, ROLES, RUNNERS, choice, given};

/// The runner and model a close or release names, for the data it writes.
fn run_facts(runner: Option<&str>, model: Option<&str>) -> Map<String, Json_> {
    let mut data = Map::new();
    if let Some(r) = given(runner) {
        data.insert("runner".into(), json!(r));
    }
    if let Some(m) = given(model) {
        data.insert("model".into(), json!(m));
    }
    data
}

fn data_or_none(data: Map<String, Json_>) -> Option<Json_> {
    if data.is_empty() {
        None
    } else {
        Some(Json_::Object(data))
    }
}

/// Claim an item on a branch.
///
/// # Errors
/// 409 when the rules refuse the claim, or the item is of a kind kept to read.
pub async fn start(
    State(db): State<DatabaseConnection>,
    Extension(caller): Extension<Caller>,
    Json(req): Json<StartRequest>,
) -> Result<Json<Started>, Failure> {
    choice("runner", req.runner.as_deref(), RUNNERS)?;
    choice("role", req.role.as_deref(), ROLES)?;
    let mut call = Call::begin(&db, &caller, &req.common).await?;
    let r = call.item(&req.id).await?;
    if given(req.job.as_deref()).is_some() && given(req.runner.as_deref()).is_none() {
        return Err(Failure::Refused(format!(
            "a job is named in its runner: docket start {} --runner codex --job {}",
            r.id,
            req.job.unwrap_or_default()
        )));
    }
    let wait = wait_of(&call.tx.conn, r.rid).await?;
    let held_by = proposals::held_by(&call.tx.conn, &call.slug, r.rid).await?;
    rules::start(&r, &call.ctx, wait.as_ref(), held_by.as_deref())?;
    let kind = r.item_type.kind();
    if kind == Kind::Audit && r.claim().is_none() {
        let open: Vec<String> = open_under(&call.tx.conn, &call.slug, r.rid)
            .await?
            .into_iter()
            .map(|x| x.id)
            .collect();
        if !open.is_empty() {
            return Err(rules::open_under_plan(
                &r,
                &open,
                "It is audited once nothing under it is open.",
            )
            .into());
        }
    }
    if kind.is_retired_plan() {
        return Err(Failure::Refused(format!(
            "{} is a {} and kept to read: plans group the work now, and its tickets are claimed one by one.",
            r.id,
            kind.as_str()
        )));
    }
    let mut data = Map::new();
    for (name, value) in [
        ("role", &req.role),
        ("effort", &req.effort),
        ("job", &req.job),
        ("machine", &req.on),
    ] {
        if let Some(v) = given(value.as_deref()) {
            data.insert(name.into(), json!(v));
        }
    }
    data.extend(run_facts(req.runner.as_deref(), req.model.as_deref()));
    call.tx.update(r.rid, &[]).await?;
    call.tx
        .event(
            &call.slug,
            Some(r.rid),
            "claimed",
            None,
            Some(call.branch()),
            data_or_none(data).as_ref(),
        )
        .await?;
    let row = call.tx.fresh(r.rid).await?;
    let done = call.commit().await?;
    Ok(Json(started(&done, &row).await?))
}

async fn started(call: &Committed, row: &Item) -> Result<Started, Failure> {
    let c = &call.db;
    let shares = live_overlaps(c, &call.slug, row)
        .await?
        .into_iter()
        .map(|(holder, paths)| {
            let claim = holder.claim().cloned().unwrap_or_default();
            Share {
                holder: holder.id,
                branch: claim.branch,
                host: claim.host,
                paths,
            }
        })
        .collect();
    let others = crate::verbs::labels::grouped_with(c, &call.slug, row.rid).await?;
    let group_others = crate::store::column(
        c,
        "SELECT id FROM items WHERE rid = ANY(?) AND state='open' ORDER BY rid",
        vec![others.into()],
    )
    .await?;
    Ok(Started {
        item: item_view(c, row).await?,
        kind: row.item_type.kind().as_str().to_string(),
        shares,
        worktree_hint: call.project.worktree_hint.clone(),
        group_others,
    })
}

/// Give a claim back.
///
/// # Errors
/// 409 when the item is not claimed, or held by another branch, or the release names no outcome.
pub async fn release(
    State(db): State<DatabaseConnection>,
    Extension(caller): Extension<Caller>,
    Json(req): Json<ReleaseRequest>,
) -> Result<Json<Moved>, Failure> {
    choice("outcome", req.outcome.as_deref(), OUTCOMES)?;
    let mut call = Call::begin(&db, &caller, &req.common).await?;
    let r = call.item(&req.id).await?;
    rules::release(&r, &call.ctx)?;
    let Some(outcome) = given(req.outcome.as_deref()) else {
        return Err(Failure::Refused(format!(
            "an unclaim names its outcome: one of {}",
            OUTCOMES.join(", ")
        )));
    };
    let row = call.tx.update(r.rid, &[]).await?;
    let mut data = run_facts(req.runner.as_deref(), req.model.as_deref());
    data.insert("outcome".into(), json!(outcome));
    if req.bounce {
        data.insert("bounce".into(), json!(true));
    }
    if let Some(rebase) = given(req.rebase.as_deref()) {
        data.insert("rebase".into(), json!(rebase));
    }
    call.tx
        .event(
            &call.slug,
            Some(row.rid),
            "released",
            given(req.note.as_deref()),
            Some(call.branch()),
            data_or_none(data).as_ref(),
        )
        .await?;
    assign_past_failure_limit(&mut call, row.rid).await?;
    let row = call.tx.fresh(row.rid).await?;
    let done = call.commit().await?;
    let item = item_view(&done.db, &row).await?;
    Ok(Json(Moved { item }))
}

/// Hands the item to the owner when the attempt just ended failed or sent back by the gate, and the
/// item has now ended that way the project's `failure_limit` or `sendback_limit` times. The two are
/// counted apart, and only an attempt that reached a job counts: one released before any job
/// reported anything ended for a reason outside the item. It goes past the owner's limit on open
/// asks: the owner is the only one left who can move it.
pub(crate) async fn assign_past_failure_limit(call: &mut Call, rid: i64) -> Result<(), Failure> {
    const REACHED_A_JOB: &str = "(job_started_at IS NOT NULL OR job_ended_at IS NOT NULL OR job_exit IS NOT NULL \
         OR tokens_in IS NOT NULL OR tokens_out IS NOT NULL OR cost_reported IS NOT NULL)";
    let conn = &call.tx.conn;
    let last: Option<String> = scalar(
        conn,
        &format!(
            "SELECT COALESCE(CASE WHEN {REACHED_A_JOB} THEN outcome END, '') FROM assignments \
             WHERE rid=? AND kind='claim' AND ended_at IS NOT NULL ORDER BY id DESC LIMIT 1"
        ),
        vec![rid.into()],
    )
    .await?;
    let (outcome, fact, default, why) = match last.as_deref() {
        Some("failed") => (
            "failed",
            "failure_limit",
            docket_core::assignment::FAILURE_LIMIT,
            "attempts failed",
        ),
        Some("gate") => (
            "gate",
            "sendback_limit",
            docket_core::assignment::SENDBACK_LIMIT,
            "builds sent back by the gate",
        ),
        _ => return Ok(()),
    };
    let count: Option<i64> = scalar(
        conn,
        &format!("SELECT COUNT(*) FROM assignments WHERE rid=? AND kind='claim' AND outcome=? AND {REACHED_A_JOB}"),
        vec![rid.into(), outcome.into()],
    )
    .await?;
    let count = usize::try_from(count.unwrap_or(0)).unwrap_or(0);
    let skills = crate::facts::stored(conn, &call.slug).await?;
    let owner = crate::facts::owner(conn).await?;
    let limit = docket_core::fact::layered(&skills, &owner, fact)
        .and_then(|(v, _)| v.parse().ok())
        .unwrap_or(default);
    if !past_failure_limit(count, limit) {
        return Ok(());
    }
    let note = format!("{count} {why}: it needs the owner to look at why");
    call.tx.update(rid, &[]).await?;
    call.tx
        .event(&call.slug, Some(rid), "asked", Some(&note), None, None)
        .await?;
    Ok(())
}

/// The job's own records kept on the open claim: its times and exit in the event, its tokens and
/// reported cost on the attempt's row.
///
/// # Errors
/// 409 when the item is not claimed.
pub async fn job_report(
    State(db): State<DatabaseConnection>,
    Extension(caller): Extension<Caller>,
    Json(req): Json<JobReportRequest>,
) -> Result<Json<Moved>, Failure> {
    let call = Call::begin(&db, &caller, &req.common).await?;
    let r = call.item(&req.id).await?;
    if r.claim().is_none() {
        return Err(Failure::Refused(format!("{} holds no claim", r.id)));
    }
    let mut data = Map::new();
    for (name, value) in [
        ("start", given(req.start.as_deref()).map(|v| json!(v))),
        ("end", given(req.end.as_deref()).map(|v| json!(v))),
        ("exit", req.exit.map(|v| json!(v))),
        ("report", given(req.report.as_deref()).map(|v| json!(v))),
        ("tokens_in", req.tokens_in.map(|v| json!(v))),
        ("tokens_out", req.tokens_out.map(|v| json!(v))),
        ("cost_reported", req.cost_reported.map(|v| json!(v))),
    ] {
        if let Some(v) = value {
            data.insert(name.into(), v);
        }
    }
    call.tx
        .event(
            &call.slug,
            Some(r.rid),
            "job_reported",
            None,
            Some(call.branch()),
            data_or_none(data).as_ref(),
        )
        .await?;
    let row = call.tx.fresh(r.rid).await?;
    let done = call.commit().await?;
    let item = item_view(&done.db, &row).await?;
    Ok(Json(Moved { item }))
}

/// Done, under a sha or what closed it; releases waiters.
///
/// # Errors
/// 409 when the rules refuse it, or a plan that never came due has open work
/// under it.
pub async fn close(
    State(db): State<DatabaseConnection>,
    Extension(caller): Extension<Caller>,
    Json(req): Json<CloseRequest>,
) -> Result<Json<Closed>, Failure> {
    let mut call = Call::begin(&db, &caller, &req.common).await?;
    let r = call.item(&req.id).await?;
    let kind = r.item_type.kind();
    let resolution = given(req.resolution.as_deref());
    if resolution.is_none() && kind != Kind::Decision {
        return Err(Failure::Refused(format!(
            "close needs a resolution: the sha the work landed as, or what closed it. No branch of {} was found to read one from.",
            r.claim_branch().unwrap_or("this item")
        )));
    }
    let open_members: Vec<String> = if kind == Kind::Audit {
        open_under(&call.tx.conn, &call.slug, r.rid)
            .await?
            .into_iter()
            .map(|x| x.id)
            .collect()
    } else {
        Vec::new()
    };
    let cols = rules::close(&r, &call.ctx, resolution, kind, &open_members)?;
    let resolution = resolution.unwrap_or_default().to_string();
    let mut data = run_facts(req.runner.as_deref(), req.model.as_deref());
    if given(req.gates.as_deref()).is_some() {
        data.insert("gates".into(), json!(gates_result(req.gates.as_deref())?));
    }
    call.tx.update(r.rid, &cols).await?;
    call.tx
        .event(
            &call.slug,
            Some(r.rid),
            "closed",
            Some(&resolution),
            Some(call.branch()),
            data_or_none(data).as_ref(),
        )
        .await?;
    let row = call.tx.fresh(r.rid).await?;
    let released = release_waiters(&mut call.tx, &call.project, &r, &row, "closed").await?;
    let done = call.commit().await?;
    let out = Closed {
        item: item_view(&done.db, &row).await?,
        released: released.iter().map(brief).collect(),
    };
    Ok(Json(out))
}

/// Closed without doing: superseded, archived, will not fix.
///
/// # Errors
/// 409 when the rules refuse it.
pub async fn drop(
    State(db): State<DatabaseConnection>,
    Extension(caller): Extension<Caller>,
    Json(req): Json<DropRequest>,
) -> Result<Json<Dropped>, Failure> {
    let mut call = Call::begin(&db, &caller, &req.common).await?;
    let r = call.item(&req.id).await?;
    let sup = match given(req.superseded_by.as_deref()) {
        Some(id) => Some(call.item(id).await?),
        None => None,
    };
    let why = match (given(req.why.as_deref()), &sup) {
        (Some(w), _) => Some(w.to_string()),
        (None, Some(s)) => Some(format!("superseded by {}", s.id)),
        (None, None) => None,
    };
    let cols = rules::drop(&r, &call.ctx, why.as_deref(), sup.as_ref().map(|s| s.rid))?;
    if let Some(s) = &sup {
        refuse_successor(&call.tx, &call.project, &r, s, call.ctx.force).await?;
    }
    let tree = proposals::tree_to_drop(&call.tx.conn, &call.slug, &r).await?;
    let with = proposals::dropped_with(&r.id, why.as_deref().unwrap_or_default());
    let mut released = Vec::new();
    for i in &tree {
        let cols = rules::drop(i, &call.ctx, Some(&with), None)?;
        call.tx.update(i.rid, &cols).await?;
        call.tx
            .event(
                &call.slug,
                Some(i.rid),
                "dropped",
                Some(&with),
                Some(call.branch()),
                None,
            )
            .await?;
        let row = call.tx.fresh(i.rid).await?;
        released.extend(release_waiters(&mut call.tx, &call.project, i, &row, "dropped").await?);
    }
    call.tx.update(r.rid, &cols).await?;
    let data = (!tree.is_empty())
        .then(|| json!({ "dropped": tree.iter().map(|i| i.id.as_str()).collect::<Vec<_>>() }));
    call.tx
        .event(
            &call.slug,
            Some(r.rid),
            "dropped",
            why.as_deref(),
            Some(call.branch()),
            data.as_ref(),
        )
        .await?;
    let row = call.tx.fresh(r.rid).await?;
    released.extend(release_waiters(&mut call.tx, &call.project, &r, &row, "dropped").await?);
    let done = call.commit().await?;
    let out = Dropped {
        item: item_view(&done.db, &row).await?,
        released: released.iter().map(brief).collect(),
    };
    Ok(Json(out))
}

/// The release an item reopens in: the one given, or its own while that has not shipped.
async fn reopen_release<C: ConnectionTrait>(
    c: &C,
    slug: &str,
    r: &Item,
    given: Option<&str>,
) -> Result<Option<i64>, Failure> {
    if let Some(given) = given {
        return release_id(c, slug, given).await;
    }
    let releases = release_list(c, slug).await?;
    if let Some(shipped) = releases
        .name(r.release_id)
        .filter(|n| !releases.open.contains(&(*n).to_string()))
    {
        let choices = if releases.open.is_empty() {
            "\"\" for the backlog".to_string()
        } else {
            format!(
                "current or one of {}, or \"\" for the backlog",
                releases.open.join(" ")
            )
        };
        return Err(Failure::Refused(format!(
            "{} is in {shipped}, which has shipped: reopen it with --release {choices}.",
            r.id
        )));
    }
    Ok(r.release_id)
}

/// The tree a proposal's drop took with it, reopened with the proposal; a plan that is no
/// proposal reopens alone.
async fn reopen_tree(call: &mut Call, r: &Item, why: &str) -> Result<(), Failure> {
    let note = format!("{why} (reopened with {})", r.id);
    for i in proposals::tree_to_reopen(&call.tx.conn, &call.slug, r).await? {
        let cols = rules::reopen(&i, Some(&note))?;
        call.tx.update(i.rid, &cols).await?;
        let standing = refuse_reopen_cycle(&call.tx.conn, &call.project, &i).await?;
        call.tx
            .event(
                &call.slug,
                Some(i.rid),
                "reopened",
                Some(&note),
                Some(call.branch()),
                None,
            )
            .await?;
        let back = call.tx.fresh(i.rid).await?;
        hold_waiters(&mut call.tx, &call.project, &standing, &i, &back).await?;
    }
    Ok(())
}

/// A done or dropped item back to open, with a reason.
///
/// # Errors
/// 409 when the item is open already or no reason is given.
pub async fn reopen(
    State(db): State<DatabaseConnection>,
    Extension(caller): Extension<Caller>,
    Json(req): Json<ReopenRequest>,
) -> Result<Json<Moved>, Failure> {
    let mut call = Call::begin(&db, &caller, &req.common).await?;
    let r = call.item(&req.id).await?;
    let mut cols = rules::reopen(&r, given(Some(&req.why)))?;
    if let Some(plan) = r.parent_rid {
        let plan = call.tx.fresh(plan).await?;
        if plan.state != "open" {
            return Err(Failure::Refused(format!(
                "{} is under {}, which is {}, and a closed plan holds no open children: reopen {} first, or put {} under an open plan.",
                r.id, plan.id, plan.state, plan.id, r.id
            )));
        }
    }
    let release = reopen_release(&call.tx.conn, &call.slug, &r, req.release.as_deref()).await?;
    if req.release.is_some() {
        cols.push(Field::ReleaseId(release));
    }
    let listed = areas::listed(&call.tx.conn, &call.slug).await?;
    let own = listed.name(r.area_id).map(str::to_string);
    let given = req.area.as_deref().map(str::trim).filter(|a| !a.is_empty());
    let moved = if let Some(given) = given {
        let to = areas::area_id(&call.tx.conn, &call.slug, given).await?;
        refuse_child_area(&call.tx.conn, &r, to).await?;
        if let Some(to) = to {
            areas::open_into(&call.tx.conn, &call.slug, to).await?;
        }
        to.filter(|to| Some(*to) != r.area_id)
    } else {
        if let Some(own) = own.as_deref() {
            area::open_into(&listed.all(), own).map_err(|_| {
                    Failure::Refused(format!(
                        "{} is in {own}, which holds closed items only: reopen it with --area NAME, one of {}",
                        r.id,
                        listed
                            .all()
                            .iter()
                            .filter(|a| !a.history)
                            .map(|a| a.name.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ))
                })?;
        }
        None
    };
    if let Some(to) = moved {
        cols.push(Field::AreaId(Some(to)));
    }
    call.tx.update(r.rid, &cols).await?;
    let standing = refuse_reopen_cycle(&call.tx.conn, &call.project, &r).await?;
    let mut order = Order::load(&call.tx.conn, &call.slug).await?;
    if req.carry && !call.ctx.force {
        let label = name_of(&call.tx.conn, release).await?;
        let note = format!(
            "release {} (carried with {})",
            label.as_deref().unwrap_or("the backlog"),
            r.id
        );
        for (rid, _, to) in order.carried(r.rid, release) {
            call.tx.update(rid, &[Field::ReleaseId(to)]).await?;
            call.tx
                .event(&call.slug, Some(rid), "edited", Some(&note), None, None)
                .await?;
        }
        order = Order::load(&call.tx.conn, &call.slug).await?;
    }
    if !call.ctx.force {
        order.refuse_around(r.rid)?;
    }
    if let Some(to) = moved {
        let name = areas::name_of(&call.tx.conn, Some(to)).await?;
        let why = format!("area {}", areas::label(name.as_deref()));
        call.tx
            .event(&call.slug, Some(r.rid), "edited", Some(&why), None, None)
            .await?;
        let carried = format!("{} (with {})", why, r.id);
        areas::carry_under(&mut call.tx, &call.slug, r.rid, Some(to), &carried).await?;
    }
    call.tx
        .event(
            &call.slug,
            Some(r.rid),
            "reopened",
            Some(&req.why),
            Some(call.branch()),
            None,
        )
        .await?;
    let row = call.tx.fresh(r.rid).await?;
    hold_waiters(&mut call.tx, &call.project, &standing, &r, &row).await?;
    reopen_tree(&mut call, &r, &req.why).await?;
    let done = call.commit().await?;
    let item = item_view(&done.db, &row).await?;
    Ok(Json(Moved { item }))
}
