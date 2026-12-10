//! Boards shared between reads: one per project and kind, kept at the board version it was built at.
//!
//! Every commit moves the version of each project it wrote (`Tx::commit`), so a read that gets the
//! version before it reads anything else, and finds a board built at that version, serves that board:
//! its rows are at least as new as every write the version counts. A read that finds none builds the
//! board and keeps it in place of the older one. Reads of one project and kind that miss together
//! wait on the one build.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};

use sea_orm::{ConnectionTrait, DbErr};

use crate::reads::queue::Board as QueueBoard;
use crate::store::scalar;
use docket_core::board::Board as CoreBoard;

/// The board a project last built, with the version it was built at.
type Slot<T> = Arc<tokio::sync::Mutex<Option<(i64, Arc<T>)>>>;

/// One board of a kind per project.
pub struct Shared<T> {
    slots: Mutex<HashMap<String, Slot<T>>>,
}

impl<T> Default for Shared<T> {
    fn default() -> Self {
        Self {
            slots: Mutex::new(HashMap::new()),
        }
    }
}

impl<T> Shared<T> {
    /// The board of `slug` built at `version`: the one kept when it was built at that version, else
    /// the one `build` makes, kept unless a board of a later version is kept already. With no
    /// version, the project is unknown and `build` answers alone.
    ///
    /// # Errors
    /// What `build` fails with.
    pub async fn get<E, F, Fut>(
        &self,
        slug: &str,
        version: Option<i64>,
        build: F,
    ) -> Result<Arc<T>, E>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<T, E>>,
    {
        let Some(version) = version else {
            return build().await.map(Arc::new);
        };
        let slot = Arc::clone(
            self.slots
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .entry(slug.to_string())
                .or_default(),
        );
        let mut kept = slot.lock().await;
        if let Some((at, board)) = kept.as_ref()
            && *at == version
        {
            return Ok(Arc::clone(board));
        }
        let board = Arc::new(build().await?);
        if kept.as_ref().is_none_or(|(at, _)| *at < version) {
            *kept = Some((version, Arc::clone(&board)));
        }
        Ok(board)
    }
}

/// The boards the reads of this process share, one core board and one queue board per project.
#[derive(Clone, Default)]
pub struct Boards {
    pub core: Arc<Shared<CoreBoard>>,
    pub queue: Arc<Shared<QueueBoard>>,
}

/// The board version of `slug`, or none for an unknown project.
///
/// # Errors
/// The database.
pub async fn version<C: ConnectionTrait>(c: &C, slug: &str) -> Result<Option<i64>, DbErr> {
    scalar(
        c,
        "SELECT board_version FROM projects WHERE slug=?",
        vec![slug.into()],
    )
    .await
}

#[cfg(test)]
#[path = "../tests/shared.rs"]
mod tests;
