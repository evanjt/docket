use axum::Json;
use axum::extract::{Extension, Path, Query, State};
use sea_orm::sea_query::NullOrdering;
use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, Order, QueryFilter, QueryOrder};
use serde::Deserialize;
use serde_json::{Value, json};

use docket_core::offers::offers as rules_offers;
use docket_core::rules::COMPLEXITIES;
use docket_core::word::{Kind, PRIORITIES};

use crate::auth::Caller;
use crate::entities::{item, link};
use crate::reads::public::{Failure, Members, asked, id_of, internal, item_of, project_of, public};
use crate::store::to_item;
use crate::verbs::graph::{member_count, open_under, package_progress};
use docket_core::word::kind_of_type;

#[derive(Deserialize)]
pub struct InProject {
    project: String,
}

#[derive(Deserialize)]
pub struct ShowQuery {
    project: String,
    /// Comma-separated extra answers to carry in the item: `context`, `log`.
    with: Option<String>,
}

/// An item's children, the direct ones only, by key and number.
async fn children(db: &DatabaseConnection, rid: i64) -> Result<Vec<item::Model>, sea_orm::DbErr> {
    crate::reads::rows::rows(
        db,
        "SELECT * FROM items WHERE parent_rid=? ORDER BY key, num",
        vec![rid.into()],
    )
    .await
}

/// One item by its id within a project, in the shape `docket show --json` prints. With
/// `with=context,log` the item also carries `context` and `log`, the answers of `/context/ID` and
/// `/log/ID`.
///
/// # Errors
/// 404 when the project or the item is unknown.
pub async fn show(
    State(db): State<DatabaseConnection>,
    Path(id): Path<String>,
    Query(q): Query<ShowQuery>,
) -> Result<Json<Value>, Failure> {
    project_of(&db, &q.project).await?;
    let row = item_of(&db, &q.project, &id).await?;
    let kind = kind_of_type(&row.item_type);
    let under = children(&db, row.rid).await.map_err(|e| internal(&e))?;
    let held = if kind.is_plan() {
        member_count(&db, row.rid).await.map_err(|e| internal(&e))?
    } else {
        Members::default()
    };

    let (mut related, mut origin, mut cites) = (Vec::new(), Vec::new(), Vec::new());
    let links = link::Entity::find()
        .filter(link::Column::Rid.eq(row.rid))
        .order_by_asc(link::Column::Kind)
        .order_by_with_nulls(link::Column::ToRid, Order::Asc, NullOrdering::First)
        .order_by_with_nulls(link::Column::ToPath, Order::Asc, NullOrdering::First)
        .order_by_with_nulls(link::Column::ToLine, Order::Asc, NullOrdering::First)
        .order_by_asc(link::Column::Id)
        .all(&db)
        .await
        .map_err(|e| internal(&e))?;
    for l in links {
        match (l.kind.as_str(), l.to_rid) {
            ("related", Some(rid)) => {
                related.extend(id_of(&db, rid).await.map_err(|e| internal(&e))?);
            }
            ("origin", Some(rid)) => {
                origin.extend(id_of(&db, rid).await.map_err(|e| internal(&e))?);
            }
            _ => cites.push(json!({ "path": l.to_path, "line": l.to_line, "kind": l.kind })),
        }
    }

    let parent = match row.parent_rid {
        Some(rid) => id_of(&db, rid).await.map_err(|e| internal(&e))?,
        None => None,
    };
    let body = row.body.clone();
    let rid = row.rid;
    let mut out = public(&db, kind, row, held, None)
        .await
        .map_err(|e| internal(&e))?;
    out.insert("body".into(), json!(body));
    out.insert("related".into(), json!(related));
    out.insert("parent".into(), json!(parent));
    out.insert("origin".into(), json!(origin));
    out.insert(
        "children".into(),
        json!(under.iter().map(|c| c.id.clone()).collect::<Vec<_>>()),
    );
    out.insert("cites".into(), json!(cites));
    if kind == Kind::Package {
        let progress = package_progress(&db, rid).await.map_err(|e| internal(&e))?;
        out.insert("progress".into(), json!(progress));
    }
    let query = json!({ "project": q.project });
    for part in q.with.as_deref().unwrap_or_default().split(',') {
        match part {
            "context" => {
                let Json(about) = crate::reads::detail::context(
                    State(db.clone()),
                    Path(id.clone()),
                    asked(&query)?,
                )
                .await
                .map_err(crate::reads::queue::lift)?;
                out.insert("context".into(), about);
            }
            "log" => {
                let Json(events) =
                    crate::reads::detail::log(State(db.clone()), Path(id.clone()), asked(&query)?)
                        .await
                        .map_err(crate::reads::queue::lift)?;
                out.insert("log".into(), events);
            }
            _ => {}
        }
    }
    Ok(Json(Value::Object(out)))
}

/// The verbs only the owner's key takes, which an agent's key is never offered.
const OWNER_VERBS: &[&str] = &["lodge", "explore", "shelve", "unshelve"];

/// What an item takes now: the verbs the rules accept on it, each with the fields it is refused without and
/// the branch it is sent with, and the priority tiers and complexity levels the verbs that set them accept.
///
/// # Errors
/// 404 when the project or the item is unknown.
pub async fn offers(
    State(db): State<DatabaseConnection>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
    Query(q): Query<InProject>,
) -> Result<Json<Value>, Failure> {
    project_of(&db, &q.project).await?;
    let row = item_of(&db, &q.project, &id).await?;
    let kind = kind_of_type(&row.item_type);
    let id = row.id.clone();
    let pending = if kind == Kind::Audit {
        open_under(&db, &q.project, row.rid)
            .await
            .map_err(|e| internal(&e))?
            .into_iter()
            .map(|x| x.id)
            .collect()
    } else {
        Vec::new()
    };
    let wait = crate::verbs::graph::wait_of(&db, row.rid)
        .await
        .map_err(|e| internal(&e))?;
    let hold = crate::verbs::proposals::hold_of(&db, &q.project, row.rid)
        .await
        .map_err(|e| internal(&e))?
        .map(|(h, _)| h);
    let mut verbs = rules_offers(&to_item(row), kind, &pending, wait.as_ref(), hold.as_ref());
    if !caller.owner {
        verbs.retain(|o| !OWNER_VERBS.contains(&o.verb));
    }
    Ok(Json(json!({
        "id": id,
        "verbs": verbs,
        "priorities": PRIORITIES,
        "levels": COMPLEXITIES,
    })))
}
