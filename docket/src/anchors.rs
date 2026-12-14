//! Anchors read from the git checkouts on this machine: the head an item's citations are read at
//! when it is anchored, and what became of each citation since when it is checked.

use std::collections::HashMap;
use std::path::Path;
use std::process::Command;

use docket_core::anchor::{
    Change, Checked, Cited, Drift, Hunk, Moved, by_diff, by_text, hunks, name_status,
};

/// `git ARGS` in a directory, its output as it stands, `None` when it fails.
fn git_raw(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    git_raw(dir, args).map(|s| s.trim().to_string())
}

/// The path a citation names inside its repository: a repository under the root cites its files
/// from the root, so its own directory is taken off the front.
#[must_use]
pub fn in_repo<'a>(repo: &str, path: &'a str) -> &'a str {
    let repo = repo.trim_end_matches('/');
    if repo.is_empty() || repo == "." || repo.starts_with('@') {
        return path;
    }
    path.strip_prefix(repo)
        .and_then(|p| p.strip_prefix('/'))
        .unwrap_or(path)
}

/// The full sha of the checkout's HEAD.
///
/// # Errors
/// The directory is no git checkout, or it has no commit.
pub fn head(dir: &Path) -> Result<String, String> {
    if !dir.is_dir() || git(dir, &["rev-parse", "--is-inside-work-tree"]).as_deref() != Some("true")
    {
        return Err(format!(
            "{} is no git checkout, so nothing can be anchored to it",
            dir.display()
        ));
    }
    git(dir, &["rev-parse", "--verify", "HEAD^{commit}"])
        .ok_or_else(|| format!("{} has no commit to anchor to", dir.display()))
}

/// A file at a commit: its blob and its text, none when the commit does not hold it.
fn file_at(dir: &Path, sha: &str, path: &str) -> Option<(String, String)> {
    let blob = git(
        dir,
        &["rev-parse", "--verify", "-q", &format!("{sha}:{path}")],
    )?;
    let text = git_raw(dir, &["cat-file", "blob", &blob])?;
    Some((blob, text))
}

/// Whether the checkout holds the commit.
#[must_use]
pub fn holds_commit(dir: &Path, sha: &str) -> bool {
    git(dir, &["cat-file", "-e", &format!("{sha}^{{commit}}")]).is_some()
}

/// A citation as the body names it: its path, its line and the last line of its range.
pub type Citing = (String, Option<i64>, Option<i64>);

/// One repository's anchor as read: its head and each citation with its text, and the cited paths
/// the checkout holds uncommitted changes to, which the anchor reads as committed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Recorded {
    pub sha: String,
    pub cites: Vec<Cited>,
    pub dirty: Vec<String>,
}

/// The checkout's head and each citation, `(path, line, end)` as the body cites it, read at it.
///
/// # Errors
/// As [`head`].
pub fn record(dir: &Path, repo: &str, cites: &[Citing]) -> Result<Recorded, String> {
    let sha = head(dir)?;
    let mut out = Recorded {
        sha: sha.clone(),
        ..Recorded::default()
    };
    for (path, line, end) in cites {
        let file = in_repo(repo, path);
        let found = file_at(dir, &sha, file);
        let (blob, text) = match &found {
            Some((b, t)) => (Some(b.clone()), Some(t.as_str())),
            None => (None, None),
        };
        out.cites.push(Cited::read(path, *line, *end, blob, text));
        let status = git(dir, &["status", "--porcelain", "--", file]).unwrap_or_default();
        if !status.is_empty() && !out.dirty.contains(path) {
            out.dirty.push(path.clone());
        }
    }
    Ok(out)
}

/// Whether the checkout holds the path at its head, as a citation would read it.
#[must_use]
pub fn holds(dir: &Path, repo: &str, path: &str) -> bool {
    git(
        dir,
        &["cat-file", "-e", &format!("HEAD:{}", in_repo(repo, path))],
    )
    .is_some()
}

/// What decided a check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Basis {
    /// The diff from the anchor's commit, which the checkout holds.
    Diff,
    /// The stored text, the anchor's commit squashed into this one.
    Squashed(String),
    /// The stored text alone: neither the checkout nor the squash map holds the commit.
    Text,
}

/// One repository's anchor checked against the checkout's head.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub head: String,
    pub basis: Basis,
    /// The commit a citation the stored text could not settle was diffed from: the squashed
    /// commit, else the last commit before the anchor was recorded; none when no citation needed it.
    pub fell_back: Option<String>,
    pub checked: Vec<Checked>,
}

/// The citations judged by the diff from `base` to `head`.
fn diffed(dir: &Path, repo: &str, base: &str, head: &str, cites: &[&Cited]) -> Vec<Drift> {
    let mut paths: Vec<&str> = cites.iter().map(|c| in_repo(repo, &c.path)).collect();
    paths.sort_unstable();
    paths.dedup();
    let mut args = vec![
        "diff",
        "-U0",
        "--no-renames",
        "--no-color",
        "--no-ext-diff",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        base,
        head,
        "--",
    ];
    args.extend(paths.iter().copied());
    let by_path = hunks(&git_raw(dir, &args).unwrap_or_default());
    let status: HashMap<String, Change> = name_status(
        &git_raw(
            dir,
            &["diff", "-M", "--name-status", "--no-color", base, head],
        )
        .unwrap_or_default(),
    );
    cites
        .iter()
        .map(|c| {
            let p = in_repo(repo, &c.path);
            let h: &[Hunk] = by_path.get(p).map_or(&[], Vec::as_slice);
            match by_diff(c, h, status.get(p)) {
                Drift::Gone { renamed: Some(to) } if repo != "." && !repo.starts_with('@') => {
                    Drift::Gone {
                        renamed: Some(format!("{}/{to}", repo.trim_end_matches('/'))),
                    }
                }
                d => d,
            }
        })
        .collect()
}

/// One repository's anchor checked: the diff decides when the checkout holds the anchor's commit;
/// else the stored text does, `squashed` naming the commit the squash map resolved it into; a
/// citation the text cannot settle is diffed from that commit when the checkout holds it, else from
/// the last commit before `at`.
///
/// # Errors
/// As [`head`].
pub fn check(
    dir: &Path,
    repo: &str,
    sha: &str,
    at: &str,
    cites: &[Cited],
    squashed: Option<&str>,
) -> Result<Report, String> {
    let head = head(dir)?;
    let label = |c: &Cited, drift: Drift| Checked {
        cite: c.label(),
        drift,
    };
    if holds_commit(dir, sha) {
        let all: Vec<&Cited> = cites.iter().collect();
        let drifts = diffed(dir, repo, sha, &head, &all);
        return Ok(Report {
            checked: cites.iter().zip(drifts).map(|(c, d)| label(c, d)).collect(),
            head,
            basis: Basis::Diff,
            fell_back: None,
        });
    }
    let mut drifts: Vec<Option<Drift>> = cites
        .iter()
        .map(|c| {
            let now = file_at(dir, &head, in_repo(repo, &c.path));
            by_text(c, now.as_ref().map(|(b, t)| (b.as_str(), t.as_str())))
        })
        .collect();
    let mut fell_back = None;
    let open: Vec<&Cited> = cites
        .iter()
        .zip(&drifts)
        .filter(|(_, d)| d.is_none())
        .map(|(c, _)| c)
        .collect();
    if !open.is_empty() {
        let base = squashed
            .filter(|s| holds_commit(dir, s))
            .map(str::to_string)
            .or_else(|| {
                git(dir, &["rev-list", "-1", &format!("--before={at}"), "HEAD"])
                    .filter(|s| !s.is_empty())
            });
        let mut found = match &base {
            Some(b) => diffed(dir, repo, b, &head, &open).into_iter(),
            None => vec![Drift::Changed; open.len()].into_iter(),
        };
        for d in drifts.iter_mut().filter(|d| d.is_none()) {
            *d = found.next();
        }
        fell_back = base;
    }
    Ok(Report {
        checked: cites
            .iter()
            .zip(drifts)
            .map(|(c, d)| label(c, d.unwrap_or(Drift::Changed)))
            .collect(),
        head,
        basis: squashed.map_or(Basis::Text, |s| Basis::Squashed(s.to_string())),
        fell_back,
    })
}

/// The shifted citations of a check, as the body's rewrite takes them.
#[must_use]
pub fn moves(cites: &[Cited], checked: &[Checked]) -> Vec<Moved> {
    cites
        .iter()
        .zip(checked)
        .filter_map(|(c, k)| match (c.line, &k.drift) {
            (Some(from), Drift::Shifted { to }) => Some(Moved {
                path: c.path.clone(),
                from,
                to: *to,
            }),
            _ => None,
        })
        .collect()
}

/// The commits from `sha` to the head and the whole days between their commit times; none when the
/// checkout does not hold `sha`.
#[must_use]
pub fn behind(dir: &Path, sha: &str) -> Option<(u64, i64)> {
    if !holds_commit(dir, sha) {
        return None;
    }
    let commits = git(dir, &["rev-list", "--count", &format!("{sha}..HEAD")])?
        .parse()
        .ok()?;
    let time =
        |rev: &str| -> Option<i64> { git(dir, &["show", "-s", "--format=%ct", rev])?.parse().ok() };
    let days = (time("HEAD")? - time(sha)?).max(0) / 86_400;
    Some((commits, days))
}

#[cfg(test)]
#[path = "tests/anchors.rs"]
mod tests;
