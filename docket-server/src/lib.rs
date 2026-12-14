//! The docket server: one process over one database, read by every client through these routes.

pub mod auth;
mod canary;
pub mod changes;
pub mod entities;
pub mod exact;
mod facts;
mod lead;
mod machines;
mod private;
mod publications;
pub mod reads;
pub mod show;
mod squashed;
mod store;
mod verbs;

use std::future::Future;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;
use std::sync::Arc;

use axum::extract::Request;
use axum::http::header::CACHE_CONTROL;
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::{Next, from_fn, from_fn_with_state, map_response};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::{Extension, Router};
use sea_orm::{ConnectOptions, Database, DatabaseConnection, DbBackend, DbErr};
use tokio::net::TcpListener;
use tokio::sync::{Semaphore, watch};
use tower_http::compression::CompressionLayer;
use tower_http::services::{ServeDir, ServeFile};
use utoipa_axum::router::OpenApiRouter;

use crate::auth::{Keys, require_key};
use crate::entities::{
    assignment::Assignment, event::Event, item::Item, link::Link, project::Project,
};

pub use docket_migration::migrate;

const CONNECTIONS: u32 = 8;
/// The project-wide reads that run at once. Each builds a whole board in memory, so the rest wait.
const WIDE_READS: usize = 3;
const PING_AFTER_IDLE: std::time::Duration = std::time::Duration::from_secs(30);

/// The pool's options: a connection is health-checked only after it has idled for `PING_AFTER_IDLE`,
/// not before every statement.
fn options(url: &str) -> ConnectOptions {
    let mut options = ConnectOptions::new(docket_migration::postgres_url(url));
    options
        .max_connections(CONNECTIONS)
        .test_before_acquire_if_idle_for(PING_AFTER_IDLE);
    options
}

/// A pool over the Postgres database at `url`. Each write holds one connection for its transaction.
///
/// # Errors
/// The database cannot be reached, or the URL names another kind of database.
pub async fn connect(url: &str) -> Result<DatabaseConnection, DbErr> {
    let db = Database::connect(options(url)).await?;
    if db.get_database_backend() != DbBackend::Postgres {
        return Err(DbErr::Custom(
            "the URL does not name a Postgres database".into(),
        ));
    }
    Ok(db)
}

/// Every route. All but `/health` sit behind a key, and only the verbs under `/do` write.
pub fn app(db: &DatabaseConnection, keys: Keys) -> Router {
    routes(db, keys, watch::channel(false).1)
}

/// The routes served until `stop` resolves, then every request in flight finished and every change
/// stream ended. With `web`, the web client's files are served beside them.
///
/// # Errors
/// The listener fails.
pub async fn serve(
    listener: TcpListener,
    db: &DatabaseConnection,
    keys: Keys,
    web: Option<&Path>,
    stop: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    let (stopping, watched) = watch::channel(false);
    let shutdown = async move {
        stop.await;
        stopping.send_replace(true);
    };
    let mut app = routes(db, keys, watched);
    if let Some(dir) = web {
        app = app.merge(web_client(dir));
    }
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await
}

/// The web client built in `dir`, at `/ui/`, with `/` sent there. No key is asked: the files hold no
/// data, and every request the page makes carries the key typed into it. A path outside `/ui/assets/`
/// that names no file is answered with the page, which routes it, and the page is revalidated on every
/// visit. A path under `/ui/assets/` that names no file is a 404, so a script named by a page cached
/// before a deploy is not answered with HTML. An asset's name carries its content hash, so it is cached
/// for a year, and a `.br` or `.gz` file built beside it is served when the request accepts it.
pub fn web_client(dir: &Path) -> Router {
    let page = ServeDir::new(dir).fallback(ServeFile::new(dir.join("index.html")));
    let page = Router::new().fallback_service(page).layer(map_response(
        |mut response: Response| async move {
            response
                .headers_mut()
                .insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
            response
        },
    ));
    let assets = ServeDir::new(dir.join("assets"))
        .precompressed_br()
        .precompressed_gzip();
    let assets = Router::new().fallback_service(assets).layer(map_response(
        |mut response: Response| async move {
            if response.status().is_success() {
                response.headers_mut().insert(
                    CACHE_CONTROL,
                    HeaderValue::from_static("public, max-age=31536000, immutable"),
                );
            }
            response
        },
    ));
    Router::new()
        .nest_service("/ui/assets", assets)
        .nest_service("/ui", page)
        .route("/", get(|| async { Redirect::to("/ui/") }))
        .layer(CompressionLayer::new())
}

fn routes(db: &DatabaseConnection, keys: Keys, stopping: watch::Receiver<bool>) -> Router {
    let gate = Arc::new(Semaphore::new(WIDE_READS));
    let (resources, _) = OpenApiRouter::new()
        .nest("/projects", Project::read_only_router(db))
        .nest("/items", Item::read_only_router(db))
        .nest("/events", Event::read_only_router(db))
        .nest("/links", Link::read_only_router(db))
        .nest("/assignments", Assignment::read_only_router(db))
        .split_for_parts();
    let resources = resources.layer(from_fn(exact::exact_keys));
    Router::new()
        .route("/show/{id}", get(show::show))
        .route("/offers/{id}", get(show::offers))
        .merge(reads::router(&gate))
        .merge(facts::router())
        .merge(machines::router())
        .merge(lead::router())
        .merge(canary::router())
        .merge(private::router())
        .merge(publications::router())
        .merge(squashed::router())
        .nest("/do", verbs::router())
        .with_state(db.clone())
        .merge(changes::router(db, stopping))
        .merge(resources)
        .layer(Extension(reads::shared::Boards::default()))
        .layer(from_fn(weak_etag))
        .layer(from_fn_with_state(Arc::new(keys), require_key))
        .route("/health", get(health))
        .layer(from_fn(total_count_header))
        .layer(CompressionLayer::new())
}

/// Tags a JSON answer to a GET with a weak `ETag` over its body and answers 304 with no body when
/// the request's `If-None-Match` names that tag, so a client re-reading an unchanged resource moves
/// no body. Streams and other content types pass untouched. It sits inside the compression layer, so
/// the tag is of the identity body.
async fn weak_etag(req: Request, next: Next) -> Response {
    let wanted = (req.method() == axum::http::Method::GET)
        .then(|| req.headers().get(header::IF_NONE_MATCH).cloned())
        .flatten();
    let resp = next.run(req).await;
    let is_json = resp.status() == StatusCode::OK
        && resp
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("application/json"));
    if !is_json || resp.headers().contains_key(header::ETAG) {
        return resp;
    }
    let (mut parts, body) = resp.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, usize::MAX).await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    let tag = format!("W/\"{:016x}\"", hasher.finish());
    let tag_value = HeaderValue::from_str(&tag).expect("a tag is ASCII");
    parts.headers.insert(header::ETAG, tag_value);
    parts
        .headers
        .insert(CACHE_CONTROL, HeaderValue::from_static("private, no-cache"));
    let matches = wanted
        .as_ref()
        .and_then(|v| v.to_str().ok())
        .is_some_and(|list| {
            list.split(',')
                .map(|t| t.trim().trim_start_matches("W/"))
                .any(|t| t == "*" || t == &tag[2..])
        });
    if matches {
        parts.status = StatusCode::NOT_MODIFIED;
        for name in [
            header::CONTENT_TYPE,
            header::CONTENT_LENGTH,
            header::CONTENT_RANGE,
        ] {
            parts.headers.remove(name);
        }
        return Response::from_parts(parts, axum::body::Body::empty());
    }
    Response::from_parts(parts, axum::body::Body::from(bytes))
}

/// Moves the total of a list answer from `Content-Range` (`events 0-299/7737`) to `X-Total-Count`.
/// A response carrying `Content-Range` is never compressed, and the lists would go out whole. A 206
/// keeps its header, since there it describes the bytes sent.
async fn total_count_header(req: Request, next: Next) -> Response {
    let mut resp = next.run(req).await;
    if resp.status() != StatusCode::OK {
        return resp;
    }
    let total = resp
        .headers_mut()
        .remove(header::CONTENT_RANGE)
        .and_then(|range| {
            let range = range.to_str().ok()?;
            let (_, total) = range.rsplit_once('/')?;
            HeaderValue::from_str(total).ok()
        });
    if let Some(total) = total {
        resp.headers_mut().insert("x-total-count", total);
    }
    resp
}

/// Answers the probes of whatever runs the server. It reads nothing.
async fn health() -> &'static str {
    "ok"
}

#[cfg(test)]
#[path = "tests/app.rs"]
mod tests;

#[cfg(test)]
#[path = "tests/race.rs"]
mod race;
