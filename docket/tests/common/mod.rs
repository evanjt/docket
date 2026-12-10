//! A docket server on a free port over a seeded scratch database, for tests that drive the built
//! client against it. Dropping it stops the server and drops the database.

use std::net::SocketAddr;
use std::process::Command;
use std::sync::{Arc, Mutex, mpsc};

use docket_migration::scratch::Scratch;
use docket_server::app;
use docket_server::auth::Keys;

/// What a surrounding job or shell sets and a client under test must not inherit.
pub const JOB_ENVIRONMENT: &[&str] = &[
    "DOCKET_JOB",
    "DOCKET_PROJECT",
    "DOCKET_KEY",
    "DOCKET_REPO",
    "DOCKET_SERVER",
    "DOCKET_JOB_STATE",
    "DOCKET_JOBS_FALLBACK",
];

/// The built `docket` client with the job environment removed; a test sets only what it needs.
#[must_use]
pub fn docket_command() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_docket"));
    for name in JOB_ENVIRONMENT {
        command.env_remove(name);
    }
    command
}

pub struct Server {
    pub addr: SocketAddr,
    #[allow(
        dead_code,
        reason = "this module is compiled into each test crate, and not every one reads requests"
    )]
    requests: Arc<Mutex<Vec<String>>>,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

#[allow(
    dead_code,
    reason = "this module is compiled into each test crate, and not every one reads requests"
)]
impl Server {
    /// Each request the server has answered since it started or since `forget`, as `"GET /wip"`:
    /// the method and the path without its query.
    #[must_use]
    pub fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }

    /// Empties the record of requests.
    pub fn forget(&self) {
        self.requests.lock().unwrap().clear();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            stop.send(()).ok();
        }
        if let Some(t) = self.thread.take() {
            t.join().ok();
        }
    }
}

/// A server over a database seeded with `seed`, answering the keys file `keys`.
#[must_use]
pub fn serve(seed: &'static str, keys: &'static str) -> Server {
    let (tx, rx) = mpsc::channel::<SocketAddr>();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let record = Arc::clone(&requests);
    let thread = std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async move {
            let db = Scratch::new(2).await;
            db.seed(seed).await;
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(listener.local_addr().unwrap()).unwrap();
            let router = app(&db.db, Keys::parse(keys).unwrap()).layer(axum::middleware::from_fn(
                move |request: axum::extract::Request, next: axum::middleware::Next| {
                    let record = Arc::clone(&record);
                    async move {
                        record.lock().unwrap().push(format!(
                            "{} {}",
                            request.method(),
                            request.uri().path()
                        ));
                        next.run(request).await
                    }
                },
            ));
            axum::serve(listener, router)
                .with_graceful_shutdown(async {
                    stopped.await.ok();
                })
                .await
                .unwrap();
        });
    });
    let addr = rx.recv().unwrap();
    Server {
        addr,
        requests,
        stop: Some(stop),
        thread: Some(thread),
    }
}
