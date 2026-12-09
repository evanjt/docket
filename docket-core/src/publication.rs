//! A publication: one commit a squash wrote on a project's work branch, the work snapshot whose
//! tree it carries, and the plans it covers. The server keeps them as rows; nothing about them is
//! written into a commit.

use serde::{Deserialize, Serialize};

use crate::item::Refused;
use crate::text::quoted;

/// One publication as `GET /publications` lists it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Publication {
    /// The commit the squash wrote.
    pub published: String,
    /// The first-parent snapshot of the work branch whose tree the published commit carries: the
    /// published commit itself since a squash rewrites the work branch in place.
    pub work: String,
    /// The plans whose landings it covers, by id.
    pub plans: Vec<String>,
    pub created_at: String,
}

/// Refuses anything but a full commit sha, 40 or 64 lowercase hex digits: a short sha can come to
/// name two commits.
///
/// # Errors
/// `sha` is not a full lowercase sha; `what` names it in the refusal.
pub fn check_sha(what: &str, sha: &str) -> Result<(), Refused> {
    let hex = sha
        .bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if hex && (sha.len() == 40 || sha.len() == 64) {
        return Ok(());
    }
    Err(Refused(format!(
        "the {what} commit is a full sha of 40 or 64 lowercase hex digits, not {}",
        quoted(sha)
    )))
}

/// The age in seconds of the oldest unpublished landing from which a squash is offered.
pub const SQUASH_AFTER_SECONDS: i64 = 24 * 3600;

/// The publication whose work snapshot is the first to contain a commit: `publications` newest
/// first, `contains` whether a work snapshot has the commit in its history.
#[must_use]
pub fn first_containing(
    publications: &[Publication],
    contains: impl Fn(&str) -> bool,
) -> Option<&Publication> {
    publications.iter().rev().find(|p| contains(&p.work))
}

/// Why a squash is due, or `None`: a plan finished that no publication covers, or the oldest
/// unpublished landing is at least `SQUASH_AFTER_SECONDS` old. `oldest` is that landing's commit
/// time and `now` the present, both in Unix seconds. With no landing there is nothing to publish.
#[must_use]
pub fn squash_due(unpublished: &[String], oldest: Option<i64>, now: i64) -> Option<String> {
    let age = now - oldest?;
    if !unpublished.is_empty() {
        return Some(format!(
            "{} closed after the last publication",
            unpublished.join(", ")
        ));
    }
    (age >= SQUASH_AFTER_SECONDS).then(|| {
        format!(
            "the oldest landing past the last publication is {} hours old",
            age / 3600
        )
    })
}

/// Where an in-place squash starts: the commit its first group is parented on, and the work
/// commit whose landings that commit already carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Start {
    pub parent: String,
    pub work: String,
}

/// Where a squash of the work branch at `tip` starts, given the remote ref's tip and the
/// publications newest first; `ancestor(a, b)` is whether `b` holds `a`.
///
/// A work branch that holds the remote starts on the later of the remote and the newest
/// publication it holds: what is above it is unsquashed. One that does not (the old setup, where
/// publications were written to a second ref) starts on the remote, with the landings after the
/// snapshot of the newest publication the remote holds, else after `merge_base`.
///
/// # Errors
/// The work branch is apart from the remote and shares no history with it.
pub fn start_at(
    tip: &str,
    remote: &str,
    publications: &[Publication],
    merge_base: Option<&str>,
    ancestor: impl Fn(&str, &str) -> bool,
) -> Result<Start, Refused> {
    let at = |sha: &str| Start {
        parent: sha.to_string(),
        work: sha.to_string(),
    };
    if ancestor(remote, tip) {
        return Ok(publications
            .iter()
            .find(|p| ancestor(&p.published, tip))
            .filter(|p| ancestor(remote, &p.published))
            .map_or_else(|| at(remote), |p| at(&p.published)));
    }
    let work = publications
        .iter()
        .find(|p| ancestor(&p.work, tip) && ancestor(&p.published, remote))
        .map(|p| p.work.as_str())
        .or(merge_base)
        .ok_or_else(|| {
            Refused(format!(
                "the work branch shares no history with the remote ref at {remote}: nothing written"
            ))
        })?;
    Ok(Start {
        parent: remote.to_string(),
        work: work.to_string(),
    })
}

/// The commits of a push to the work branch that no publication wrote, in the order given.
#[must_use]
pub fn unpublished(adds: &[String], publications: &[Publication]) -> Vec<String> {
    adds.iter()
        .filter(|c| !publications.iter().any(|p| &p.published == *c))
        .cloned()
        .collect()
}

/// The title of the owner ask to push the work branch.
#[must_use]
pub fn push_title(work: &str, remote: &str) -> String {
    format!("Push {work} to {remote}")
}

/// The command that pushes the work branch to its remote ref.
#[must_use]
pub fn push_command(work: &str, remote: &str) -> String {
    let (name, branch) = remote.split_once('/').unwrap_or((remote, ""));
    format!("git push {name} {work}:{branch}")
}

#[cfg(test)]
#[path = "tests/publication.rs"]
mod tests;
