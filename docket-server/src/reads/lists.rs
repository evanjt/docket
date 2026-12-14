use axum::Json;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use sea_orm::{DatabaseConnection, FromQueryResult};
use serde::Deserialize;
use serde_json::{Value, json};

use std::collections::HashMap;

use docket_core::assignment::Held;
use docket_core::flow::{DERIVED, derived_parts};
use docket_core::queue::{OwnerFilter, OwnerRow, owner_queue};
use docket_core::rules::COMPLEXITIES;
use docket_core::stall::Wait;
use docket_core::word::PRIORITIES;

use crate::entities::item;
use crate::reads::public::{
    Failure, Shaped, decision_keys, failure, internal, item_of, items_where, marks, member_counts,
    one_of, project_of, public_many, public_rows, sql,
};
use crate::reads::queue::under_cond;
use crate::reads::search::{Narrow, nearest_each};
use crate::store::{ASKED, CLAIMED, CLAIMED_ON, HELD_SINCE, JOB_CLAIMED, held_in, holds_in};
use crate::verbs::graph::waits;
use crate::verbs::labels::{carried_cond, carriers, exactly, narrowed};
use docket_core::label;
use docket_core::word::kind_of_type;

/// Every open item of a project a proposal holds, by `store::holds_in`.
async fn held_rids(db: &DatabaseConnection, slug: &str) -> Result<Vec<i64>, Failure> {
    Ok(holds_in(db, slug)
        .await
        .map_err(|e| internal(&e))?
        .into_keys()
        .collect())
}

/// The condition keeping `column` off the `held` items, and its value; empty when none is held.
fn unheld(column: &str, held: &[i64]) -> (String, Vec<sea_orm::Value>) {
    if held.is_empty() {
        return (String::new(), vec![]);
    }
    (
        format!(" AND NOT ({column} = ANY(?))"),
        vec![held.to_vec().into()],
    )
}

async fn listed(
    db: &DatabaseConnection,
    slug: &str,
    under: Option<&str>,
    tail: &str,
    values: Vec<sea_orm::Value>,
) -> Result<Json<Value>, Failure> {
    let project = project_of(db, slug).await?;
    let (cond, mut bound) = under_cond(db, slug, under, "rid").await?;
    bound.extend(values);
    let rows = items_where(db, slug, &format!("{cond} {tail}"), bound).await?;
    Ok(Json(Value::Array(public_rows(db, &project, rows).await?)))
}

#[derive(Deserialize)]
pub struct InProject {
    under: Option<String>,
    project: String,
}

#[derive(Deserialize)]
pub struct OwnerQuery {
    project: String,
    under: Option<String>,
    n: Option<usize>,
    key: Option<String>,
    /// Only the items carrying this label; `theme` is the name it had.
    #[serde(alias = "theme")]
    label: Option<String>,
    area: Option<String>,
    priority: Option<String>,
    /// Answer `{rows, waiting}`: the rows and the count `/todo/waiting` gives.
    #[serde(default)]
    waiting: bool,
}

#[derive(FromQueryResult)]
struct OpenNeed {
    rid: i64,
    need: Option<String>,
}

/// What each open ask of a project needs of the owner, where it names it.
async fn open_needs(db: &DatabaseConnection, slug: &str) -> Result<HashMap<i64, String>, Failure> {
    Ok(OpenNeed::find_by_statement(sql(
        "SELECT a.rid, a.need FROM assignments a JOIN items i ON i.rid=a.rid \
         WHERE i.project=? AND a.ended_at IS NULL AND a.kind='ask' AND a.need IS NOT NULL",
        vec![slug.into()],
    ))
    .all(db)
    .await
    .map_err(|e| internal(&e))?
    .into_iter()
    .filter_map(|n| n.need.map(|need| (n.rid, need)))
    .collect())
}

/// The owner's queue as `docket-core` orders it, and the rows it names in that order, each with its group.
async fn owner_rows(
    db: &DatabaseConnection,
    q: &OwnerQuery,
    limit: Option<usize>,
) -> Result<(Vec<Value>, usize), Failure> {
    one_of("priority", q.priority.as_deref(), PRIORITIES)?;
    project_of(db, &q.project).await?;
    let qkeys = decision_keys();
    let mut values: Vec<sea_orm::Value> = qkeys.iter().map(|k| k.clone().into()).collect();
    values.push(format!("{DERIVED}%").into());
    let derived = if qkeys.is_empty() {
        String::new()
    } else {
        format!(
            " OR (key IN ({}) AND decision ILIKE ? ESCAPE '')",
            marks(qkeys.len())
        )
    };
    let (cond, mut bound) = under_cond(db, &q.project, q.under.as_deref(), "rid").await?;
    if !qkeys.is_empty() {
        bound.extend(values);
    }
    let (free, free_values) = unheld("rid", &held_rids(db, &q.project).await?);
    bound.extend(free_values);
    let items = items_where(
        db,
        &q.project,
        &format!("{cond} AND state='open' AND ({ASKED}{derived}){free}"),
        bound,
    )
    .await?;
    let needs = open_needs(db, &q.project).await?;
    let listed = crate::verbs::releases::listed(db, &q.project)
        .await
        .map_err(|e| internal(&e))?;
    let areas = crate::verbs::areas::listed(db, &q.project)
        .await
        .map_err(|e| internal(&e))?;
    let waiting = waits(db, &q.project).await.map_err(|e| internal(&e))?;
    let held = held_in(db, &q.project).await.map_err(|e| internal(&e))?;
    let rows: Vec<OwnerRow> = items
        .iter()
        .map(|r| OwnerRow {
            rid: r.rid,
            key: &r.key,
            kind: kind_of_type(&r.item_type),
            waiting: waiting.contains_key(&r.rid),
            derived: r
                .decision
                .as_deref()
                .is_some_and(|d| d.starts_with(DERIVED)),
            need: needs.get(&r.rid).map(String::as_str),
            area: areas.name(Some(r.area_id)),
            release: listed.name(r.release_id),
            tier: PRIORITIES
                .iter()
                .position(|p| *p == r.priority)
                .unwrap_or(2),
            asked_at: match held.get(&r.rid) {
                Some(Held::Ask(a)) => &a.since,
                _ => &r.opened_at,
            },
        })
        .collect();
    let key = q.key.as_deref().map(str::to_uppercase);
    let releases = listed.open.clone();
    let labelled = narrowed(db, &q.project, q.label.as_deref())
        .await
        .map_err(|e| internal(&e))?;
    let filter = OwnerFilter {
        priority: q
            .priority
            .as_deref()
            .and_then(|p| PRIORITIES.iter().position(|x| *x == p)),
        key: key.as_deref(),
        labelled: labelled.as_ref(),
        area: q.area.as_deref(),
        releases: &releases,
        limit,
    };
    let queue = owner_queue(&rows, &filter);
    let mut by_rid: HashMap<i64, _> = items.iter().map(|r| (r.rid, r)).collect();
    let counts = member_counts(db, &q.project)
        .await
        .map_err(|e| internal(&e))?;
    let mut groups = Vec::with_capacity(queue.rows.len());
    let mut shaped = Vec::with_capacity(queue.rows.len());
    for (rid, group) in queue.rows {
        let Some(row) = by_rid.remove(&rid) else {
            continue;
        };
        groups.push(group);
        let open = counts.get(&rid).copied().unwrap_or_default();
        shaped.push(Shaped::of(row.clone(), open));
    }
    let views = public_many(db, shaped).await.map_err(|e| internal(&e))?;
    let mut out = Vec::with_capacity(views.len());
    for (mut view, group) in views.into_iter().zip(groups) {
        view.insert("owner_group".into(), json!(group));
        out.push(Value::Object(view));
    }
    Ok((out, queue.waiting))
}

/// `docket todo`: derived answers to confirm, then questions, then asks by the need they name, each
/// group by release, priority and age. Items waiting on something else are left out.
///
/// # Errors
/// 400 for a priority outside its tiers, 404 for an unknown project.
pub async fn todo(
    State(db): State<DatabaseConnection>,
    Query(q): Query<OwnerQuery>,
) -> Result<Json<Value>, Failure> {
    let (rows, _) = owner_rows(&db, &q, Some(q.n.unwrap_or(usize::MAX))).await?;
    if q.waiting {
        let (_, waiting) = owner_rows(&db, &q, None).await?;
        return Ok(Json(json!({ "rows": rows, "waiting": waiting })));
    }
    Ok(Json(Value::Array(rows)))
}

/// `docket todo`'s count of items left out because they wait on something first.
///
/// # Errors
/// As `todo`.
pub async fn todo_waiting(
    State(db): State<DatabaseConnection>,
    Query(q): Query<OwnerQuery>,
) -> Result<Json<Value>, Failure> {
    let (_, waiting) = owner_rows(&db, &q, None).await?;
    Ok(Json(json!({ "waiting": waiting })))
}

#[derive(Deserialize)]
pub struct Under {
    under: Option<String>,
    project: String,
}

/// Every item a plan, story or concept holds, whatever its word, for the words no list covers.
///
/// # Errors
/// 400 without `under`, 404 for an unknown project or `under` id.
pub async fn under(
    State(db): State<DatabaseConnection>,
    Query(q): Query<Under>,
) -> Result<Json<Value>, Failure> {
    if q.under.is_none() {
        return Err(failure(
            StatusCode::BAD_REQUEST,
            "under needs a plan, story or concept.",
        ));
    }
    listed(&db, &q.project, q.under.as_deref(), "ORDER BY rid", vec![]).await
}

#[derive(Deserialize)]
pub struct ByHost {
    under: Option<String>,
    project: String,
    host: Option<String>,
}

/// `docket wip`: claimed items, oldest claim first.
///
/// # Errors
/// 404 for an unknown project.
pub async fn wip(
    State(db): State<DatabaseConnection>,
    Query(q): Query<ByHost>,
) -> Result<Json<Value>, Failure> {
    let mut values = vec![];
    let on = match q.host {
        Some(host) => {
            values.push(host.into());
            format!(" AND {CLAIMED_ON}")
        }
        None => String::new(),
    };
    let tail = format!("AND {CLAIMED}{on} ORDER BY {HELD_SINCE}, rid");
    listed(&db, &q.project, q.under.as_deref(), &tail, values).await
}

#[derive(FromQueryResult)]
struct JobProject {
    project: String,
}

/// Every claim a job holds, in every project, each row as `/wip` gives it with its `project`: the
/// read a dispatch counts the jobs on each machine from, in one request.
///
/// # Errors
/// The database.
pub async fn job_claims(State(db): State<DatabaseConnection>) -> Result<Json<Value>, Failure> {
    let holding = JobProject::find_by_statement(sql(
        "SELECT DISTINCT i.project FROM items i JOIN assignments a ON a.rid=i.rid \
         WHERE i.state='open' AND a.ended_at IS NULL AND a.kind='claim' AND a.job IS NOT NULL \
         ORDER BY i.project",
        vec![],
    ))
    .all(&db)
    .await
    .map_err(|e| internal(&e))?;
    let tail = format!("AND {CLAIMED} AND {JOB_CLAIMED} ORDER BY {HELD_SINCE}, rid");
    let mut out = Vec::new();
    for JobProject { project } in holding {
        let Json(Value::Array(rows)) = listed(&db, &project, None, &tail, vec![]).await? else {
            continue;
        };
        for mut row in rows {
            row["project"] = Value::String(project.clone());
            out.push(row);
        }
    }
    Ok(Json(Value::Array(out)))
}

/// `docket list`: every open item of the project with its word, in the order they were filed.
///
/// # Errors
/// 404 for an unknown project.
pub async fn open(
    State(db): State<DatabaseConnection>,
    Query(q): Query<InProject>,
) -> Result<Json<Value>, Failure> {
    listed(
        &db,
        &q.project,
        q.under.as_deref(),
        "AND state='open' ORDER BY rid",
        vec![],
    )
    .await
}

/// `docket waiting`: open items nobody can move yet, by what they wait on.
///
/// # Errors
/// 400 when `on` is neither `item` nor `condition`, 404 for an unknown project.
pub async fn waiting(
    State(db): State<DatabaseConnection>,
    Query(f): Query<ListFilter>,
) -> Result<Json<Value>, Failure> {
    one_of("on", f.on.as_deref(), &["item", "condition"])?;
    let project = project_of(&db, &f.project).await?;
    let held = waits(&db, &f.project).await.map_err(|e| internal(&e))?;
    let mut held: Vec<(i64, Wait)> = held
        .into_iter()
        .filter(|(_, w)| f.on.as_deref().is_none_or(|on| on == w.on))
        .collect();
    let (cond, mut values) = f.condition(&db).await?;
    let (free, free_values) = unheld("rid", &held_rids(&db, &f.project).await?);
    values.extend(free_values);
    let rids: Vec<i64> = held.iter().map(|(rid, _)| *rid).collect();
    values.push(rids.into());
    let rows = items_where(
        &db,
        &f.project,
        &format!("{cond}{free} AND rid = ANY(?)"),
        values,
    )
    .await?;
    let mut rows: HashMap<i64, item::Model> = rows.into_iter().map(|r| (r.rid, r)).collect();
    held.retain(|(rid, _)| rows.contains_key(rid));
    held.sort_by(|(a, x), (b, y)| (x.on, &x.id, &x.since, a).cmp(&(y.on, &y.id, &y.since, b)));
    let from = usize::try_from(f.offset.unwrap_or(0)).unwrap_or(0);
    let count = f.n.map_or(usize::MAX, |n| usize::try_from(n).unwrap_or(0));
    held = held.into_iter().skip(from).take(count).collect();
    let holders: Vec<i64> = held.iter().map(|(_, w)| w.item).collect();
    let found = items_where(&db, &f.project, "AND rid = ANY(?)", vec![holders.into()]).await?;
    let mut by_id = HashMap::new();
    for t in public_rows(&db, &project, found).await? {
        if let Some(id) = t["id"].as_str() {
            by_id.insert(
                id.to_string(),
                json!({ "word": t["word"], "title": t["title"] }),
            );
        }
    }
    let ordered: Vec<item::Model> = held
        .iter()
        .filter_map(|(rid, _)| rows.remove(rid))
        .collect();
    let mut out = public_rows(&db, &project, ordered).await?;
    for (row, (_, wait)) in out.iter_mut().zip(&held) {
        row["wait_target"] = by_id.get(&wait.id).cloned().unwrap_or(Value::Null);
    }
    Ok(Json(Value::Array(out)))
}

#[derive(Deserialize)]
pub struct ByLabel {
    under: Option<String>,
    project: String,
    /// Only the questions carrying this label; `theme` is the name it had.
    #[serde(alias = "theme")]
    label: Option<String>,
    /// Add each question's closest decided twin as `close_to`.
    #[serde(default)]
    close_to: bool,
    /// Only the questions this proposal holds, for its review; without it, no held question.
    proposal: Option<String>,
}

/// `docket questions`: open decisions still undecided, by area in the areas' order. Empty where no
/// key holds decisions.
///
/// # Errors
/// 404 for an unknown project.
pub async fn questions(
    State(db): State<DatabaseConnection>,
    Query(q): Query<ByLabel>,
) -> Result<Json<Value>, Failure> {
    let project = project_of(&db, &q.project).await?;
    let qkeys = decision_keys();
    let decided_keys = qkeys.clone();
    if qkeys.is_empty() {
        return Ok(Json(json!([])));
    }
    let mut tail = format!(
        "AND key IN ({}) AND state='open' AND decision IS NULL",
        marks(qkeys.len())
    );
    let mut values: Vec<sea_orm::Value> = qkeys.into_iter().map(Into::into).collect();
    if let Some(name) = q.label {
        tail.push_str(&carried_cond("rid", false));
        values.push(q.project.clone().into());
        values.push(exactly(&name).into());
    }
    let (cond, under) = under_cond(&db, &q.project, q.under.as_deref(), "rid").await?;
    tail.push_str(&cond);
    values.extend(under);
    if let Some(id) = &q.proposal {
        let proposal = item_of(&db, &q.project, id).await?.rid;
        let held: Vec<i64> = holds_in(&db, &q.project)
            .await
            .map_err(|e| internal(&e))?
            .into_iter()
            .filter(|(_, h)| h.proposal == proposal)
            .map(|(rid, _)| rid)
            .collect();
        tail.push_str(" AND rid = ANY(?)");
        values.push(held.into());
    } else {
        let (free, free_values) = unheld("rid", &held_rids(&db, &q.project).await?);
        tail.push_str(&free);
        values.extend(free_values);
    }
    tail.push_str(
        " ORDER BY (SELECT a.position FROM areas a WHERE a.id=items.area_id) NULLS LAST, rid",
    );
    let rows = items_where(&db, &q.project, &tail, values).await?;
    let counts = member_counts(&db, &q.project)
        .await
        .map_err(|e| internal(&e))?;
    let near_rows = if q.close_to {
        let narrow = Narrow {
            decided: decided_keys.clone(),
            n: 1,
            ..Narrow::default()
        };
        nearest_each(&db, &q.project, &rows, &narrow).await?
    } else {
        Vec::new()
    };
    let shaped = near_rows
        .iter()
        .flatten()
        .map(|twin| {
            Shaped::of(
                twin.clone(),
                counts.get(&twin.rid).copied().unwrap_or_default(),
            )
        })
        .collect();
    let mut shown = public_many(&db, shaped)
        .await
        .map_err(|e| internal(&e))?
        .into_iter();
    let twins: Vec<Value> = near_rows
        .iter()
        .map(|twin| match twin {
            Some(_) => shown.next().map_or(Value::Null, Value::Object),
            None => Value::Null,
        })
        .collect();
    let mut out = public_rows(&db, &project, rows).await?;
    if q.close_to {
        for (row, twin) in out.iter_mut().zip(twins) {
            row["close_to"] = twin;
        }
    }
    Ok(Json(Value::Array(out)))
}

/// `docket research`: decided questions still open, which owe work items.
///
/// # Errors
/// 404 for an unknown project.
pub async fn research(
    State(db): State<DatabaseConnection>,
    Query(q): Query<InProject>,
) -> Result<Json<Value>, Failure> {
    project_of(&db, &q.project).await?;
    let qkeys = decision_keys();
    let (free, free_values) = unheld("rid", &held_rids(&db, &q.project).await?);
    let tail = format!(
        "AND key IN ({}) AND state='open' AND decision IS NOT NULL{free} ORDER BY decided_at, rid",
        marks(qkeys.len())
    );
    let mut values: Vec<sea_orm::Value> = qkeys.into_iter().map(Into::into).collect();
    values.extend(free_values);
    listed(&db, &q.project, q.under.as_deref(), &tail, values).await
}

/// What a stored list narrows, orders and cuts by. Every field is optional.
#[derive(Deserialize)]
pub struct ListFilter {
    project: String,
    under: Option<String>,
    key: Option<String>,
    /// An area's name, ignoring case.
    area: Option<String>,
    /// This tier and the more urgent ones.
    priority: Option<String>,
    complexity: Option<String>,
    release: Option<String>,
    /// `updated` (the default), `id`, `priority` or `opened`, each then by rid.
    sort: Option<String>,
    n: Option<i64>,
    offset: Option<i64>,
    /// `/waiting` only: `item` or `condition`.
    on: Option<String>,
}

const SORTS: &[&str] = &["updated", "id", "priority", "opened"];

impl ListFilter {
    /// The condition and values of the filter, leading with ` AND `.
    ///
    /// # Errors
    /// 400 for a priority, complexity, sort or release outside its choices, 404 for an unknown
    /// project or plan.
    pub(crate) async fn condition(
        &self,
        db: &DatabaseConnection,
    ) -> Result<(String, Vec<sea_orm::Value>), Failure> {
        one_of("priority", self.priority.as_deref(), PRIORITIES)?;
        one_of("complexity", self.complexity.as_deref(), COMPLEXITIES)?;
        one_of("sort", self.sort.as_deref(), SORTS)?;
        let (mut cond, mut values) = (String::new(), Vec::new());
        if let Some(release) = &self.release {
            let (c, v) = in_release(db, &self.project, release, "release_id").await?;
            cond.push_str(&c);
            values.extend(v);
        }
        if let Some(key) = &self.key {
            cond.push_str(" AND key=?");
            values.push(key.to_uppercase().into());
        }
        if let Some(name) = &self.area {
            let areas = crate::verbs::areas::listed(db, &self.project)
                .await
                .map_err(|e| internal(&e))?;
            match areas.id(name) {
                Some(id) => {
                    cond.push_str(" AND area_id=?");
                    values.push(id.into());
                }
                None => cond.push_str(" AND FALSE"),
            }
        }
        if let Some(tier) = &self.priority {
            let at = PRIORITIES.iter().position(|p| p == tier).unwrap_or(0);
            cond.push_str(" AND priority IN (");
            cond.push_str(&marks(at + 1));
            cond.push(')');
            values.extend(PRIORITIES[..=at].iter().map(|p| (*p).into()));
        }
        if let Some(level) = &self.complexity {
            cond.push_str(" AND complexity=?");
            values.push(level.clone().into());
        }
        let (c, v) = under_cond(db, &self.project, self.under.as_deref(), "rid").await?;
        cond.push_str(&c);
        values.extend(v);
        Ok((cond, values))
    }

    /// The order the sort names.
    fn order(&self) -> String {
        let by = match self.sort.as_deref() {
            Some("id") => "key, num".to_string(),
            Some("opened") => "opened_at".to_string(),
            Some("priority") => {
                let whens: Vec<String> = PRIORITIES
                    .iter()
                    .enumerate()
                    .map(|(i, p)| format!("WHEN '{p}' THEN {i}"))
                    .collect();
                format!(
                    "CASE priority {} ELSE {} END",
                    whens.join(" "),
                    PRIORITIES.len()
                )
            }
            _ => "updated_at DESC".to_string(),
        };
        format!(" ORDER BY {by}, rid")
    }
}

/// The condition and values selecting the items of one release, shipped or not.
///
/// # Errors
/// 400 when `release` is not one of the project's releases.
pub(crate) async fn in_release(
    db: &DatabaseConnection,
    slug: &str,
    release: &str,
    column: &str,
) -> Result<(String, Vec<sea_orm::Value>), Failure> {
    let listed = crate::verbs::releases::listed(db, slug)
        .await
        .map_err(|e| internal(&e))?;
    let Some(id) = listed.id(release) else {
        let names: Vec<&str> = listed.rows.iter().map(|(_, r)| r.name.as_str()).collect();
        return Err(failure(
            StatusCode::BAD_REQUEST,
            &format!("release: choose from {}", names.join(", ")),
        ));
    };
    Ok((format!(" AND {column}=?"), vec![id.into()]))
}

async fn in_state(
    db: &DatabaseConnection,
    q: ListFilter,
    state: &str,
) -> Result<Json<Value>, Failure> {
    project_of(db, &q.project).await?;
    let (cond, filtered) = q.condition(db).await?;
    let mut values: Vec<sea_orm::Value> = vec![state.into()];
    values.extend(filtered);
    let tail = format!("AND state=?{cond}{} LIMIT ? OFFSET ?", q.order());
    values.push(q.n.unwrap_or(20).into());
    values.push(q.offset.unwrap_or(0).into());
    listed(db, &q.project, None, &tail, values).await
}

/// `docket done`: recently done, newest first.
///
/// # Errors
/// 404 for an unknown project.
pub async fn done(
    State(db): State<DatabaseConnection>,
    Query(q): Query<ListFilter>,
) -> Result<Json<Value>, Failure> {
    in_state(&db, q, "done").await
}

/// `docket dropped`: recently dropped, newest first.
///
/// # Errors
/// 404 for an unknown project.
pub async fn dropped(
    State(db): State<DatabaseConnection>,
    Query(q): Query<ListFilter>,
) -> Result<Json<Value>, Failure> {
    in_state(&db, q, "dropped").await
}

#[derive(Deserialize)]
pub struct ByGroup {
    project: String,
    name: Option<String>,
}

/// `docket groups`: items meant to be taken together, the items carrying a group's label, by group,
/// number and state.
///
/// # Errors
/// 404 for an unknown project.
pub async fn groups(
    State(db): State<DatabaseConnection>,
    Query(q): Query<ByGroup>,
) -> Result<Json<Value>, Failure> {
    let project = project_of(&db, &q.project).await?;
    let pattern = format!("{}%", exactly(label::GROUP));
    let rids: Vec<i64> = carriers(&db, &q.project, &pattern)
        .await
        .map_err(|e| internal(&e))?
        .into_iter()
        .map(|(rid, _)| rid)
        .collect();
    let rows = items_where(&db, &q.project, "AND rid = ANY(?)", vec![rids.into()]).await?;
    let mut rows: Vec<Value> = public_rows(&db, &project, rows)
        .await?
        .into_iter()
        .filter(|r| {
            let group = r["group"].as_str();
            group.is_some() && q.name.as_deref().is_none_or(|n| group == Some(n))
        })
        .collect();
    let order = |r: &Value| {
        (
            r["group"].as_str().unwrap_or_default().to_string(),
            r["num"].as_i64(),
            r["state"].as_str().unwrap_or_default().to_string(),
            r["key"].as_str().unwrap_or_default().to_string(),
        )
    };
    rows.sort_by_key(order);
    Ok(Json(Value::Array(rows)))
}

#[derive(Deserialize)]
pub struct Newest {
    under: Option<String>,
    project: String,
    #[serde(default = "forty")]
    n: i64,
    release: Option<String>,
}

fn forty() -> i64 {
    40
}

#[derive(FromQueryResult)]
struct DerivedQuestion {
    id: String,
    state: String,
    decided_at: Option<String>,
    title: String,
    decision: String,
}

#[derive(FromQueryResult)]
struct DerivedEvent {
    at: String,
    note: Option<String>,
    data: Option<Value>,
    id: String,
    state: String,
    title: String,
}

/// `docket derived`: the decisions agents derived, on questions and on tickets, newest first.
///
/// # Errors
/// 404 for an unknown project.
pub async fn derived(
    State(db): State<DatabaseConnection>,
    Query(q): Query<Newest>,
) -> Result<Json<Value>, Failure> {
    project_of(&db, &q.project).await?;
    let qkeys = decision_keys();
    let (own, own_values) = match &q.release {
        Some(r) => in_release(&db, &q.project, r, "release_id").await?,
        None => (String::new(), vec![]),
    };
    let (joined, joined_values) = match &q.release {
        Some(r) => in_release(&db, &q.project, r, "i.release_id").await?,
        None => (String::new(), vec![]),
    };
    let (own_under, own_under_values) =
        under_cond(&db, &q.project, q.under.as_deref(), "rid").await?;
    let (joined_under, joined_under_values) =
        under_cond(&db, &q.project, q.under.as_deref(), "i.rid").await?;
    let held = held_rids(&db, &q.project).await?;
    let (own_free, own_free_values) = unheld("rid", &held);
    let (joined_free, joined_free_values) = unheld("i.rid", &held);
    let mut values: Vec<sea_orm::Value> = vec![q.project.clone().into()];
    values.extend(qkeys.iter().map(|k| k.clone().into()));
    values.push(format!("{DERIVED}%").into());
    values.extend(own_values);
    values.extend(own_under_values);
    values.extend(own_free_values);
    values.push(q.n.into());
    let questions = DerivedQuestion::find_by_statement(sql(
        &format!(
            "SELECT id, state, decided_at, title, decision FROM items WHERE project=? AND key IN ({}) \
             AND decision ILIKE ? ESCAPE ''{own}{own_under}{own_free} ORDER BY decided_at DESC, rid LIMIT ?",
            marks(qkeys.len())
        ),
        values,
    ))
    .all(&db)
    .await
    .map_err(|e| crate::reads::public::internal(&e))?;
    let mut event_values: Vec<sea_orm::Value> = vec![q.project.clone().into()];
    event_values.extend(joined_values);
    event_values.extend(joined_under_values);
    event_values.extend(joined_free_values);
    event_values.push(q.n.into());
    let events = DerivedEvent::find_by_statement(sql(
        &format!(
            "SELECT e.at, e.note, e.data, i.id, i.state, i.title FROM events e JOIN items i ON i.rid=e.rid \
             WHERE e.project=? AND e.kind='decided' AND e.data::text ILIKE '%\"derived\"%' ESCAPE ''{joined}{joined_under}{joined_free} \
             ORDER BY e.at DESC, e.seq DESC LIMIT ?"
        ),
        event_values,
    ))
    .all(&db)
    .await
    .map_err(|e| crate::reads::public::internal(&e))?;

    let mut out: Vec<(String, Value)> = Vec::new();
    for r in questions {
        let (basis, chose) = derived_parts(&r.decision);
        let at = r.decided_at.unwrap_or_default();
        out.push((
            at.clone(),
            json!({ "id": r.id, "state": r.state, "at": at, "title": r.title, "chose": chose, "basis": basis }),
        ));
    }
    for e in events {
        let data = e.data.unwrap_or_default();
        let basis = data["derived"].as_str().unwrap_or_default();
        out.push((
            e.at.clone(),
            json!({ "id": e.id, "state": e.state, "at": e.at, "title": e.title, "chose": e.note, "basis": basis }),
        ));
    }
    out.sort_by(|a, b| b.0.cmp(&a.0));
    out.truncate(usize::try_from(q.n).unwrap_or(0));
    Ok(Json(Value::Array(
        out.into_iter().map(|(_, v)| v).collect(),
    )))
}
