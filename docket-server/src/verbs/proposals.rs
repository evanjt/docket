//! `propose`, `lodge`, `explore`, `shelve` and `unshelve`, and the hold a proposal puts on its
//! tree as one item reads it: what `start`, `new`, `drop` and `reopen` ask before they write.

use std::collections::{HashMap, HashSet};

use axum::Json;
use axum::extract::{Extension, State};
use sea_orm::{ConnectionTrait, DatabaseConnection, DbErr};
use serde_json::json;

use docket_core::api::{
    LodgeRequest, Moved, NewRequest, ProposalRequest, ProposeRequest, ShelveRequest,
};
use docket_core::item::{Field, Item};
use docket_core::member::descendants;
use docket_core::proposal::{Hold, Proposal, held};
use docket_core::word::Kind;

use crate::auth::Caller;
use crate::store::{STATE_COLUMNS, column, id_of, items, scalar, sql};
use crate::verbs::graph::parent_ties;
use crate::verbs::releases::{name_of, release_id};
use crate::verbs::view::item_view;
use crate::verbs::{Call, Failure, given, require_owner};

/// Why an item filed under a proposal names no release.
pub const NO_RELEASE: &str =
    "items under a proposal take their release when it is lodged: leave out --release";

/// The open proposals of a project by rid, lodged or not.
async fn proposals_of<C: ConnectionTrait>(
    c: &C,
    slug: &str,
) -> Result<HashMap<i64, Proposal>, DbErr> {
    let rows = c
        .query_all_raw(sql(
            "SELECT p.rid, p.shelved_until, p.lodged_at FROM proposals p JOIN items i ON i.rid=p.rid \
             WHERE i.project=? AND i.state='open'",
            vec![slug.into()],
        ))
        .await?;
    let mut out = HashMap::with_capacity(rows.len());
    for r in rows {
        let p = Proposal {
            rid: r.try_get_by_index(0)?,
            shelved_until: r.try_get_by_index(1)?,
            lodged_at: r.try_get_by_index(2)?,
        };
        out.insert(p.rid, p);
    }
    Ok(out)
}

/// The project's explored investigations.
async fn explored_of<C: ConnectionTrait>(c: &C, slug: &str) -> Result<HashSet<i64>, DbErr> {
    Ok(column::<_, i64>(
        c,
        "SELECT e.rid FROM explorations e JOIN items i ON i.rid=e.rid WHERE i.project=?",
        vec![slug.into()],
    )
    .await?
    .into_iter()
    .collect())
}

/// The hold on one item as `proposal::held` reads it, with the id of the proposal that holds it.
pub async fn hold_of<C: ConnectionTrait>(
    c: &C,
    slug: &str,
    rid: i64,
) -> Result<Option<(Hold, String)>, DbErr> {
    let proposals = proposals_of(c, slug).await?;
    if proposals.is_empty() {
        return Ok(None);
    }
    let ties = parent_ties(c, slug).await?;
    let explored = explored_of(c, slug).await?;
    let Some(hold) = held(rid, &ties, &proposals, &explored) else {
        return Ok(None);
    };
    let id = id_of(c, hold.proposal).await?.unwrap_or_default();
    Ok(Some((hold, id)))
}

/// The id of the proposal holding an item, none when no proposal does.
pub async fn held_by<C: ConnectionTrait>(
    c: &C,
    slug: &str,
    rid: i64,
) -> Result<Option<String>, DbErr> {
    Ok(hold_of(c, slug, rid).await?.map(|(_, id)| id))
}

/// The proposal row of an item, none when it never was one.
async fn proposal_row<C: ConnectionTrait>(c: &C, rid: i64) -> Result<Option<Proposal>, DbErr> {
    let Some(row) = c
        .query_one_raw(sql(
            "SELECT rid, shelved_until, lodged_at FROM proposals WHERE rid=?",
            vec![rid.into()],
        ))
        .await?
    else {
        return Ok(None);
    };
    Ok(Some(Proposal {
        rid: row.try_get_by_index(0)?,
        shelved_until: row.try_get_by_index(1)?,
        lodged_at: row.try_get_by_index(2)?,
    }))
}

/// An open proposal the owner has not lodged, the one item `lodge`, `shelve` and `unshelve` move.
async fn unlodged(call: &Call, r: &Item) -> Result<Proposal, Failure> {
    let row = proposal_row(&call.tx.conn, r.rid).await?;
    let why = match &row {
        None => "it is not a proposal",
        Some(p) if p.lodged_at.is_some() => "it was lodged already",
        Some(_) if r.state != "open" => "it is closed",
        Some(_) => return Ok(row.unwrap_or_default()),
    };
    Err(Failure::Refused(format!(
        "{} is no proposal waiting to be lodged: {why}.",
        r.id
    )))
}

/// Whether an item is an open proposal the owner has not lodged, whose drop takes its tree.
pub async fn is_unlodged<C: ConnectionTrait>(c: &C, r: &Item) -> Result<bool, DbErr> {
    Ok(proposal_row(c, r.rid)
        .await?
        .is_some_and(|p| p.lodged_at.is_none()))
}

/// The open items under a plan at any depth, in id order.
async fn open_tree<C: ConnectionTrait>(c: &C, slug: &str, rid: i64) -> Result<Vec<Item>, DbErr> {
    tree(c, slug, rid, "state='open'").await
}

/// The items under a plan at any depth that `cond` keeps, in id order.
async fn tree<C: ConnectionTrait>(
    c: &C,
    slug: &str,
    rid: i64,
    cond: &str,
) -> Result<Vec<Item>, DbErr> {
    let under = descendants(&parent_ties(c, slug).await?, rid);
    if under.is_empty() {
        return Ok(Vec::new());
    }
    let mut out: Vec<Item> = items(
        c,
        &format!(
            "SELECT {STATE_COLUMNS} FROM items WHERE project=? AND {cond} AND parent_rid IS NOT NULL"
        ),
        vec![slug.into()],
    )
    .await?
    .into_iter()
    .filter(|i| under.contains(&i.rid))
    .collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(out)
}

/// File a plan as a proposal, or turn an open plan into one while nothing under it is claimed and
/// none of its tree has closed.
///
/// # Errors
/// 409 when the plan cannot become a proposal, 403 for a new one on an agent's key that holds no
/// claim to file from, or for turning a plan into one on an agent's key.
pub async fn propose(
    State(db): State<DatabaseConnection>,
    Extension(caller): Extension<Caller>,
    Json(req): Json<ProposeRequest>,
) -> Result<Json<Moved>, Failure> {
    let mut call = Call::begin(&db, &caller, &req.common).await?;
    let r = if let Some(id) = given(req.id.as_deref()) {
        require_owner(&caller, "propose")?;
        let r = call.item(id).await?;
        refuse_proposing(&call, &r).await?;
        to_backlog(&mut call, &r).await?;
        r
    } else {
        let from = crate::verbs::open::filing_from(&call, &caller).await?;
        let title = given(req.title.as_deref()).ok_or_else(|| {
            Failure::Refused(
                "propose needs a goal, \"the goal\", or the id of an open plan.".to_string(),
            )
        })?;
        let new = NewRequest {
            common: req.common.clone(),
            key: "A".to_string(),
            title: title.to_string(),
            body: req.body.clone(),
            area: req.area.clone(),
            repo: req.repo.clone(),
            ..NewRequest::default()
        };
        crate::verbs::open::insert_item(&mut call, new, None, from).await?
    };
    call.tx
        .execute(
            "INSERT INTO proposals (rid, proposed_at, source) VALUES (?, ?, ?)",
            vec![
                r.rid.into(),
                call.ctx.now.clone().into(),
                given(req.source.as_deref()).map(str::to_string).into(),
            ],
        )
        .await?;
    call.tx
        .event(
            &call.slug,
            Some(r.rid),
            "proposed",
            given(req.source.as_deref()),
            Some(call.branch()),
            None,
        )
        .await?;
    let row = call.tx.fresh(r.rid).await?;
    let done = call.commit().await?;
    Ok(Json(Moved {
        item: item_view(&done.db, &row).await?,
    }))
}

/// A plan turned into a proposal leaves its release with its open tree: what a proposal holds takes
/// a release only when it is lodged.
async fn to_backlog(call: &mut Call, r: &Item) -> Result<(), Failure> {
    let note = format!("release the backlog (proposed with {})", r.id);
    let tree = open_tree(&call.tx.conn, &call.slug, r.rid).await?;
    for i in std::iter::once(r).chain(&tree) {
        if i.release_id.is_some() {
            call.tx.update(i.rid, &[Field::ReleaseId(None)]).await?;
            call.tx
                .event(&call.slug, Some(i.rid), "edited", Some(&note), None, None)
                .await?;
        }
    }
    Ok(())
}

/// Refuses a plan that cannot become a proposal: not an open plan, a proposal already, or with a
/// claim on it or under it or something under it closed, which a hold would strand.
async fn refuse_proposing(call: &Call, r: &Item) -> Result<(), Failure> {
    if !r.item_type.kind().is_plan() {
        return Err(Failure::Refused(format!(
            "{} is not a plan, and only a plan is proposed.",
            r.id
        )));
    }
    if r.state != "open" {
        return Err(Failure::Refused(format!(
            "{} is {}, and only an open plan is proposed.",
            r.id, r.state
        )));
    }
    if proposal_row(&call.tx.conn, r.rid).await?.is_some() {
        return Err(Failure::Refused(format!("{} is a proposal already.", r.id)));
    }
    let all = tree(&call.tx.conn, &call.slug, r.rid, "TRUE").await?;
    let claimed: Vec<&str> = std::iter::once(r)
        .chain(&all)
        .filter(|i| i.state == "open" && i.claim().is_some())
        .map(|i| i.id.as_str())
        .collect();
    let closed: Vec<String> = all
        .iter()
        .filter(|i| i.state != "open")
        .map(|i| format!("{} is {}", i.id, i.state))
        .collect();
    let mut why: Vec<String> = claimed
        .iter()
        .map(|id| format!("{id} is claimed"))
        .collect();
    why.extend(closed);
    if why.is_empty() {
        return Ok(());
    }
    Err(Failure::Refused(format!(
        "{} cannot become a proposal: {}.",
        r.id,
        why.join(", ")
    )))
}

/// Release a proposal's whole tree into a release: current when none is named.
///
/// # Errors
/// 403 on an agent's key, 409 for anything but an unlodged proposal and for a release shipped or
/// unknown.
pub async fn lodge(
    State(db): State<DatabaseConnection>,
    Extension(caller): Extension<Caller>,
    Json(req): Json<LodgeRequest>,
) -> Result<Json<Moved>, Failure> {
    require_owner(&caller, "lodge")?;
    let mut call = Call::begin(&db, &caller, &req.common).await?;
    let r = call.item(&req.id).await?;
    unlodged(&call, &r).await?;
    let to = release_id(
        &call.tx.conn,
        &call.slug,
        req.release.as_deref().unwrap_or("current"),
    )
    .await?;
    let name = name_of(&call.tx.conn, to).await?;
    let label = name.as_deref().unwrap_or("the backlog");
    let tree = open_tree(&call.tx.conn, &call.slug, r.rid).await?;
    let note = format!("release {label} (lodged with {})", r.id);
    for i in &tree {
        call.tx.update(i.rid, &[Field::ReleaseId(to)]).await?;
        call.tx
            .event(&call.slug, Some(i.rid), "edited", Some(&note), None, None)
            .await?;
    }
    call.tx
        .execute(
            "UPDATE proposals SET lodged_at=?, shelved_until=NULL, shelved_note=NULL WHERE rid=?",
            vec![call.ctx.now.clone().into(), r.rid.into()],
        )
        .await?;
    let row = call.tx.update(r.rid, &[Field::ReleaseId(to)]).await?;
    let moved: Vec<&str> = tree.iter().map(|i| i.id.as_str()).collect();
    let data = json!({ "release": name, "moved": moved });
    call.tx
        .event(
            &call.slug,
            Some(r.rid),
            "lodged",
            Some(label),
            Some(call.branch()),
            Some(&data),
        )
        .await?;
    let done = call.commit().await?;
    Ok(Json(Moved {
        item: item_view(&done.db, &row).await?,
    }))
}

/// Let an investigation under an unlodged proposal into the plan role's queue in the current
/// release, or, given the proposal, every open investigation under it.
///
/// # Errors
/// 403 on an agent's key, 409 on a ticket, question or plan under a proposal, on an investigation
/// no proposal holds, and on a proposal with no investigation left to explore.
pub async fn explore(
    State(db): State<DatabaseConnection>,
    Extension(caller): Extension<Caller>,
    Json(req): Json<ProposalRequest>,
) -> Result<Json<Moved>, Failure> {
    require_owner(&caller, "explore")?;
    let mut call = Call::begin(&db, &caller, &req.common).await?;
    let r = call.item(&req.id).await?;
    let targets = match r.item_type.kind() {
        Kind::Research => {
            if hold_of(&call.tx.conn, &call.slug, r.rid).await?.is_none() {
                return Err(Failure::Refused(format!(
                    "{} is held by no proposal, so there is nothing to explore: it is worked as it stands.",
                    r.id
                )));
            }
            vec![r.clone()]
        }
        Kind::Audit if proposal_row(&call.tx.conn, r.rid).await?.is_some() => {
            unlodged(&call, &r).await?;
            let explored = explored_of(&call.tx.conn, &call.slug).await?;
            let open: Vec<Item> = open_tree(&call.tx.conn, &call.slug, r.rid)
                .await?
                .into_iter()
                .filter(|i| i.item_type.kind() == Kind::Research && !explored.contains(&i.rid))
                .collect();
            if open.is_empty() {
                return Err(Failure::Refused(format!(
                    "{} has no open investigation left to explore.",
                    r.id
                )));
            }
            open
        }
        kind => {
            let what = match kind {
                Kind::Work => "a ticket",
                Kind::Decision => "a question",
                _ => "a plan",
            };
            return Err(Failure::Refused(format!(
                "{} is {what}: tickets wait for the lodge; a question is asked in the review.",
                r.id
            )));
        }
    };
    let to = release_id(&call.tx.conn, &call.slug, "current").await?;
    for i in &targets {
        call.tx
            .execute(
                "INSERT INTO explorations (rid, at, host) VALUES (?, ?, ?)",
                vec![
                    i.rid.into(),
                    call.ctx.now.clone().into(),
                    call.ctx.host.clone().into(),
                ],
            )
            .await?;
        call.tx.update(i.rid, &[Field::ReleaseId(to)]).await?;
        call.tx
            .event(
                &call.slug,
                Some(i.rid),
                "explored",
                None,
                Some(call.branch()),
                None,
            )
            .await?;
    }
    let row = call.tx.fresh(r.rid).await?;
    let done = call.commit().await?;
    Ok(Json(Moved {
        item: item_view(&done.db, &row).await?,
    }))
}

/// Take a proposal out of the review until a date or a condition.
///
/// # Errors
/// 403 on an agent's key, 409 for anything but an unlodged proposal or with no `until`.
pub async fn shelve(
    State(db): State<DatabaseConnection>,
    Extension(caller): Extension<Caller>,
    Json(req): Json<ShelveRequest>,
) -> Result<Json<Moved>, Failure> {
    require_owner(&caller, "shelve")?;
    let mut call = Call::begin(&db, &caller, &req.common).await?;
    let r = call.item(&req.id).await?;
    unlodged(&call, &r).await?;
    let until = given(Some(req.until.trim())).ok_or_else(|| {
        Failure::Refused(
            "shelve needs --until, a date or a condition such as \"after 1.2.0 ships\"."
                .to_string(),
        )
    })?;
    let note = given(req.note.as_deref().map(str::trim));
    call.tx
        .execute(
            "UPDATE proposals SET shelved_until=?, shelved_note=? WHERE rid=?",
            vec![
                until.to_string().into(),
                note.map(str::to_string).into(),
                r.rid.into(),
            ],
        )
        .await?;
    let said = match note {
        Some(n) => format!("until {until}: {n}"),
        None => format!("until {until}"),
    };
    call.tx
        .event(
            &call.slug,
            Some(r.rid),
            "shelved",
            Some(&said),
            Some(call.branch()),
            None,
        )
        .await?;
    let row = call.tx.update(r.rid, &[]).await?;
    let done = call.commit().await?;
    Ok(Json(Moved {
        item: item_view(&done.db, &row).await?,
    }))
}

/// Bring a shelved proposal back into the review.
///
/// # Errors
/// 403 on an agent's key, 409 for anything but a shelved, unlodged proposal.
pub async fn unshelve(
    State(db): State<DatabaseConnection>,
    Extension(caller): Extension<Caller>,
    Json(req): Json<ProposalRequest>,
) -> Result<Json<Moved>, Failure> {
    require_owner(&caller, "unshelve")?;
    let mut call = Call::begin(&db, &caller, &req.common).await?;
    let r = call.item(&req.id).await?;
    if unlodged(&call, &r).await?.shelved_until.is_none() {
        return Err(Failure::Refused(format!("{} is not shelved.", r.id)));
    }
    call.tx
        .execute(
            "UPDATE proposals SET shelved_until=NULL, shelved_note=NULL WHERE rid=?",
            vec![r.rid.into()],
        )
        .await?;
    call.tx
        .event(
            &call.slug,
            Some(r.rid),
            "unshelved",
            None,
            Some(call.branch()),
            None,
        )
        .await?;
    let row = call.tx.update(r.rid, &[]).await?;
    let done = call.commit().await?;
    Ok(Json(Moved {
        item: item_view(&done.db, &row).await?,
    }))
}

/// The resolution an item dropped with its proposal carries, which a reopen of the proposal reads.
#[must_use]
pub fn dropped_with(proposal: &str, why: &str) -> String {
    format!("dropped with {proposal}: {why}")
}

/// The open tree under an unlodged proposal, which its drop takes with it.
pub async fn tree_to_drop<C: ConnectionTrait>(
    c: &C,
    slug: &str,
    r: &Item,
) -> Result<Vec<Item>, DbErr> {
    if !is_unlodged(c, r).await? {
        return Ok(Vec::new());
    }
    open_tree(c, slug, r.rid).await
}

/// The items a proposal's last drop took with it that are still dropped as it left them, which its
/// reopen restores; one closed another way since stays as it is.
pub async fn tree_to_reopen<C: ConnectionTrait>(
    c: &C,
    slug: &str,
    r: &Item,
) -> Result<Vec<Item>, DbErr> {
    if !is_unlodged(c, r).await? {
        return Ok(Vec::new());
    }
    let data: Option<serde_json::Value> = scalar(
        c,
        "SELECT data FROM events WHERE rid=? AND kind='dropped' ORDER BY seq DESC LIMIT 1",
        vec![r.rid.into()],
    )
    .await?;
    let ids: Vec<String> = data
        .as_ref()
        .and_then(|d| d["dropped"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();
    let prefix = format!("dropped with {}: ", r.id);
    Ok(tree(c, slug, r.rid, "state='dropped'")
        .await?
        .into_iter()
        .filter(|i| {
            ids.contains(&i.id)
                && i.resolution
                    .as_deref()
                    .is_some_and(|w| w.starts_with(&prefix))
        })
        .collect())
}
