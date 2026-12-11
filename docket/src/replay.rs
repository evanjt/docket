//! A build's change carried onto a head as one commit: the build branch from its base to its tip,
//! replayed as a three-way merge with that base. Nothing of the build branch's history becomes
//! reachable from the head, and a base the head no longer holds (a squash rewrote it) still lands,
//! since the replay reads only the base's tree.
//!
//! The base is recorded under [`base_ref`] when the build is dispatched and when its change is
//! collected, and replaced when the build is carried onto a newer head. A submodule the build
//! moved is replayed the same way inside its own repository, onto the commit the head pins, and
//! the parent's commit pins the result.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::dispatch::{git, index_git, scratch};

/// Commits and merges here run no hooks: the landing's gate is the gate.
const NO_HOOKS: &[&str] = &["-c", "core.hooksPath=/dev/null"];

/// The hidden ref a build's base is recorded under, beside its branch.
#[must_use]
pub fn base_ref(branch: &str) -> String {
    format!("refs/docket/base/{branch}")
}

/// `base` recorded as the commit `branch`'s change is taken from.
///
/// # Errors
/// git refuses the ref or `base` is no commit.
pub fn record(repo: &Path, branch: &str, base: &str) -> Result<(), String> {
    git(repo, &["update-ref", &base_ref(branch), base]).map(|_| ())
}

/// The record of `branch`'s base removed, as when the branch itself is.
pub fn forget(repo: &Path, branch: &str) {
    let _ = git(repo, &["update-ref", "-d", &base_ref(branch)]);
    let _ = git(repo, &["update-ref", "-d", &gated_ref(branch)]);
    unpark(repo, branch);
}

/// The hidden refs holding a build's old tip and the base it was taken from while a rebase of it
/// is unfinished, beside its base.
fn parked_refs(branch: &str) -> (String, String) {
    (
        format!("refs/docket/old-tip/{branch}"),
        format!("refs/docket/old-base/{branch}"),
    )
}

/// `tip` and its `base` recorded as the change a rebase of `branch` is carrying, so a rebase left
/// unfinished, which leaves the branch on the head, loses nothing.
fn park(repo: &Path, branch: &str, tip: &str, base: &str) -> Result<(), String> {
    let (tip_ref, base_ref) = parked_refs(branch);
    git(repo, &["update-ref", &tip_ref, tip])?;
    git(repo, &["update-ref", &base_ref, base]).map(|_| ())
}

/// The change a rebase of `branch` left unfinished, as its old tip and base.
fn parked(repo: &Path, branch: &str) -> Option<(String, String)> {
    let (tip_ref, base_ref) = parked_refs(branch);
    Some((commit_of(repo, &tip_ref)?, commit_of(repo, &base_ref)?))
}

fn unpark(repo: &Path, branch: &str) {
    let (tip_ref, base_ref) = parked_refs(branch);
    let _ = git(repo, &["update-ref", "-d", &tip_ref]);
    let _ = git(repo, &["update-ref", "-d", &base_ref]);
}

/// The hidden ref the tree a build's job gated is recorded under, beside its base.
#[must_use]
pub fn gated_ref(branch: &str) -> String {
    format!("refs/docket/gated/{branch}")
}

/// `tree` recorded as the tree `branch`'s job passed the gate on, when it is the tree of the
/// branch's tip; any other record is dropped.
///
/// # Errors
/// git refuses the ref or `tree` is no tree.
pub fn record_gated(repo: &Path, branch: &str, tree: &str) -> Result<(), String> {
    let tip = git(
        repo,
        &["rev-parse", &format!("refs/heads/{branch}^{{tree}}")],
    )?;
    if tip != tree {
        let _ = git(repo, &["update-ref", "-d", &gated_ref(branch)]);
        return Ok(());
    }
    git(repo, &["update-ref", &gated_ref(branch), tree]).map(|_| ())
}

/// The tree `branch`'s job passed the gate on, when one is recorded.
#[must_use]
pub fn gated_of(repo: &Path, branch: &str) -> Option<String> {
    git(
        repo,
        &["rev-parse", "--verify", "--quiet", &gated_ref(branch)],
    )
    .ok()
}

/// The commit a build's change is taken from.
#[derive(Debug)]
pub struct Base {
    pub sha: String,
    /// Whether it was recorded; a build with no record, or one whose branch no longer holds its
    /// record, is taken from where it left the head.
    pub recorded: bool,
}

/// The base of `branch`: its record when the branch holds it, else the commit it shares last
/// with `head`.
///
/// # Errors
/// The branch is missing, or shares no commit with `head` and has no record.
pub fn base_of(repo: &Path, branch: &str, head: &str) -> Result<Base, String> {
    let tip = tip_of(repo, branch)?;
    if let Some(sha) = commit_of(repo, &base_ref(branch)).filter(|b| ancestor(repo, b, &tip)) {
        return Ok(Base {
            sha,
            recorded: true,
        });
    }
    let sha = git(repo, &["merge-base", &tip, head])
        .map_err(|_| format!("{branch} records no base and shares no commit with {head}"))?;
    Ok(Base {
        sha,
        recorded: false,
    })
}

/// Whether `branch` holds commits of the head after its recorded base: a merge, or a commit `head`
/// also holds. Such a build is carried onto the head with `docket rebase` before it lands.
#[must_use]
pub fn holds_head(repo: &Path, branch: &str, head: &str) -> bool {
    let Ok(base) = base_of(repo, branch, head) else {
        return false;
    };
    if !base.recorded {
        return false;
    }
    let Ok(tip) = tip_of(repo, branch) else {
        return false;
    };
    let range = format!("{}..{tip}", base.sha);
    let merges = git(repo, &["rev-list", "--merges", &range]).unwrap_or_default();
    if !merges.is_empty() {
        return true;
    }
    git(repo, &["merge-base", &tip, head]).is_ok_and(|shared| !ancestor(repo, &shared, &base.sha))
}

/// Whether `branch` changes any file from its base: false for a build whose branch still stands on
/// its base, which has nothing to land. A branch whose base cannot be read is taken to hold one.
#[must_use]
pub fn holds_change(repo: &Path, branch: &str, head: &str) -> bool {
    let Ok(base) = base_of(repo, branch, head) else {
        return true;
    };
    let tree = |rev: &str| git(repo, &["rev-parse", &format!("{rev}^{{tree}}")]).ok();
    tip_of(repo, branch).map_or(true, |tip| tree(&tip) != tree(&base.sha))
}

/// A submodule commit the head pins once a build is carried onto it, made in or taken from the
/// submodule's repository at `dir`, on no branch yet.
#[derive(Debug, Clone)]
pub struct Pinned {
    pub dir: PathBuf,
    pub sha: String,
}

/// How a replay onto a worktree's head went.
#[derive(Debug)]
pub enum Replayed {
    /// The build is the worktree's new head, one commit whose only parent is the old head.
    Clean { sha: String, pins: Vec<Pinned> },
    /// The replay changes no file of the head: nothing was committed and the worktree is on the
    /// head as it was.
    Unchanged,
    /// The replay stopped on these files, its conflict markers in the worktree and the
    /// cherry-pick in progress.
    Conflict {
        files: Vec<String>,
        pins: Vec<Pinned>,
    },
    /// A submodule's replay conflicts in these files, named under its path, or could not be made;
    /// nothing is in progress in the worktree.
    Inside { files: Vec<String> },
}

/// `branch`'s change from `base` replayed onto the head of the worktree `tree` as one commit under
/// `message`. `repo` is the checkout whose repository of each submodule the build moved is
/// replayed in.
///
/// # Errors
/// git fails for a reason other than a conflict.
pub fn replay(
    tree: &Path,
    repo: &Path,
    branch: &str,
    base: &str,
    message: &str,
) -> Result<Replayed, String> {
    let tip = tip_of(tree, branch)?;
    let head = commit_of(tree, "HEAD").ok_or("the worktree has no head")?;
    let prepared = match prepare(tree, repo, base, &tip, &head, message)? {
        Ok(p) => p,
        Err(files) => return Ok(Replayed::Inside { files }),
    };
    pick(tree, &prepared)
}

/// The prepared commit cherry-picked onto `tree`'s head.
fn pick(tree: &Path, p: &Prepared) -> Result<Replayed, String> {
    let before = git(tree, &["rev-parse", "HEAD"])?;
    let mut args = NO_HOOKS.to_vec();
    args.extend([
        "cherry-pick",
        "--allow-empty",
        "--keep-redundant-commits",
        &p.carried,
    ]);
    if let Err(why) = git(tree, &args) {
        let files = unmerged(tree);
        if files.is_empty() {
            let _ = git(tree, &["cherry-pick", "--abort"]);
            return Err(why);
        }
        return Ok(Replayed::Conflict {
            files,
            pins: p.pins.clone(),
        });
    }
    let sha = git(tree, &["rev-parse", "HEAD"])?;
    let trees = |c: &str| git(tree, &["rev-parse", &format!("{c}^{{tree}}")]);
    if trees(&sha)? == trees(&before)? {
        git(tree, &["reset", "--hard", "--quiet", &before])?;
        return Ok(Replayed::Unchanged);
    }
    Ok(Replayed::Clean {
        sha,
        pins: p.pins.clone(),
    })
}

/// Each submodule commit the head now pins put on that submodule's branch: the branch its checkout
/// is on, else the one named `work`, moved forward when it is behind the commit. A commit that
/// cannot be put on a branch is kept under `refs/docket/pins/`, and named in what is returned.
#[must_use]
pub fn advance(pins: &[Pinned], work: &str) -> Vec<String> {
    let mut kept = Vec::new();
    for p in pins {
        if let Err(why) = put_on_branch(&p.dir, &p.sha, work) {
            let _ = git(
                &p.dir,
                &["update-ref", &format!("refs/docket/pins/{}", p.sha), &p.sha],
            );
            kept.push(format!(
                "{} in {} is kept under refs/docket/pins: {why}",
                p.sha,
                p.dir.display()
            ));
        }
    }
    kept
}

/// A submodule's branch, which landings move and a squash rewrites: the branch its checkout is on,
/// else the one named `work`.
#[must_use]
pub fn branch_in(dir: &Path, work: &str) -> Option<String> {
    git(dir, &["symbolic-ref", "--quiet", "--short", "HEAD"])
        .ok()
        .filter(|b| !b.is_empty())
        .or_else(|| commit_of(dir, &format!("refs/heads/{work}")).map(|_| work.to_string()))
}

fn put_on_branch(dir: &Path, sha: &str, work: &str) -> Result<(), String> {
    let on = git(dir, &["symbolic-ref", "--quiet", "--short", "HEAD"]).ok();
    let branch = branch_in(dir, work)
        .ok_or("its repository is on no branch and has none named like the work branch")?;
    let reference = format!("refs/heads/{branch}");
    let at = commit_of(dir, &reference).ok_or_else(|| format!("no branch {branch}"))?;
    if !ancestor(dir, &at, sha) {
        return Err(format!("{branch} is not behind it"));
    }
    if on.as_deref() == Some(branch.as_str()) {
        let mut args = NO_HOOKS.to_vec();
        args.extend(["merge", "--ff-only", "--quiet", sha]);
        git(dir, &args).map(|_| ())
    } else {
        git(dir, &["update-ref", &reference, sha, &at]).map(|_| ())
    }
}

/// `branch`'s change carried onto `onto`'s head as one commit on the branch, in no worktree, and
/// `onto`'s head recorded as its base. A conflict leaves the branch and its base as they were and
/// returns the conflicting files. A branch already on `onto`'s head with no merge is left alone.
///
/// # Errors
/// git fails for a reason other than a conflict.
pub fn carry(repo: &Path, branch: &str, onto: &str) -> Result<Vec<String>, String> {
    let head = commit_of(repo, onto).ok_or_else(|| format!("no commit {onto}"))?;
    let tip = tip_of(repo, branch)?;
    let base = base_of(repo, branch, &head)?;
    if base.sha == head && !has_merges(repo, &head, &tip) {
        return record(repo, branch, &head).map(|()| Vec::new());
    }
    let message = subject(repo, &tip)?;
    let p = match prepare(repo, repo, &base.sha, &tip, &head, &message)? {
        Ok(p) => p,
        Err(files) => return Ok(files),
    };
    let (tree, files) = merge_tree(repo, &p.from, &head, &p.carried)?;
    if !files.is_empty() {
        return Ok(files);
    }
    let sha = git(repo, &["commit-tree", &tree, "-p", &head, "-m", &message])?;
    for pin in &p.pins {
        git(&pin.dir, &["branch", "-f", branch, &pin.sha])?;
    }
    git(repo, &["branch", "-f", branch, &sha])?;
    record(repo, branch, &head)?;
    Ok(Vec::new())
}

/// `branch`'s change carried onto `onto`'s head in the worktree `tree`, which is on `branch`: the
/// branch reset to the head, the change cherry-picked onto it, and the head recorded as its base.
/// A conflict is left in progress there for the lead to settle and commit. Returns the conflicting
/// files and the branch's old tip.
///
/// # Errors
/// The worktree is not on `branch` or has changes, or git fails for a reason other than a conflict.
pub fn carry_in(
    tree: &Path,
    repo: &Path,
    branch: &str,
    onto: &str,
) -> Result<(Vec<String>, String), String> {
    let on = git(tree, &["symbolic-ref", "--quiet", "--short", "HEAD"]).unwrap_or_default();
    if on != branch {
        return Err(format!("{} is not on {branch}", tree.display()));
    }
    if !git(tree, &["status", "--porcelain", "--untracked-files=no"])?.is_empty() {
        return Err(format!(
            "{} has changes: commit or drop them",
            tree.display()
        ));
    }
    let head = commit_of(tree, onto).ok_or_else(|| format!("no commit {onto}"))?;
    let mut tip = tip_of(tree, branch)?;
    let mut base = base_of(tree, branch, &head)?.sha;
    // A branch at or behind the head after an unfinished rebase holds none of its change: the
    // recorded old tip is the change.
    if let Some((old_tip, old_base)) = parked(repo, branch).filter(|_| ancestor(tree, &tip, &head))
    {
        tip = old_tip;
        base = old_base;
    }
    if base == head && !has_merges(tree, &head, &tip) {
        record(tree, branch, &head)?;
        return Ok((Vec::new(), tip));
    }
    let message = subject(tree, &tip)?;
    let p = match prepare(tree, repo, &base, &tip, &head, &message)? {
        Ok(p) => p,
        Err(files) => return Ok((files, tip)),
    };
    park(repo, branch, &tip, &base)?;
    git(tree, &["reset", "--hard", "--quiet", &head])?;
    record(tree, branch, &head)?;
    let files = match pick(tree, &p)? {
        Replayed::Conflict { files, .. } | Replayed::Inside { files } => files,
        Replayed::Clean { .. } | Replayed::Unchanged => {
            unpark(repo, branch);
            Vec::new()
        }
    };
    for pin in &p.pins {
        git(&pin.dir, &["branch", "-f", branch, &pin.sha])?;
    }
    Ok((files, tip))
}

/// A build's change as one commit, `carried`, whose parent `from` is its base: both with each
/// submodule the build moved pinned where the head will pin it, so the parent's replay never
/// conflicts on a pin.
pub(crate) struct Prepared {
    pub from: String,
    pub carried: String,
    pub pins: Vec<Pinned>,
}

/// The build from `base` to `tip` prepared to be carried onto `head`, each submodule it moved
/// replayed first in `repo`'s repository of it; the submodules' conflicting files instead.
pub(crate) fn prepare(
    dir: &Path,
    repo: &Path,
    base: &str,
    tip: &str,
    head: &str,
    message: &str,
) -> Result<Result<Prepared, Vec<String>>, String> {
    let links = |at: &str| -> Result<BTreeMap<String, String>, String> {
        Ok(crate::job::gitlinks(dir, &["ls-tree", "-r", "-z", at], 2)?
            .into_iter()
            .collect())
    };
    let (at_base, at_tip, at_head) = (links(base)?, links(tip)?, links(head)?);
    let mut from_pins = Vec::new();
    let mut to_pins = Vec::new();
    let mut pins = Vec::new();
    let mut conflicts = Vec::new();
    for (path, was) in &at_base {
        let (Some(to), Some(onto)) = (at_tip.get(path), at_head.get(path)) else {
            continue;
        };
        if to == was {
            continue;
        }
        let sub = repo.join(path);
        match inside(&sub, was, to, onto) {
            Ok(Some(sha)) => {
                from_pins.push((path.clone(), onto.clone()));
                to_pins.push((path.clone(), sha.clone()));
                pins.push(Pinned { dir: sub, sha });
            }
            Ok(None) => {
                from_pins.push((path.clone(), onto.clone()));
                to_pins.push((path.clone(), onto.clone()));
            }
            Err(files) => conflicts.extend(files.into_iter().map(|f| format!("{path}/{f}"))),
        }
    }
    if !conflicts.is_empty() {
        return Ok(Err(conflicts));
    }
    let from = if from_pins.is_empty() {
        base.to_string()
    } else {
        let tree = pinned_tree(dir, base, &from_pins)?;
        throwaway(dir, &tree, base, "base")?
    };
    let tree = pinned_tree(dir, tip, &to_pins)?;
    let carried = throwaway(dir, &tree, &from, message)?;
    Ok(Ok(Prepared {
        from,
        carried,
        pins,
    }))
}

/// A submodule's move from `was` to `to` carried onto `onto`, the commit the head pins, in its
/// repository at `dir`: `to` itself when it already holds `onto`, nothing when `onto` holds `to`,
/// else one new commit on `onto`. The conflicting files, or why it could not be made, otherwise.
fn inside(dir: &Path, was: &str, to: &str, onto: &str) -> Result<Option<String>, Vec<String>> {
    if !crate::job::is_repository(dir) {
        return Err(vec![format!("not checked out at {}", dir.display())]);
    }
    let fail = |why: String| vec![why];
    if ancestor(dir, to, onto) {
        return Ok(None);
    }
    if ancestor(dir, onto, to) {
        return Ok(Some(to.to_string()));
    }
    let message = subject(dir, to).map_err(fail)?;
    let tree = format!("{to}^{{tree}}");
    let carried = throwaway(dir, &tree, was, &message).map_err(fail)?;
    let (merged, files) = merge_tree(dir, was, onto, &carried).map_err(fail)?;
    if !files.is_empty() {
        return Err(files);
    }
    git(dir, &["commit-tree", &merged, "-p", onto, "-m", &message])
        .map(Some)
        .map_err(fail)
}

/// The tree of `commit` with each submodule path pinned at its commit, written from a scratch
/// index.
fn pinned_tree(dir: &Path, commit: &str, pins: &[(String, String)]) -> Result<String, String> {
    let index = scratch("index");
    let at = Some(index.as_path());
    let made = (|| {
        index_git(dir, at, &["read-tree", commit])?;
        for (path, sha) in pins {
            let info = format!("160000,{sha},{path}");
            index_git(dir, at, &["update-index", "--cacheinfo", &info])?;
        }
        index_git(dir, at, &["write-tree"])
    })();
    let _ = std::fs::remove_file(&index);
    made
}

/// A commit made only to be replayed, never signed and on no branch.
fn throwaway(dir: &Path, tree: &str, parent: &str, message: &str) -> Result<String, String> {
    git(
        dir,
        &[
            "commit-tree",
            "--no-gpg-sign",
            tree,
            "-p",
            parent,
            "-m",
            message,
        ],
    )
}

/// The three-way merge of `ours` and `theirs` over `base`, in no worktree: the tree it writes and
/// the files it conflicts in, none when it is clean.
pub(crate) fn merge_tree(
    dir: &Path,
    base: &str,
    ours: &str,
    theirs: &str,
) -> Result<(String, Vec<String>), String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["merge-tree", "--write-tree", "--name-only", "--no-messages"])
        .arg(format!("--merge-base={base}"))
        .args([ours, theirs])
        .output()
        .map_err(|e| format!("git: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout);
    let mut lines = text.lines();
    let tree = lines.next().unwrap_or_default().to_string();
    match out.status.code() {
        Some(0) => Ok((tree, Vec::new())),
        Some(1) => Ok((
            tree,
            lines
                .filter(|l| !l.is_empty())
                .map(str::to_string)
                .collect(),
        )),
        _ => Err(format!(
            "git merge-tree: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )),
    }
}

/// The paths a cherry-pick in progress in `tree` leaves unmerged.
fn unmerged(tree: &Path) -> Vec<String> {
    git(tree, &["diff", "--name-only", "--diff-filter=U"])
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

fn has_merges(dir: &Path, from: &str, to: &str) -> bool {
    git(dir, &["rev-list", "--merges", &format!("{from}..{to}")]).is_ok_and(|m| !m.is_empty())
}

fn subject(dir: &Path, commit: &str) -> Result<String, String> {
    git(dir, &["log", "-1", "--format=%s", commit])
}

fn tip_of(dir: &Path, branch: &str) -> Result<String, String> {
    commit_of(dir, &format!("refs/heads/{branch}")).ok_or_else(|| format!("no branch {branch}"))
}

fn commit_of(dir: &Path, rev: &str) -> Option<String> {
    git(
        dir,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{rev}^{{commit}}"),
        ],
    )
    .ok()
}

/// Whether `a` is `b` or one of its ancestors.
fn ancestor(dir: &Path, a: &str, b: &str) -> bool {
    git(dir, &["merge-base", "--is-ancestor", a, b]).is_ok()
}
