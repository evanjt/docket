//! `docket land`: finished builds queued to land, and one gate run per checkout that takes them in
//! batches until the queue is empty: each build of a batch carried onto the work branch's head in a
//! worktree as one commit, replayed from its own base, the batch gated with the `gate` fact's
//! command, fast-forwarded and its items closed. It never pushes.
//!
//! The worktree is kept from batch to batch, reset to the work branch's head with its ignored files
//! left, so a gate that builds starts warm. Commits there run no hooks: the `gate` fact is the gate.
//!
//! A gate may scope its lanes to the paths a landing changes, which `DOCKET_LAND_PATHS` names, so a
//! break in one area can land green and fail every later build that touches it. Before a failing
//! build is sent back, the head is gated alone on that build's paths: a head that fails is red, its
//! builds go back in the queue uncounted, one critical item is filed for it, and builds are gated one
//! at a time until one lands and the new head passes on the red paths.

use std::fs;
use std::hash::{Hash, Hasher};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use docket_core::api::{
    CanaryRequest, CanaryRuns, CloseRequest, Closed, Common, DropRequest, Dropped, EditRequest,
    LandRequest, LinkRequest, Linked, MovedMany, NewRequest, Opened,
};
use docket_core::assignment::{Stage, conflict_line};
use docket_core::rows::Row;
use docket_core::{canary, fact, sweep};

use crate::cmd::write::refuse_in_job;
use crate::ctx::Ctx;
use crate::dispatch::git;
use crate::fail::{Fail, Result};
use crate::job;
use crate::replay;
use crate::row::rows_of;

/// The most lines of a gate's summary file its items carry.
const SUMMARY_LINES: usize = 300;

/// Gate run logs kept regardless of age, and the age in seconds past which one beyond that count
/// is removed: the count or the age, whichever keeps more.
const KEEP_LOGS: usize = 50;
const KEEP_SECS: u64 = 14 * 86_400;

/// Commits in the batch's worktree run no hooks. A kept worktree has whatever hooks its gate
/// installed, and a hook on every commit would run the gate once per build.
const NO_HOOKS: &[&str] = &["-c", "core.hooksPath=/dev/null"];

/// What `docket land` was asked for.
pub struct Ask<'a> {
    pub ids: &'a [String],
    /// The build sent back out of a failed gate run, and why.
    pub back: Option<(&'a str, &'a str)>,
    /// Print a gate run's log: the last gate run of this build's, or the newest when empty.
    pub log: Option<&'a str>,
    /// Run the gate loop itself on this work branch, as `docket land` starts it.
    pub run: Option<&'a str>,
    /// Run the canary loop itself on this work branch, as a landing starts it.
    pub canary: Option<&'a str>,
    /// Run the sweep itself on this work branch, as a landing starts it.
    pub sweep: Option<&'a str>,
    /// The build put at the front of the queue, queued first when it is not.
    pub first: Option<&'a str>,
}

/// Queue builds and see a gate run going, send one back, print the log, or be the gate run.
///
/// # Errors
/// Inside a job, outside a checkout on a branch, with no `gate` fact, or the server refuses.
pub fn land(ctx: &mut Ctx, ask: &Ask) -> Result<i32> {
    refuse_in_job("land")?;
    let slug = ctx.project()?;
    let here = checkout(ctx, &slug)?;
    if let Some(id) = ask.log {
        return print_log(ctx, &here, id);
    }
    if let Some(work) = ask.run {
        return lander(ctx, &slug, &here, work);
    }
    if let Some(work) = ask.canary {
        return canary_loop(ctx, &slug, &here, work);
    }
    if let Some(work) = ask.sweep {
        return sweep_loop(ctx, &slug, &here, work);
    }
    gate_of(ctx, &slug)?;
    sweep_expired(ctx, &slug, &here)?;
    let (queued, refused) = match (ask.back, ask.first) {
        (Some((id, why)), _) => {
            let queued = send_back(ctx, &slug, id, why)?;
            unfirst(&here.dir, &crate::ctx::id(id)?);
            (queued, Vec::new())
        }
        (None, Some(id)) => put_first(ctx, &slug, &here, id)?,
        (None, None) => queue(ctx, &slug, &here, ask.ids)?,
    };
    let mut queued = queued;
    let free = lock(&here.dir)?.is_some();
    let rows = rows_of(&ctx.read("/wip", &[])?);
    for id in stranded(&rows, free, |b| has_branch(&here.repo, b)) {
        let branch = rows
            .iter()
            .find(|r| r.id == id)
            .and_then(|r| r.claim_branch.clone())
            .unwrap_or_default();
        step(ctx, &slug, &branch, "queue", id, |_| {})?;
        queued.push(id.to_string());
    }
    let rows = rows_of(&ctx.read("/wip", &[])?);
    let waiting = batch(
        &rows,
        usize::MAX,
        |b| has_branch(&here.repo, b),
        &firsts(&here.dir),
    );
    let conflicts = conflict_lines(&rows);
    let started = if run_wanted(&queued, &waiting) {
        Some(keep_running(
            &slug,
            &here,
            &work_branch(ctx, &slug, &here)?,
        )?)
    } else {
        None
    };
    if ctx.json {
        let out = serde_json::json!({
            "queued": queued, "refused": refused, "started": started,
            "queue": waiting.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            "conflicts": conflicts,
            "log": here.logs(),
        });
        println!("{out}");
    } else {
        say(&queued, &refused, started, &waiting, &conflicts, &here);
    }
    Ok(i32::from(!refused.is_empty()))
}

/// A build's change carried onto the work branch's head as one commit on its branch, that head
/// recorded as its base: in no worktree, a conflict leaving the branch as it was, or in `dir`,
/// added on the branch when missing, a conflict left there to settle and commit.
///
/// # Errors
/// Inside a job, the item holds no claim whose branch is here, or git fails for a reason other than
/// a conflict.
pub fn rebase(ctx: &mut Ctx, id: &str, dir: Option<&Path>) -> Result<i32> {
    refuse_in_job("rebase")?;
    let slug = ctx.project()?;
    let here = checkout(ctx, &slug)?;
    let id = crate::ctx::id(id)?;
    let item = ctx.read(&format!("/show/{id}"), &[])?;
    let Some(branch) = item["claim_branch"].as_str().map(str::to_string) else {
        return Err(Fail::refused(format!(
            "{id} holds no claim: nothing to rebase"
        )));
    };
    if !has_branch(&here.repo, &branch) {
        return Err(Fail::refused(format!(
            "{id}'s branch {branch} is not in {}: collect it first, or run docket rebase in the repository it changes",
            here.repo.display()
        )));
    }
    let work = work_branch(ctx, &slug, &here)?;
    if work == branch {
        return Err(Fail::refused(format!(
            "{id}'s branch {branch} is the branch the work lands on"
        )));
    }
    let onto = format!("refs/heads/{work}");
    let (files, old, at) = match dir {
        None => (
            replay::carry(&here.repo, &branch, &onto).map_err(Fail::refused)?,
            None,
            None,
        ),
        Some(dir) => {
            let dir = ctx.cwd.join(dir);
            if !dir.exists() {
                let shown = dir.display().to_string();
                git(&here.repo, &["worktree", "add", "--quiet", &shown, &branch])
                    .map_err(Fail::refused)?;
            }
            let (files, old) =
                replay::carry_in(&dir, &here.repo, &branch, &onto).map_err(Fail::refused)?;
            (files, Some(old), Some(dir))
        }
    };
    let tip = git(
        &here.repo,
        &["rev-parse", "--short", &format!("refs/heads/{branch}")],
    )
    .map_err(Fail::refused)?;
    let picking = at
        .as_deref()
        .is_some_and(|d| git(d, &["rev-parse", "--quiet", "--verify", "CHERRY_PICK_HEAD"]).is_ok());
    if ctx.json {
        let out = serde_json::json!({
            "id": id, "branch": branch, "onto": work, "tip": tip, "conflicts": files,
            "worktree": at, "old_tip": old, "in_progress": picking,
        });
        println!("{out}");
    } else if files.is_empty() {
        println!("{branch} carried onto {work} as one commit, {tip}, which is now its base");
    } else {
        println!(
            "{branch}'s change conflicts with {work} in:\n{}",
            files.join("\n")
        );
        match (&at, picking) {
            (Some(d), true) => println!(
                "settle them in {}, git cherry-pick --continue, then docket land {id}; the build's old tip is {}",
                d.display(),
                old.as_deref().unwrap_or_default()
            ),
            _ => println!(
                "{branch} is left as it was; docket rebase {id} --in DIR leaves a conflict in DIR to settle"
            ),
        }
    }
    Ok(i32::from(!files.is_empty()))
}

/// What a `docket land` that queued did, in lines.
fn say(
    queued: &[String],
    refused: &[String],
    started: Option<bool>,
    waiting: &[Row],
    conflicts: &[String],
    here: &Here,
) {
    if !queued.is_empty() {
        println!("queued {}", queued.join(", "));
    }
    for why in refused {
        eprintln!("{why}");
    }
    match started {
        Some(true) => println!("a gate run started in {}", here.repo.display()),
        Some(false) => println!("a gate run is going in {}", here.repo.display()),
        None => {}
    }
    if !waiting.is_empty() {
        let ids: Vec<&str> = waiting.iter().map(|r| r.id.as_str()).collect();
        println!("to gate: {}", ids.join(", "));
    }
    for line in conflicts {
        println!("{line}");
    }
    println!("log: docket land --log [ID], or {}", here.logs().display());
}

/// The lines naming each build in the conflict stage, left out of every gate run until it is rebased.
pub(crate) fn conflict_lines(rows: &[Row]) -> Vec<String> {
    rows.iter()
        .filter_map(|r| conflict_line(&r.id, r.claim_land.as_ref()?))
        .collect()
}

/// The checkout a gate run lands in: its repository and its gate run's directory.
struct Here {
    repo: PathBuf,
    dir: PathBuf,
}

impl Here {
    /// The directory holding every kept gate run's log, `<batch>.log`.
    fn logs(&self) -> PathBuf {
        self.dir.join("logs")
    }

    /// The directory of this checkout's canary run, beside its gate run's.
    fn canary(&self) -> PathBuf {
        sibling_of(&self.dir, ".canary-")
    }

    /// The directory of this checkout's sweep run, beside its gate run's.
    fn sweep(&self) -> PathBuf {
        sibling_of(&self.dir, ".sweep-")
    }
}

/// A run's directory beside a gate run's: `prefix` for `.land-`, the same checkout name.
fn sibling_of(gate_dir: &Path, prefix: &str) -> PathBuf {
    let name = gate_dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    gate_dir.with_file_name(name.replacen(".land-", prefix, 1))
}

/// The main worktree of the repository `dir` is in, which a linked worktree shares: the checkout
/// the work branch lives in, whichever worktree `docket land` is run from.
fn main_worktree(dir: &Path, top: PathBuf) -> PathBuf {
    let common = git(
        dir,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .map(PathBuf::from);
    match common {
        Ok(c) if c.file_name().is_some_and(|n| n == ".git") => {
            c.parent().map_or(top, Path::to_path_buf)
        }
        _ => top,
    }
}

/// The branch the gate run lands on: the `work` fact when set, else the branch the checkout is on.
fn work_branch(ctx: &Ctx, slug: &str, here: &Here) -> Result<String> {
    let fact = ctx.facts_of(slug)?.skills.get("work").cloned();
    match fact.filter(|w| !w.is_empty()) {
        Some(work) => Ok(work),
        None => git(&here.repo, &["branch", "--show-current"])
            .ok()
            .filter(|b| !b.is_empty())
            .ok_or_else(|| {
                Fail::refused(format!(
                    "{} is on no branch and the work fact is unset: set it with docket skills set work BRANCH, or run docket land in the project checkout",
                    here.repo.display()
                ))
            }),
    }
}

/// The project checkout this runs in, even from a linked worktree; a gate run is given its work
/// branch instead.
fn checkout(ctx: &Ctx, slug: &str) -> Result<Here> {
    let top = git(&ctx.cwd, &["rev-parse", "--show-toplevel"])
        .map(PathBuf::from)
        .map_err(|_| {
            Fail::refused(format!(
                "{} is not inside a checkout: docket land runs in the project checkout",
                ctx.cwd.display()
            ))
        })?;
    let repo = main_worktree(&ctx.cwd, top);
    let dir = run_dir(&job::state_root(), slug, &repo);
    Ok(Here { repo, dir })
}

/// The `gate` fact, which a landing needs.
fn gate_of(ctx: &Ctx, slug: &str) -> Result<String> {
    let facts = ctx.facts_of(slug)?;
    fact::effective(&facts.skills, "gate").ok_or_else(|| {
        Fail::refused(
            "no gate fact: the command whose exit 0 lets a batch land, docket skills set gate \"...\"; build it from the gates fact (docket skills gates)",
        )
    })
}

/// Each item named, or every claim reading to land and not yet queued, queued: an ended job's
/// change collected first. Returns the ids queued and why the others were not.
fn queue(
    ctx: &mut Ctx,
    slug: &str,
    here: &Here,
    ids: &[String],
) -> Result<(Vec<String>, Vec<String>)> {
    let ids: Vec<String> = if ids.is_empty() {
        unqueued(&rows_of(&ctx.read("/wip", &[])?))
            .into_iter()
            .map(str::to_string)
            .collect()
    } else {
        ids.iter()
            .map(|i| crate::ctx::id(i))
            .collect::<Result<_>>()?
    };
    let mut queued = Vec::new();
    let mut refused = Vec::new();
    for id in ids {
        match queue_one(ctx, slug, here, &id) {
            Ok(()) => queued.push(id),
            Err(Fail::Refused(why)) => refused.push(why),
        }
    }
    Ok((queued, refused))
}

fn queue_one(ctx: &mut Ctx, slug: &str, here: &Here, id: &str) -> Result<()> {
    let item = ctx.read(&format!("/show/{id}"), &[])?;
    let Some(branch) = item["claim_branch"].as_str().map(str::to_string) else {
        return Err(Fail::refused(format!(
            "{id} holds no claim: nothing to land"
        )));
    };
    match crate::cmd::dispatch::job_waits(ctx, &item)? {
        Some(false) => {
            return Err(Fail::refused(format!(
                "{id}'s job is still running: docket jobs --wait"
            )));
        }
        Some(true) => {
            crate::cmd::dispatch::collect(ctx, id, false, None, None)?;
        }
        None => {}
    }
    if !has_branch(&here.repo, &branch) {
        return Err(Fail::refused(format!(
            "{id}'s branch {branch} is not in {}: docket land runs in the repository it changes",
            here.repo.display()
        )));
    }
    if work_branch(ctx, slug, here).is_ok_and(|work| work == branch) {
        return Err(Fail::refused(format!(
            "{id}'s branch {branch} is the branch the work lands on: run docket land from {} on the work branch",
            here.repo.display()
        )));
    }
    if let Ok(work) = work_branch(ctx, slug, here) {
        let head = format!("refs/heads/{work}");
        if !replay::holds_change(&here.repo, &branch, &head) {
            return Err(Fail::refused(format!(
                "{id}'s branch {branch} holds no change from its base, so it is skipped and nothing is queued for it: a refused collect keeps the job's change on its kept/ branch"
            )));
        }
        if replay::holds_head(&here.repo, &branch, &head) {
            return Err(Fail::refused(format!(
                "{id}'s branch {branch} holds commits of {work} after its base, which a landing never brings in: docket rebase {id} carries its change onto {work} as one commit, then docket land {id}"
            )));
        }
    }
    step(ctx, slug, &branch, "queue", id, |_| {})
}

/// `id` put at the front of the queue, and queued when it is neither queued nor gating.
fn put_first(
    ctx: &mut Ctx,
    slug: &str,
    here: &Here,
    id: &str,
) -> Result<(Vec<String>, Vec<String>)> {
    let id = crate::ctx::id(id)?;
    let row: Row = serde_json::from_value(ctx.read(&format!("/show/{id}"), &[])?)
        .map_err(|e| Fail::refused(format!("/show/{id}: {e}")))?;
    let waiting = row
        .claim_land
        .as_ref()
        .is_some_and(|l| matches!(l.stage, Stage::Queued | Stage::Gating));
    let (queued, refused) = if waiting {
        (Vec::new(), Vec::new())
    } else {
        queue(ctx, slug, here, std::slice::from_ref(&id))?
    };
    if refused.is_empty() {
        let mut list = firsts(&here.dir);
        list.retain(|i| *i != id);
        list.insert(0, id.clone());
        fs::create_dir_all(&here.dir)
            .and_then(|()| fs::write(here.dir.join("first"), list.join("\n")))
            .map_err(|e| Fail::refused(format!("{}: {e}", here.dir.display())))?;
        println!("{id} is first in the queue");
    }
    Ok((queued, refused))
}

/// The builds `docket land --first` put at the front of this checkout's queue, the latest first.
fn firsts(dir: &Path) -> Vec<String> {
    fs::read_to_string(dir.join("first"))
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect()
}

/// `id` taken off the front of the queue, once it has landed or gone back.
fn unfirst(dir: &Path, id: &str) {
    let mut list = firsts(dir);
    if list.iter().any(|i| i == id) {
        list.retain(|i| i != id);
        let _ = fs::write(dir.join("first"), list.join("\n"));
    }
}

/// One build of a failed gate run given back, and the rest of its batch queued again.
fn send_back(ctx: &mut Ctx, slug: &str, id: &str, why: &str) -> Result<Vec<String>> {
    let id = crate::ctx::id(id)?;
    let row: Row = serde_json::from_value(ctx.read(&format!("/show/{id}"), &[])?)
        .map_err(|e| Fail::refused(format!("/show/{id}: {e}")))?;
    let failed = row
        .claim_land
        .as_ref()
        .filter(|l| l.stage == Stage::GateFailed)
        .and_then(|l| l.batch.clone());
    let (Some(branch), Some(name)) = (row.claim_branch.as_deref(), failed) else {
        return Err(Fail::refused(format!(
            "{id} is not in a failed gate run: docket land --back sends one of its builds back"
        )));
    };
    step(ctx, slug, branch, "back", &id, |r| {
        r.reason = Some(why.to_string());
    })?;
    let rows = rows_of(&ctx.read("/wip", &[])?);
    let mut queued = Vec::new();
    for other in rest_of_batch(&rows, &id, &name) {
        let branch = rows
            .iter()
            .find(|r| r.id == other)
            .and_then(|r| r.claim_branch.clone())
            .unwrap_or_default();
        step(ctx, slug, &branch, "queue", other, |_| {})?;
        queued.push(other.to_string());
    }
    Ok(queued)
}

/// A landing step recorded on one item, under its claim's branch.
fn step(
    ctx: &Ctx,
    slug: &str,
    branch: &str,
    action: &str,
    id: &str,
    fill: impl FnOnce(&mut LandRequest),
) -> Result<()> {
    let mut req = LandRequest {
        common: Common {
            project: slug.to_string(),
            branch: Some(branch.to_string()),
            force: false,
        },
        action: action.to_string(),
        ids: vec![id.to_string()],
        ..LandRequest::default()
    };
    fill(&mut req);
    let _: MovedMany = ctx.api.post("land", &req)?;
    Ok(())
}

/// A gate run started in the background unless one already holds this checkout's lock; whether one
/// was started.
fn keep_running(slug: &str, here: &Here, work: &str) -> Result<bool> {
    if lock(&here.dir)?.is_none() {
        return Ok(false);
    }
    let exe = std::env::current_exe()
        .map_err(|e| Fail::refused(format!("docket land: the running docket: {e}")))?;
    for file in ["exit", "pid", "pgid", "stderr", "events.jsonl"] {
        let _ = fs::remove_file(here.dir.join(file));
    }
    let argv: Vec<String> = ["-p", slug, "land", "--run", work]
        .iter()
        .map(|w| (*w).to_string())
        .collect();
    job::detach(&here.dir, &here.repo, &exe.display().to_string(), &argv)
        .map_err(|e| Fail::refused(format!("docket land: cannot start the gate run: {e}")))?;
    Ok(true)
}

/// A canary run started in the background unless one already holds this checkout's canary lock.
fn keep_canary_running(slug: &str, here: &Here, work: &str) -> Result<bool> {
    let dir = here.canary();
    if lock(&dir)?.is_none() {
        return Ok(false);
    }
    let exe = std::env::current_exe()
        .map_err(|e| Fail::refused(format!("docket land: the running docket: {e}")))?;
    for file in ["exit", "pid", "pgid", "stderr", "events.jsonl"] {
        let _ = fs::remove_file(dir.join(file));
    }
    let argv: Vec<String> = ["-p", slug, "land", "--canary", work]
        .iter()
        .map(|w| (*w).to_string())
        .collect();
    job::detach(&dir, &here.repo, &exe.display().to_string(), &argv)
        .map_err(|e| Fail::refused(format!("docket land: cannot start the canary run: {e}")))?;
    Ok(true)
}

/// A sweep run started in the background unless one already holds this checkout's sweep lock.
fn keep_sweep_running(slug: &str, here: &Here, work: &str) -> Result<bool> {
    let dir = here.sweep();
    if lock(&dir)?.is_none() {
        return Ok(false);
    }
    let exe = std::env::current_exe()
        .map_err(|e| Fail::refused(format!("docket land: the running docket: {e}")))?;
    for file in ["exit", "pid", "pgid", "stderr", "events.jsonl"] {
        let _ = fs::remove_file(dir.join(file));
    }
    let argv: Vec<String> = ["-p", slug, "land", "--sweep", work]
        .iter()
        .map(|w| (*w).to_string())
        .collect();
    job::detach(&dir, &here.repo, &exe.display().to_string(), &argv)
        .map_err(|e| Fail::refused(format!("docket land: cannot start the sweep run: {e}")))?;
    Ok(true)
}

/// This checkout's gate run lock, taken; `None` while another process holds it. Released when the
/// file is closed, so a gate run that dies leaves it free.
fn lock(dir: &Path) -> Result<Option<fs::File>> {
    use std::os::fd::AsRawFd;
    fs::create_dir_all(dir).map_err(|e| Fail::refused(format!("{}: {e}", dir.display())))?;
    let path = dir.join("lock");
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(|e| Fail::refused(format!("{}: {e}", path.display())))?;
    // SAFETY: flock on a descriptor this function owns, which nothing else closes.
    let taken = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
    Ok(taken.then_some(file))
}

/// The file a squash writes into a checkout's gate run directory, holding its process id, while
/// it waits for the lock or holds it: a gate run stops between batches when it is there.
const SQUASH: &str = "squash";

/// Whether a live squash waits for this checkout's lock. A marker whose process is gone is removed.
fn squash_waits(dir: &Path) -> bool {
    let marker = dir.join(SQUASH);
    let Ok(text) = fs::read_to_string(&marker) else {
        return false;
    };
    let alive = text.trim().parse::<libc::pid_t>().is_ok_and(|pid| {
        // SAFETY: signal 0 sends nothing; it only asks whether the process exists.
        let sent = unsafe { libc::kill(pid, 0) } == 0;
        sent || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    });
    if !alive {
        let _ = fs::remove_file(&marker);
    }
    alive
}

/// A squash's hold on a checkout's gate run lock; dropping it removes the marker and frees the lock.
pub struct Squashing {
    marker: PathBuf,
    file: Option<fs::File>,
}

impl Drop for Squashing {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.marker);
        drop(self.file.take());
    }
}

/// This checkout's gate run lock taken for a squash: a running gate run is asked to stop after its
/// batch and waited for, and queued builds wait until the hold is dropped.
///
/// # Errors
/// Outside a checkout, or the gate run directory cannot be written.
pub fn hold_for_squash(ctx: &Ctx, slug: &str) -> Result<Squashing> {
    let here = checkout(ctx, slug)?;
    fs::create_dir_all(&here.dir)
        .map_err(|e| Fail::refused(format!("{}: {e}", here.dir.display())))?;
    let marker = here.dir.join(SQUASH);
    fs::write(&marker, std::process::id().to_string())
        .map_err(|e| Fail::refused(format!("{}: {e}", marker.display())))?;
    let mut held = Squashing { marker, file: None };
    if let Some(file) = lock(&here.dir)? {
        held.file = Some(file);
    } else {
        eprintln!(
            "a gate run holds {}: the squash waits for its batch to end",
            here.dir.display()
        );
        held.file = Some(lock_wait(&here.dir)?);
    }
    Ok(held)
}

/// The work branch's new head, `tip`, pushed from `repo` to every machine's checkout under
/// `refs/docket/head/<work>`, forced since a squash rewrites it, with the commits it pins in each
/// submodule, so a job's settle step gates its change on the head it will land on. A machine
/// that cannot be reached is said on standard error: the landing stands.
pub fn share_head(ctx: &mut Ctx, slug: &str, repo: &Path, work: &str, tip: &str) {
    let (machines, here) = match (crate::cmd::dispatch::machines(ctx), ctx.host()) {
        (Ok(m), Ok(h)) => (m, h),
        (Err(e), _) | (_, Err(e)) => {
            eprintln!("the head was shared with no machine: {e}");
            return;
        }
    };
    let args = match shared_head_args(ctx, slug, repo) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("the head was shared with no machine: {e}");
            return;
        }
    };
    let refspec = format!("+{tip}:{}", crate::settle::head_ref(work));
    for m in &machines {
        let via = crate::dispatch::Via::of(m, &here);
        let shared = via.docket(&args).and_then(|checkout| {
            let url = via.git_url(&checkout);
            crate::dispatch::push_to_machine(repo, &url, &refspec)?;
            Ok(crate::dispatch::push_pins(repo, tip, &url))
        });
        match shared {
            Ok(missed) => {
                for why in missed {
                    eprintln!("{}: a pin of the head was not shared, {why}", m.name);
                }
            }
            Err(why) => eprintln!("{}: the head was not shared, {why}", m.name),
        }
    }
}

/// The `job where` arguments that find `repo`'s checkout on a machine.
fn shared_head_args(ctx: &mut Ctx, slug: &str, repo: &Path) -> Result<Vec<String>> {
    let cwd = crate::local::realpath(&ctx.cwd);
    let root = crate::ctx::root_at(&ctx.roots.roots, slug, &cwd, None)
        .ok_or_else(|| Fail::refused(format!("{slug} has no root on this machine")))?;
    let facts = ctx.facts_of(slug)?;
    let checkout = facts
        .skills
        .get("checkout")
        .map(String::as_str)
        .filter(|c| !c.is_empty())
        .unwrap_or(".");
    Ok(crate::cmd::dispatch::head_where_args(
        slug,
        Path::new(&root),
        repo,
        checkout,
    ))
}

/// The gate run started again for the builds queued while a squash held the lock, when a `gate`
/// fact is set and any wait; whether one was started.
pub fn restart(ctx: &mut Ctx, slug: &str) -> bool {
    let Ok(here) = checkout(ctx, slug) else {
        return false;
    };
    if gate_of(ctx, slug).is_err() {
        return false;
    }
    let Ok(wip) = ctx.read("/wip", &[]) else {
        return false;
    };
    if batch(&rows_of(&wip), 1, |b| has_branch(&here.repo, b), &[]).is_empty() {
        return false;
    }
    work_branch(ctx, slug, &here)
        .and_then(|work| keep_running(slug, &here, &work))
        .unwrap_or(false)
}

/// This checkout's gate run lock, waited for until whoever holds it lets it go.
fn lock_wait(dir: &Path) -> Result<fs::File> {
    use std::os::fd::AsRawFd;
    let path = dir.join("lock");
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(|e| Fail::refused(format!("{}: {e}", path.display())))?;
    // SAFETY: flock on a descriptor this function owns, which nothing else closes.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err(Fail::refused(format!(
            "{}: {}",
            path.display(),
            std::io::Error::last_os_error()
        )));
    }
    Ok(file)
}

/// The log of the last gate run of build `id`, or the newest run's when `id` is empty.
fn print_log(ctx: &mut Ctx, here: &Here, id: &str) -> Result<i32> {
    let path = if id.is_empty() {
        newest_log(&here.logs())
    } else {
        let rows = rows_of(&ctx.read("/wip", &[])?);
        let batch = rows
            .iter()
            .find(|r| r.id.eq_ignore_ascii_case(id))
            .and_then(|r| r.claim_land.as_ref())
            .and_then(|l| l.batch.clone())
            .ok_or_else(|| Fail::refused(format!("{id} has no gate run to show")))?;
        Some(here.logs().join(format!("{batch}.log")))
    };
    match path.as_ref().map(fs::read_to_string) {
        Some(Ok(text)) => {
            print!("{text}");
            Ok(0)
        }
        _ => Err(Fail::refused(format!(
            "no gate run log is kept in {} for that",
            here.logs().display()
        ))),
    }
}

/// The most recently written `.log` in a directory.
fn newest_log(dir: &Path) -> Option<PathBuf> {
    fs::read_dir(dir)
        .ok()?
        .filter_map(std::result::Result::ok)
        .filter(|e| e.path().extension().is_some_and(|x| x == "log"))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .max()
        .map(|(_, p)| p)
}

/// The gate run: batches taken by priority, then oldest first, until none is queued, holding the
/// checkout's lock. While the head is red, one build is taken at a time and none twice on one head.
/// The lock is let go before the last look at the queue, so a build queued while it ends either is
/// seen here or finds the lock free and starts the next run.
fn lander(ctx: &mut Ctx, slug: &str, here: &Here, work: &str) -> Result<i32> {
    let Some(mut held) = lock(&here.dir)? else {
        eprintln!("another gate run holds {}", here.dir.display());
        return Ok(0);
    };
    loop {
        ctx.refresh();
        if squash_waits(&here.dir) {
            drop(held);
            eprintln!(
                "a squash waits for {}: the gate run stops between batches, and the squash starts it again",
                here.dir.display()
            );
            return Ok(0);
        }
        let gate = gate_of(ctx, slug)?;
        let skills = ctx.facts_of(slug)?.skills;
        let n = fact::land_batch(&skills);
        let resolve = fact::effective(&skills, "land_resolve");
        let canary = fact::effective(&skills, "canary");
        let run = Run {
            slug,
            here,
            work,
            gate: &gate,
            bisect: fact::land_bisect(&skills),
            lines: fact::land_log_lines(&skills),
            resolve: resolve.as_deref(),
            canary: canary.as_deref(),
            sweep_every: fact::effective(&skills, "sweep").map(|_| sweep::every_hours(&skills)),
            clean: job::Clean::of(&skills),
        };
        sweep_expired(ctx, slug, here)?;
        let red = run.recheck_red(ctx)?;
        let here_ = |b: &str| has_branch(&here.repo, b);
        queue_finished(ctx, slug, here);
        let rows = rows_of(&ctx.read("/wip", &[])?);
        let picked = pick(&rows, n, here_, &firsts(&here.dir), red.as_ref());
        if picked.is_empty() {
            drop(held);
            let rows = rows_of(&ctx.read("/wip", &[])?);
            let red = load_red(&here.dir);
            if pick(&rows, 1, here_, &[], red.as_ref()).is_empty() {
                return Ok(0);
            }
            let Some(again) = lock(&here.dir)? else {
                return Ok(0);
            };
            held = again;
            continue;
        }
        let ran = match &red {
            Some(red) => run.one_on_red(ctx, &picked, red),
            None => run.batch(ctx, &picked),
        };
        if let Err(e) = ran {
            run.requeue(ctx, &picked);
            return Err(e);
        }
    }
}

/// The finished builds nobody has queued, queued at the top of a gate round through `queue_one`,
/// so collect and its checks stay the one way a DONE becomes a queued build. A build refused is
/// left for the next round, its reason printed; a failure of the read or the collect leaves the
/// build `to land` for the lead.
fn queue_finished(ctx: &mut Ctx, slug: &str, here: &Here) {
    let Ok(wip) = ctx.read("/wip", &[]) else {
        return;
    };
    let rows = rows_of(&wip);
    let ids: Vec<String> = round_queues(&rows, |r| {
        r.claim_report.is_some()
            || r.claim_branch
                .as_deref()
                .is_some_and(|b| has_branch(&here.repo, b))
    })
    .into_iter()
    .map(str::to_string)
    .collect();
    for id in ids {
        match queue_one(ctx, slug, here, &id) {
            Ok(()) => {}
            Err(Fail::Refused(why)) => eprintln!("{why}"),
        }
    }
}

/// The canary run: each queued head, newest only, checked out in a worktree of its own and run with
/// the `canary` fact's command, holding the canary lock until none is queued. The lock is let go
/// before the last look at the queue, so a head queued as it ends either is seen here or finds the
/// lock free and starts the next run.
fn canary_loop(ctx: &mut Ctx, slug: &str, here: &Here, work: &str) -> Result<i32> {
    let dir = here.canary();
    let Some(mut lease) = lock(&dir)? else {
        return Ok(0);
    };
    loop {
        ctx.refresh();
        let skills = ctx.facts_of(slug)?.skills;
        let Some(command) = fact::effective(&skills, "canary") else {
            return Ok(0);
        };
        let Some(queued) = take_canary(&dir) else {
            drop(lease);
            if !dir.join("queued").exists() {
                return Ok(0);
            }
            let Some(again) = lock(&dir)? else {
                return Ok(0);
            };
            lease = again;
            continue;
        };
        let run = Run {
            slug,
            here,
            work,
            gate: "",
            bisect: false,
            lines: fact::land_log_lines(&skills),
            resolve: None,
            canary: Some(&command),
            sweep_every: None,
            clean: job::Clean::of(&skills),
        };
        run.canary_on(ctx, &command, &queued, canary::budget(&skills))?;
    }
}

/// The sweep run: waits for a running canary to end, then, when a sweep is due, runs the `sweep`
/// fact's command on the work branch's head in a worktree of its own. Its verdict only moves the
/// sweep item, never the red state.
fn sweep_loop(ctx: &mut Ctx, slug: &str, here: &Here, work: &str) -> Result<i32> {
    let dir = here.sweep();
    let Some(_lease) = lock(&dir)? else {
        return Ok(0);
    };
    let skills = ctx.facts_of(slug)?.skills;
    let Some(command) = fact::effective(&skills, "sweep") else {
        return Ok(0);
    };
    let every = sweep::every_hours(&skills);
    if !sweep::due(last_sweep(&dir), now_secs(), every) {
        return Ok(0);
    }
    while lock(&here.canary())?.is_none() {
        std::thread::sleep(std::time::Duration::from_secs(5));
    }
    let _ = fs::write(dir.join("last"), now_secs().to_string());
    let run = Run {
        slug,
        here,
        work,
        gate: "",
        bisect: false,
        lines: fact::land_log_lines(&skills),
        resolve: None,
        canary: None,
        sweep_every: None,
        clean: job::Clean::of(&skills),
    };
    run.sweep_on(ctx, &command)?;
    Ok(0)
}

/// The seconds since the epoch the last sweep started, if one did.
fn last_sweep(dir: &Path) -> Option<i64> {
    fs::read_to_string(dir.join("last"))
        .ok()
        .and_then(|t| t.trim().parse().ok())
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// One batch's gate run in this checkout.
struct Run<'a> {
    slug: &'a str,
    here: &'a Here,
    work: &'a str,
    gate: &'a str,
    bisect: bool,
    /// The `land_log_lines` fact: the log lines an item carries when the gate wrote no summary.
    lines: usize,
    /// The `land_resolve` fact's command, run on a conflicting replay.
    resolve: Option<&'a str>,
    /// The `canary` fact's command, run on the head after each landed batch.
    canary: Option<&'a str>,
    /// The `sweep_every` hours, when the `sweep` fact is set.
    sweep_every: Option<i64>,
    /// The `job_clean` facts: the kept worktree is cleaned between batches only while the disk is
    /// short, since its warm build is what makes a gate run quick.
    clean: job::Clean,
}

/// How a set of builds fared at the gate.
enum Gated {
    /// Every build conflicted, so nothing was gated.
    Empty,
    /// The gate passed on `base`, the work branch's head; `clean` when nothing conflicted or moved.
    /// `tip` is the worktree's head: the last build's commit, or a commit the gate made over it.
    Passed {
        merged: Vec<Merged>,
        base: String,
        tip: String,
        clean: bool,
    },
    /// The gate failed on `base`, the work branch's head the set merged onto.
    Failed {
        merged: Vec<Merged>,
        base: String,
        log: String,
    },
    /// The set could not be gated to a verdict, as the work branch kept moving.
    Stopped { merged: Vec<Merged>, why: String },
}

fn rows_of_merged(merged: Vec<Merged>) -> Vec<Row> {
    merged.into_iter().map(|m| m.row).collect()
}

/// A build carried into the batch, the commit that brought it in, and each submodule commit that
/// commit pins anew, put on its submodule's branch once the batch lands.
struct Merged {
    row: Row,
    sha: String,
    pins: Vec<replay::Pinned>,
}

impl Run<'_> {
    fn tree(&self) -> PathBuf {
        self.here.dir.join("tree")
    }

    fn head(&self) -> Result<String> {
        git(
            &self.here.repo,
            &[
                "rev-parse",
                "--verify",
                &format!("refs/heads/{}", self.work),
            ],
        )
        .map_err(Fail::refused)
    }

    /// A gate run name from `stem` whose log is not kept yet, a count added when it is.
    fn fresh(&self, stem: &str) -> String {
        let mut name = stem.to_string();
        let mut again = 1;
        while self.here.logs().join(format!("{name}.log")).exists() {
            again += 1;
            name = format!("{stem}-{again}");
        }
        name
    }

    /// The batch gated and, when the gate passes, landed and closed. A failed gate first gates the
    /// head alone on the batch's paths: a red head sends the batch back to the queue uncounted.
    /// Otherwise it splits the batch when `land_bisect` is on, and keeps its builds out as failed
    /// when it is off.
    fn batch(&self, ctx: &mut Ctx, picked: &[Row]) -> Result<()> {
        let name = self.fresh(&format!("{}-{}", job::name_of(self.work), job::now()));
        match self.gate_set(ctx, picked, &name)? {
            Gated::Empty => {}
            Gated::Passed {
                merged, base, tip, ..
            } => self.land(ctx, &merged, &base, &tip)?,
            Gated::Stopped { merged, why } => self.fail(ctx, &merged, &why)?,
            Gated::Failed { merged, base, log } => {
                let rows: Vec<Row> = merged.iter().map(|m| m.row.clone()).collect();
                if !self.red_head(ctx, &rows, &base)? {
                    if self.bisect {
                        self.settle(ctx, rows, &log, &base, &name)?;
                    } else {
                        self.fail(ctx, &merged, &log)?;
                    }
                }
            }
        }
        self.clear();
        Ok(())
    }

    /// One build gated on a red head: it lands when it passes, and goes back in the queue uncounted,
    /// marked as tried on this head, when it fails.
    fn one_on_red(&self, ctx: &mut Ctx, picked: &[Row], red: &Red) -> Result<()> {
        let name = self.fresh(&format!("{}-{}", job::name_of(self.work), job::now()));
        match self.gate_set(ctx, picked, &name)? {
            Gated::Empty => {}
            Gated::Passed {
                merged, base, tip, ..
            } => self.land(ctx, &merged, &base, &tip)?,
            Gated::Stopped { merged, why } => self.fail(ctx, &merged, &why)?,
            Gated::Failed { merged, .. } => {
                let mut red = red.clone();
                for m in &merged {
                    red.tried.push(m.row.id.clone());
                    eprintln!(
                        "{} fails on the red head {}: queued again, not sent back",
                        m.row.id,
                        short(&red.head)
                    );
                }
                save_red(&self.here.dir, Some(&red));
                self.requeue_rows(ctx, &rows_of_merged(merged))?;
            }
        }
        self.clear();
        Ok(())
    }

    /// The red state checked against the work branch's head: a head that moved is gated alone on
    /// the red paths, and a pass clears it. The red state that still holds, if any.
    fn recheck_red(&self, ctx: &mut Ctx) -> Result<Option<Red>> {
        let Some(mut red) = load_red(&self.here.dir) else {
            return Ok(None);
        };
        let head = self.head()?;
        if head == red.head {
            return Ok(Some(red));
        }
        if self.head_fails(&head, &red.paths)?.is_some() {
            eprintln!(
                "the head {} still fails on {}: one build at a time",
                short(&head),
                red.paths.join(", ")
            );
            red.head = head;
            red.tried.clear();
            save_red(&self.here.dir, Some(&red));
            return Ok(Some(red));
        }
        eprintln!(
            "the head {} passes on {}: the red state is cleared and batching resumes",
            short(&head),
            red.paths.join(", ")
        );
        save_red(&self.here.dir, None);
        self.retire(ctx, &red, &head);
        Ok(None)
    }

    /// The item filed for a red head dropped once the head passes, when nobody holds it.
    fn retire(&self, ctx: &mut Ctx, red: &Red, head: &str) {
        let why = format!(
            "the head {} of {} passes the gate on {}",
            short(head),
            self.work,
            red.paths.join(", ")
        );
        self.drop_open(ctx, &red.item, why);
    }

    /// `id` dropped with `why` when it is open and nobody holds it.
    fn drop_open(&self, ctx: &mut Ctx, id: &str, why: String) {
        let Ok(item) = ctx.read(&format!("/show/{id}"), &[]) else {
            return;
        };
        if item["state"] != "open" || !item["claim_branch"].is_null() {
            return;
        }
        let req = DropRequest {
            common: self.common_of(None),
            id: id.to_string(),
            why: Some(why),
            superseded_by: None,
        };
        if let Err(Fail::Refused(why)) = ctx.api.post::<Dropped>("drop", &req) {
            eprintln!("{id} is kept: {why}");
        }
    }

    /// Whether the head `base` fails the gate on its own on the paths `rows` change: when it does,
    /// the head is red and `rows` go back in the queue uncounted.
    fn red_head(&self, ctx: &mut Ctx, rows: &[Row], base: &str) -> Result<bool> {
        let paths = self.paths_of(rows, base);
        let Some(log) = self.head_fails(base, &paths)? else {
            return Ok(false);
        };
        self.redden(ctx, rows, base, &paths, &log)?;
        Ok(true)
    }

    /// The paths each build changes from its own base, the one its replay onto `base` starts from,
    /// sorted and once each.
    fn paths_of(&self, rows: &[Row], base: &str) -> Vec<String> {
        let mut paths: Vec<String> = rows
            .iter()
            .filter_map(|r| r.claim_branch.as_deref())
            .flat_map(|branch| {
                let from = replay::base_of(&self.here.repo, branch, base)
                    .map_or_else(|_| base.to_string(), |b| b.sha);
                git(
                    &self.here.repo,
                    &[
                        "diff",
                        "--name-only",
                        &from,
                        &format!("refs/heads/{branch}"),
                    ],
                )
                .unwrap_or_default()
                .lines()
                .map(str::to_string)
                .collect::<Vec<_>>()
            })
            .collect();
        paths.sort();
        paths.dedup();
        paths
    }

    /// The head gated alone on `paths` under a run name of its own, so its whole log is kept with
    /// the others, its verdict kept in the run's directory per head and path set: the gate's note
    /// when it fails.
    fn head_fails(&self, head: &str, paths: &[String]) -> Result<Option<String>> {
        let dir = self.here.dir.join("verdicts");
        let file = dir.join(verdict_name(head, paths));
        let kept: Vec<(String, String)> = fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|f| {
                let name = f.file_name().to_string_lossy().into_owned();
                let text = fs::read_to_string(f.path()).ok()?;
                Some((name, text))
            })
            .collect();
        match kept_verdict(head, paths, &kept) {
            Kept::Pass => return Ok(None),
            Kept::Fail(log) => return Ok(Some(log)),
            Kept::Nothing => {}
        }
        self.ready(head)?;
        eprintln!(
            "gating the head {} alone on {}",
            short(head),
            paths.join(", ")
        );
        let _ = fs::write(
            self.here.dir.join("members"),
            format!("head {}", short(head)),
        );
        let name = self.fresh(&format!(
            "{}-head-{}-{}",
            job::name_of(self.work),
            short(head),
            job::now()
        ));
        let verdict = self.gate(head, &name, paths).err();
        self.clear();
        let _ = fs::create_dir_all(&dir);
        if let Ok(old) = fs::read_dir(&dir) {
            for f in old.flatten() {
                if !f.file_name().to_string_lossy().starts_with(head) {
                    let _ = fs::remove_file(f.path());
                }
            }
        }
        let kept = verdict
            .as_ref()
            .map_or_else(|| pass_record(paths), |log| format!("fail\n{log}"));
        let _ = fs::write(&file, kept);
        Ok(verdict)
    }

    /// The head marked red on `paths`, with `rows` gone back in the queue uncounted and linked to
    /// the item filed for it: one item while the head stays red, filed the first time.
    fn redden(
        &self,
        ctx: &mut Ctx,
        rows: &[Row],
        head: &str,
        paths: &[String],
        log: &str,
    ) -> Result<()> {
        let ids: Vec<String> = rows.iter().map(|r| r.id.clone()).collect();
        let red = match load_red(&self.here.dir) {
            Some(mut red) => {
                if red.head != head {
                    red.head = head.to_string();
                    red.tried.clear();
                }
                red.paths.extend(paths.iter().cloned());
                red.paths.sort();
                red.paths.dedup();
                red.tried.extend(ids.iter().cloned());
                red
            }
            None => Red {
                head: head.to_string(),
                paths: paths.to_vec(),
                item: self.file_red(ctx, rows, head, paths, log)?,
                tried: ids.clone(),
            },
        };
        save_red(&self.here.dir, Some(&red));
        eprintln!(
            "the head {} fails the gate on its own on {}: {} queued again, not sent back; {} fixes it",
            short(head),
            paths.join(", "),
            ids.join(", "),
            red.item
        );
        let link = LinkRequest {
            common: self.common_of(None),
            a: ids,
            kind: "related".to_string(),
            b: red.item.clone(),
            remove: false,
        };
        if let Err(Fail::Refused(why)) = ctx.api.post::<Linked>("link", &link) {
            eprintln!("the held builds are not linked to {}: {why}", red.item);
        }
        self.requeue_rows(ctx, rows)
    }

    /// The critical item a red head is filed as, under the area of the last build landed here and
    /// the current release, or the backlog when there is no current release.
    fn file_red(
        &self,
        ctx: &mut Ctx,
        rows: &[Row],
        head: &str,
        paths: &[String],
        log: &str,
    ) -> Result<String> {
        let ids: Vec<&str> = rows.iter().map(|r| r.id.as_str()).collect();
        let title = format!(
            "The head {} of {} fails the gate on its own",
            short(head),
            self.work
        );
        let body = red_body(head, self.work, paths, log, &ids);
        self.open_item(ctx, rows, title, body, "critical")
    }

    /// The critical item a failing canary is filed as, naming what landed since `passed`.
    fn file_canary(
        &self,
        ctx: &mut Ctx,
        passed: Option<&str>,
        head: &str,
        log: &str,
    ) -> Result<String> {
        let title = format!("The head {} of {} fails the canary", short(head), self.work);
        let commits = passed
            .and_then(|p| {
                git(
                    &self.here.repo,
                    &["log", "--format=%h %s", &format!("{p}..{head}")],
                )
                .ok()
            })
            .unwrap_or_default();
        let closed = closed_with(
            &fs::read_to_string(self.here.dir.join("landed-items")).unwrap_or_default(),
            &commits,
        );
        let body = canary_body(head, passed, self.work, log, &commits, &closed);
        self.open_item(ctx, &[], title, body, "critical")
    }

    /// An item of `priority` under the area of the last build landed here, else of `rows`, in the
    /// current release, or the backlog when there is no current release.
    fn open_item(
        &self,
        ctx: &mut Ctx,
        rows: &[Row],
        title: String,
        body: String,
        priority: &str,
    ) -> Result<String> {
        let landed = fs::read_to_string(self.here.dir.join("landed")).unwrap_or_default();
        let area = Some(landed.trim())
            .filter(|id| !id.is_empty())
            .and_then(|id| ctx.read(&format!("/show/{id}"), &[]).ok())
            .and_then(|v| v["area"].as_str().map(str::to_string))
            .or_else(|| rows.iter().find_map(|r| r.area.clone()));
        let mut req = NewRequest {
            common: self.common_of(None),
            key: "B".to_string(),
            title,
            body: Some(body),
            priority: Some(priority.to_string()),
            release: Some(docket_core::release::CURRENT.to_string()),
            area,
            ..NewRequest::default()
        };
        let opened: Opened = match ctx.api.post("new", &req) {
            Ok(o) => o,
            Err(Fail::Refused(why)) if why.contains("no current release") => {
                req.release = None;
                ctx.api.post("new", &req)?
            }
            Err(e) => return Err(e),
        };
        Ok(opened.item.id)
    }

    /// Builds put back in the queue with no send-back, so nothing is counted against them.
    fn requeue_rows(&self, ctx: &mut Ctx, rows: &[Row]) -> Result<()> {
        for row in rows {
            self.step(ctx, row, "queue", |_| {})?;
        }
        Ok(())
    }

    /// Builds that fail the gate on the work branch's head, split in halves and gated again until
    /// the build that fails is found. The first half is gated: a passing half lands and the rest,
    /// which fails on the new head by what was already gated, is split in turn; a failing half is
    /// settled itself before the rest is gated. A build that fails alone goes back to its item with
    /// the log's tail, unless the head fails alone on its paths: then the head is red, and the build
    /// and every build not yet settled go back in the queue uncounted. Whether the head went red.
    fn settle(
        &self,
        ctx: &mut Ctx,
        mut rows: Vec<Row>,
        log: &str,
        base: &str,
        name: &str,
    ) -> Result<bool> {
        let mut log = log.to_string();
        let mut base = base.to_string();
        let mut failing = true;
        let mut splits = 0;
        while !rows.is_empty() {
            if !failing {
                splits += 1;
                match self.gate_set(ctx, &rows, &format!("{name}.{splits}"))? {
                    Gated::Empty => break,
                    Gated::Passed {
                        merged, base, tip, ..
                    } => {
                        self.land(ctx, &merged, &base, &tip)?;
                        break;
                    }
                    Gated::Stopped { merged, why } => {
                        self.fail(ctx, &merged, &why)?;
                        break;
                    }
                    Gated::Failed {
                        merged,
                        base: on,
                        log: tail,
                    } => {
                        rows = rows_of_merged(merged);
                        log = tail;
                        base = on;
                    }
                }
            }
            if rows.len() == 1 {
                if self.red_head(ctx, &rows, &base)? {
                    self.clear();
                    return Ok(true);
                }
                let why = format!(
                    "the gate fails with this build carried onto {}:\n{log}\nfix its branch and docket land {}, or docket land --back {}",
                    self.work, rows[0].id, rows[0].id
                );
                self.step(ctx, &rows[0], "failed", |r| r.log = Some(why))?;
                unfirst(&self.here.dir, &rows[0].id);
                eprintln!("{} fails the gate and stays claimed", rows[0].id);
                break;
            }
            let rest = rows.split_off(rows.len() / 2);
            let first = std::mem::replace(&mut rows, rest);
            splits += 1;
            let sub = format!("{name}.{splits}");
            match self.gate_set(ctx, &first, &sub)? {
                Gated::Empty => failing = false,
                Gated::Passed {
                    merged,
                    base,
                    tip,
                    clean,
                } => {
                    self.land(ctx, &merged, &base, &tip)?;
                    failing = clean && merged.len() == first.len();
                }
                Gated::Stopped { merged, why } => {
                    self.fail(ctx, &merged, &why)?;
                    failing = false;
                }
                Gated::Failed {
                    merged,
                    base: on,
                    log: tail,
                } => {
                    if self.settle(ctx, rows_of_merged(merged), &tail, &on, &sub)? {
                        self.requeue_rows(ctx, &rows)?;
                        self.clear();
                        return Ok(true);
                    }
                    failing = false;
                }
            }
        }
        self.clear();
        Ok(false)
    }

    /// The builds carried onto the work branch's head in a fresh worktree and gated under a batch
    /// name. A work branch that moved during the gate run is carried onto again, once.
    fn gate_set(&self, ctx: &mut Ctx, picked: &[Row], name: &str) -> Result<Gated> {
        let tree = self.tree();
        let mut base = self.head()?;
        self.ready(&base)?;
        let mut merged = self.merge_all(ctx, picked, &base)?;
        let mut moved = false;
        while !merged.is_empty() {
            let short =
                git(&self.here.repo, &["rev-parse", "--short", &base]).map_err(Fail::refused)?;
            let members: Vec<String> = merged.iter().map(|m| m.row.id.clone()).collect();
            eprintln!("gating {} on {short} as {name}", members.join(", "));
            let _ = fs::write(self.here.dir.join("members"), members.join(" "));
            for m in &merged {
                self.step(ctx, &m.row, "gating", |r| {
                    r.batch = Some(name.to_string());
                    r.base = Some(short.clone());
                    r.members.clone_from(&members);
                })?;
            }
            let paths: Vec<String> = git(&tree, &["diff", "--name-only", &base, "HEAD"])
                .unwrap_or_default()
                .lines()
                .map(str::to_string)
                .collect();
            let taken = match merged.as_slice() {
                [only] if picked.len() == 1 => {
                    let branch = only.row.claim_branch.as_deref().unwrap_or_default();
                    let replayed = git(&tree, &["rev-parse", &format!("{}^{{tree}}", only.sha)])
                        .map_err(Fail::refused)?;
                    let gated = replay::gated_of(&self.here.repo, branch);
                    takes_jobs_verdict(merged.len(), &replayed, gated.as_deref())
                }
                _ => false,
            };
            if taken {
                eprintln!(
                    "{} lands on {short} as the tree its job gated: the job's verdict is taken, no gate run",
                    members.join(", ")
                );
            } else if let Err(log) = self.gate(&base, name, &paths) {
                eprintln!("the gate failed for {}", members.join(", "));
                return Ok(Gated::Failed { merged, base, log });
            }
            let now = self.head()?;
            if now == base {
                let clean = !moved && merged.len() == picked.len();
                let tip = git(&tree, &["rev-parse", "HEAD"]).map_err(Fail::refused)?;
                let last = merged.last().map(|m| m.sha.clone()).unwrap_or_default();
                if !descends(&tree, &last, &tip) {
                    let why =
                        "the gate moved the batch's worktree off its builds' commits".to_string();
                    return Ok(Gated::Stopped { merged, why });
                }
                if tip != last {
                    eprintln!("the gate committed over the batch: landing its commits too");
                }
                return Ok(Gated::Passed {
                    merged,
                    base,
                    tip,
                    clean,
                });
            }
            if moved {
                let why = format!("{} moved twice during the gate run", self.work);
                return Ok(Gated::Stopped { merged, why });
            }
            moved = true;
            base = now;
            eprintln!(
                "{} moved during the gate run: merging onto it again",
                self.work
            );
            self.ready(&base)?;
            let rows: Vec<Row> = merged.into_iter().map(|m| m.row).collect();
            merged = self.merge_all(ctx, &rows, &base)?;
        }
        Ok(Gated::Empty)
    }

    /// A gated set fast-forwarded onto the work branch at `tip`, which holds every build's commit,
    /// each submodule commit it pins anew put on its submodule's branch, and closed.
    fn land(&self, ctx: &mut Ctx, merged: &[Merged], base: &str, tip: &str) -> Result<()> {
        if let Err(why) = self.fast_forward(base, tip) {
            return self.fail(ctx, merged, &why);
        }
        for m in merged {
            for why in replay::advance(&m.pins, self.work) {
                eprintln!("{}: {why}", m.row.id);
            }
        }
        share_head(ctx, self.slug, &self.here.repo, self.work, tip);
        self.close(ctx, merged)?;
        self.canary_after_landing(ctx);
        self.sweep_after_landing();
        Ok(())
    }

    /// Each build carried onto the worktree's head as one commit under its commit's subject: its
    /// change from its own base, replayed as a three-way merge with that base, so nothing of its
    /// branch's history is brought in. One that conflicts is handed to the `land_resolve` command
    /// when there is one, and left out with its files named on its item when there is none, it
    /// does not settle the replay, or the conflict is inside a submodule.
    fn merge_all(&self, ctx: &mut Ctx, rows: &[Row], base: &str) -> Result<Vec<Merged>> {
        let tree = self.tree();
        let mut out = Vec::new();
        for row in rows {
            let branch = row.claim_branch.clone().unwrap_or_default();
            let reference = format!("refs/heads/{branch}");
            let message =
                git(&tree, &["log", "-1", "--format=%s", &reference]).map_err(Fail::refused)?;
            let before = git(&tree, &["rev-parse", "HEAD"]).map_err(Fail::refused)?;
            let from = replay::base_of(&self.here.repo, &branch, &before)
                .map_err(Fail::refused)?
                .sha;
            let replayed = replay::replay(&tree, &self.here.repo, &branch, &from, &message)
                .map_err(Fail::refused)?;
            let (files, pins, settle) = match replayed {
                replay::Replayed::Clean { sha, pins } => {
                    out.push(Merged {
                        row: row.clone(),
                        sha,
                        pins,
                    });
                    continue;
                }
                replay::Replayed::Unchanged => {
                    let why = format!(
                        "{} replays to no change on {}: its branch holds nothing the head lacks, so landing it would close the item with an empty commit; rebase it again, or close the item as needing no change",
                        row.id, self.work
                    );
                    eprintln!("{why}");
                    self.step(ctx, row, "failed", |r| r.log = Some(why))?;
                    continue;
                }
                replay::Replayed::Conflict { files, pins } => (files, pins, true),
                replay::Replayed::Inside { files } => (files, Vec::new(), false),
            };
            if settle && self.resolved(row, &branch, &message, &files, base, &before) {
                eprintln!(
                    "{} conflicted in {}; land_resolve settled it",
                    row.id,
                    files.join(", ")
                );
                let sha = git(&tree, &["rev-parse", "HEAD"]).map_err(Fail::refused)?;
                out.push(Merged {
                    row: row.clone(),
                    sha,
                    pins,
                });
                continue;
            }
            let _ = git(&tree, &["cherry-pick", "--abort"]);
            let _ = git(&tree, &["reset", "--hard", "--quiet", &before]);
            eprintln!("{} conflicts in {}", row.id, files.join(", "));
            self.step(ctx, row, "conflict", |r| r.files = files)?;
        }
        Ok(out)
    }

    /// Whether the `land_resolve` command settled a conflicting replay of `branch` onto `before`:
    /// it exited 0, left no path unmerged, and the worktree's head is one commit on `before`,
    /// committed here under `message` when the command left it staged. Its output goes to the
    /// run's `resolve.log`.
    fn resolved(
        &self,
        row: &Row,
        branch: &str,
        message: &str,
        files: &[String],
        base: &str,
        before: &str,
    ) -> bool {
        let tree = self.tree();
        let settled = match self.resolve {
            None => settle_appends(&tree, files),
            Some(command) => self.run_resolve(command, row, branch, files, base),
        };
        if !settled {
            return false;
        }
        if git(
            &tree,
            &["rev-parse", "--quiet", "--verify", "CHERRY_PICK_HEAD"],
        )
        .is_ok()
        {
            let mut args = NO_HOOKS.to_vec();
            args.extend([
                "commit",
                "--quiet",
                "--allow-empty",
                "--no-edit",
                "-m",
                message,
            ]);
            if git(&tree, &args).is_err() {
                return false;
            }
        }
        let head = git(&tree, &["rev-parse", "HEAD"]).unwrap_or_default();
        let parents = git(&tree, &["log", "-1", "--format=%P", "HEAD"]).unwrap_or_default();
        head != before && parents == before
    }

    /// Runs the `land_resolve` command on the conflicting replay: whether it exited 0 and left no
    /// path unmerged. Its output goes to the run's `resolve.log`.
    fn run_resolve(
        &self,
        command: &str,
        row: &Row,
        branch: &str,
        files: &[String],
        base: &str,
    ) -> bool {
        let tree = self.tree();
        let path = self.here.dir.join("resolve.log");
        let Ok(mut log) = fs::OpenOptions::new().create(true).append(true).open(&path) else {
            return false;
        };
        let _ = writeln!(log, "== {} on {base}: {}", row.id, files.join(" "));
        let Ok(err) = log.try_clone() else {
            return false;
        };
        let status = Command::new("sh")
            .arg("-c")
            .arg(command)
            .current_dir(&tree)
            .env("DOCKET_LAND_BASE", base)
            .env("DOCKET_LAND_ITEM", &row.id)
            .env("DOCKET_LAND_BRANCH", branch)
            .env("DOCKET_LAND_FILES", files.join("\n"))
            .stdin(Stdio::null())
            .stdout(log)
            .stderr(err)
            .status();
        status.is_ok_and(|s| s.success()) && unmerged(&tree).is_empty()
    }

    /// The `gate` command run in the batch's worktree with `DOCKET_LAND_BASE` set to the head the
    /// batch was carried onto, `DOCKET_LAND_PATHS` to the paths it changes, one per line, and
    /// `DOCKET_LAND_SUMMARY` to a file the gate may write its failing blocks to. Its output is the
    /// run's whole log, kept as `logs/<name>.log`; when it does not exit 0 the error is the status,
    /// where the log is, and the summary or the log's last lines.
    fn gate(&self, base: &str, name: &str, paths: &[String]) -> std::result::Result<(), String> {
        let logs = self.here.logs();
        fs::create_dir_all(&logs).map_err(|e| format!("{}: {e}", logs.display()))?;
        prune_logs(&logs);
        let path = logs.join(format!("{name}.log"));
        let summary = logs.join(format!("{name}.summary"));
        let _ = fs::remove_file(&summary);
        let log = fs::File::create(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let err = log.try_clone().map_err(|e| e.to_string())?;
        let status = Command::new("sh")
            .arg("-c")
            .arg(self.gate)
            .current_dir(self.tree())
            .env("DOCKET_LAND_BASE", base)
            .env("DOCKET_LAND_PATHS", paths.join("\n"))
            .env("DOCKET_LAND_SUMMARY", &summary)
            .stdin(Stdio::null())
            .stdout(log)
            .stderr(err)
            .status()
            .map_err(|e| format!("the gate could not start: {e}"))?;
        if status.success() {
            let _ = fs::remove_file(&summary);
            return Ok(());
        }
        let text = fs::read_to_string(&path).unwrap_or_default();
        let block = fs::read_to_string(&summary).ok();
        let _ = fs::remove_file(&summary);
        let at = format!("{}:{}", machine(), path.display());
        Err(gate_note(
            &status.to_string(),
            &text,
            block.as_deref(),
            self.lines,
            &at,
        ))
    }

    /// The checkout's work branch moved to the batch's tip, which holds its head.
    fn fast_forward(&self, base: &str, tip: &str) -> std::result::Result<(), String> {
        let on = git(&self.here.repo, &["branch", "--show-current"]).unwrap_or_default();
        if on == self.work {
            git(&self.here.repo, &["merge", "--ff-only", "--quiet", tip]).map(|_| ())
        } else {
            let reference = format!("refs/heads/{}", self.work);
            git(&self.here.repo, &["update-ref", &reference, tip, base]).map(|_| ())
        }
        .map_err(|why| format!("{} could not be fast-forwarded: {why}", self.work))
    }

    /// Each build closed with the sha that brought it in, under its claim's branch, and the branch
    /// and the worktree removed.
    fn close(&self, ctx: &mut Ctx, merged: &[Merged]) -> Result<()> {
        for m in merged {
            let branch = m.row.claim_branch.clone().unwrap_or_default();
            let short =
                git(&self.here.repo, &["rev-parse", "--short", &m.sha]).map_err(Fail::refused)?;
            let (mine, awaiting) = self.sides(ctx, &m.row.id, &branch, &short)?;
            let prior = m.row.claim_land.as_ref().and_then(|l| l.note.as_deref());
            match settle(prior, &mine, &awaiting) {
                Settled::Wait(landed) => {
                    self.step(ctx, &m.row, "queue", |r| r.log = Some(landed))?;
                    eprintln!(
                        "landed {} as {mine}; it still awaits {}",
                        m.row.id,
                        awaiting.join(", ")
                    );
                }
                Settled::Close(resolution) => {
                    let req = CloseRequest {
                        common: self.common(&branch),
                        id: m.row.id.clone(),
                        resolution: Some(resolution.clone()),
                        gates: Some("passed".to_string()),
                        runner: None,
                        model: None,
                    };
                    let _: Closed = ctx.api.post("close", &req)?;
                    eprintln!("landed {} as {resolution}", m.row.id);
                    note_closed(&self.here.dir, &m.row.id, &resolution);
                }
            }
            let _ = fs::write(self.here.dir.join("landed"), &m.row.id);
            unfirst(&self.here.dir, &m.row.id);
            match git(&self.here.repo, &["branch", "-D", &branch]) {
                Ok(_) => replay::forget(&self.here.repo, &branch),
                Err(why) => eprintln!("{branch} is kept: {why}"),
            }
        }
        self.clear();
        Ok(())
    }

    /// This repository's `REPO@SHA` for a build naming several repositories (the bare sha for one
    /// naming one), and the other repositories that still hold its branch.
    fn sides(
        &self,
        ctx: &mut Ctx,
        id: &str,
        branch: &str,
        short: &str,
    ) -> Result<(String, Vec<String>)> {
        let item = ctx.read(&format!("/show/{id}"), &[])?;
        let named = crate::cmd::dispatch::repos_named(&item);
        if named.len() < 2 {
            return Ok((short.to_string(), Vec::new()));
        }
        let mut mine = short.to_string();
        let mut awaiting = Vec::new();
        for name in named.iter().map(|n| n.as_deref().unwrap_or(".")) {
            let dir = crate::cmd::dispatch::lead_repo(ctx, self.slug, Some(name))?;
            if crate::cmd::dispatch::same_repo(&dir, &self.here.repo) {
                mine = format!("{name}@{short}");
            } else if has_branch(&dir, branch) {
                awaiting.push(name.to_string());
            }
        }
        Ok((mine, awaiting))
    }

    /// Each build of a batch that did not land recorded as failed with why, and the worktree removed.
    fn fail(&self, ctx: &mut Ctx, merged: &[Merged], why: &str) -> Result<()> {
        for m in merged {
            self.step(ctx, &m.row, "failed", |r| r.log = Some(why.to_string()))?;
        }
        self.clear();
        Ok(())
    }

    fn step(
        &self,
        ctx: &Ctx,
        row: &Row,
        action: &str,
        fill: impl FnOnce(&mut LandRequest),
    ) -> Result<()> {
        let branch = row.claim_branch.clone().unwrap_or_default();
        step(ctx, self.slug, &branch, action, &row.id, fill)
    }

    fn common(&self, branch: &str) -> Common {
        self.common_of(Some(branch))
    }

    fn common_of(&self, branch: Option<&str>) -> Common {
        Common {
            project: self.slug.to_string(),
            branch: branch.map(str::to_string),
            force: false,
        }
    }

    /// The builds of a batch that a failed run left gating queued again, so the server sees no gate
    /// run going and the next run takes them. A post that fails too leaves them to `docket land`.
    fn requeue(&self, ctx: &mut Ctx, picked: &[Row]) {
        self.clear();
        let Ok(read) = ctx.read("/wip", &[]) else {
            return;
        };
        let ids: Vec<String> = picked.iter().map(|r| r.id.clone()).collect();
        let rows = rows_of(&read);
        for id in still_gating(&rows, &ids) {
            if let Some(row) = rows.iter().find(|r| r.id == id) {
                let _ = self.step(ctx, row, "queue", |_| {});
            }
        }
    }

    /// A canary queued on the work branch's head, recorded on the server, and one started unless it
    /// is running: there is none without the `canary` fact. A failure to queue, record or start is
    /// told, never fails the landing.
    fn canary_after_landing(&self, ctx: &mut Ctx) {
        if self.canary.is_none() {
            return;
        }
        let Ok(head) = self.head() else {
            return;
        };
        let dir = self.here.canary();
        let replaced = match queue_canary(&dir, &head) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("the canary is not queued: {e}");
                return;
            }
        };
        self.record_canary(
            ctx,
            CanaryRequest {
                step: canary::QUEUED.to_string(),
                head,
                replaced,
                ..CanaryRequest::default()
            },
        );
        if let Err(why) = keep_canary_running(self.slug, self.here, self.work) {
            eprintln!("the canary is not started: {why:?}");
        }
    }

    /// A sweep run started unless one is going, when the `sweep` fact is set and a sweep is due. A
    /// failure to start is told, never fails the landing.
    fn sweep_after_landing(&self) {
        let Some(every) = self.sweep_every else {
            return;
        };
        if !sweep::due(last_sweep(&self.here.sweep()), now_secs(), every) {
            return;
        }
        if let Err(why) = keep_sweep_running(self.slug, self.here, self.work) {
            eprintln!("the sweep is not started: {why:?}");
        }
    }

    /// The sweep command run on the work branch's head in a worktree of its own, and its item moved
    /// by the verdict.
    fn sweep_on(&self, ctx: &mut Ctx, command: &str) -> Result<()> {
        let head = self.head()?;
        let dir = self.here.sweep();
        let tree = dir.join("tree");
        self.ready_at(&tree, &head)?;
        let _ = fs::write(dir.join("members"), format!("head {}", short(&head)));
        let name = self.fresh(&format!(
            "{}-sweep-{}-{}",
            job::name_of(self.work),
            short(&head),
            job::now()
        ));
        let logs = self.here.logs();
        let _ = fs::create_dir_all(&logs);
        prune_logs(&logs);
        let verdict = run_check(
            "the sweep",
            command,
            &tree,
            &head,
            &logs.join(format!("{name}.log")),
            None,
        );
        clear_tree(&tree);
        eprintln!(
            "the sweep on {} {}",
            short(&head),
            if verdict.is_ok() { "passed" } else { "failed" }
        );
        self.apply_sweep(ctx, &head, verdict.err().as_deref())
    }

    /// The sweep item moved by a verdict: filed on the first failure, its body replaced while it
    /// is open, dropped by a pass while it is unclaimed.
    fn apply_sweep(&self, ctx: &mut Ctx, head: &str, failure: Option<&str>) -> Result<()> {
        let file = self.here.sweep().join("item");
        let id = fs::read_to_string(&file).ok().map(|t| t.trim().to_string());
        let shown = id
            .as_deref()
            .filter(|i| !i.is_empty())
            .and_then(|i| ctx.read(&format!("/show/{i}"), &[]).ok());
        let open = shown
            .as_ref()
            .filter(|v| v["state"] == "open")
            .map(|v| sweep::Open {
                claimed: !v["claim_branch"].is_null(),
            });
        let body = sweep_body(head, self.work, failure.unwrap_or_default());
        match (sweep::step(open, failure.is_none()), id) {
            (sweep::Step::File, _) => {
                let item = self.open_item(ctx, &[], sweep::title(self.work), body, "normal")?;
                let _ = fs::write(&file, &item);
                eprintln!("the sweep fails on {}: {item} is filed", short(head));
            }
            (sweep::Step::Replace, Some(id)) => {
                let req = EditRequest {
                    common: self.common_of(None),
                    id,
                    body: Some(body),
                    ..EditRequest::default()
                };
                if let Err(Fail::Refused(why)) = ctx.api.post::<serde_json::Value>("edit", &req) {
                    eprintln!("the sweep item is kept as it was: {why}");
                }
            }
            (sweep::Step::Drop, Some(id)) => {
                let req = DropRequest {
                    common: self.common_of(None),
                    id: id.clone(),
                    why: Some(format!("the sweep passes on the head {}", short(head))),
                    superseded_by: None,
                };
                if let Err(Fail::Refused(why)) = ctx.api.post::<Dropped>("drop", &req) {
                    eprintln!("{id} is kept: {why}");
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// A canary step recorded on the project, under the work branch, from this machine. A server that
    /// refuses it is told, and the canary goes on.
    fn record_canary(&self, ctx: &mut Ctx, step: CanaryRequest) {
        let req = CanaryRequest {
            common: self.common(self.work),
            machine: Some(machine()),
            ..step
        };
        if let Err(e) = ctx.api.post::<CanaryRuns>("canary", &req) {
            eprintln!(
                "the canary's {} on {} is not recorded: {e}",
                req.step,
                short(&req.head)
            );
        }
    }

    /// The canary command run on the queued head in a worktree of its own, not the gate's, its
    /// verdict and wall time recorded on the server, and the red state moved by its verdict.
    fn canary_on(
        &self,
        ctx: &mut Ctx,
        command: &str,
        queued: &Queued,
        budget: Option<i64>,
    ) -> Result<()> {
        let head = queued.head.as_str();
        let dir = self.here.canary();
        let tree = dir.join("tree");
        self.ready_at(&tree, head)?;
        let _ = fs::write(dir.join("members"), format!("head {}", short(head)));
        let name = self.fresh(&format!(
            "{}-canary-{}-{}",
            job::name_of(self.work),
            short(head),
            job::now()
        ));
        let logs = self.here.logs();
        let _ = fs::create_dir_all(&logs);
        prune_logs(&logs);
        let started = std::time::Instant::now();
        let summary = logs.join(format!("{name}.summary"));
        let verdict = run_canary(
            command,
            &tree,
            head,
            &logs.join(format!("{name}.log")),
            &summary,
        );
        let wall = i64::try_from(started.elapsed().as_secs()).unwrap_or(i64::MAX);
        clear_tree(&tree);
        if verdict.is_ok() {
            let dir = self.here.dir.join("verdicts");
            let _ = fs::create_dir_all(&dir);
            let _ = fs::write(dir.join(canary_verdict_name(head)), CANARY_PASS);
        }
        let step = if verdict.is_ok() { "passed" } else { "failed" };
        eprintln!("the canary on {} {step}", short(head));
        self.record_canary(
            ctx,
            CanaryRequest {
                step: step.to_string(),
                head: head.to_string(),
                replaced: queued.replaced.clone(),
                wall: Some(wall),
                ..CanaryRequest::default()
            },
        );
        if verdict.is_ok() {
            let lanes = fs::read_to_string(&summary).unwrap_or_default();
            self.apply_budget(ctx, budget, head, wall, &lanes);
        }
        self.apply_canary(ctx, head, verdict.err().as_deref())
    }

    /// The one item a passing canary over the `suite_budget` files, none while the one it filed is
    /// open. A failure to file is told, never fails the canary.
    fn apply_budget(&self, ctx: &mut Ctx, budget: Option<i64>, head: &str, wall: i64, lanes: &str) {
        let file = self.here.canary().join("budget");
        let open = fs::read_to_string(&file)
            .ok()
            .map(|t| t.trim().to_string())
            .filter(|i| !i.is_empty())
            .and_then(|i| ctx.read(&format!("/show/{i}"), &[]).ok())
            .is_some_and(|v| v["state"] == "open");
        let Some(minutes) = budget.filter(|_| canary::over_budget(wall, budget, open)) else {
            return;
        };
        let body = canary::budget_body(head, self.work, wall, minutes, lanes);
        let title = canary::budget_title(wall, minutes);
        match self.open_item(ctx, &[], title, body, "normal") {
            Ok(item) => {
                let _ = fs::write(&file, &item);
                eprintln!(
                    "the canary on {} ran over the suite budget: {item} is filed",
                    short(head)
                );
            }
            Err(e) => eprintln!("the suite budget item is not filed: {e:?}"),
        }
    }

    /// The canary's own record moved by its verdict: an item filed for a failure no open item
    /// has, the items nobody holds dropped when a later head passes. The gate's red state is never
    /// written, so builds keep batching.
    fn apply_canary(&self, ctx: &mut Ctx, head: &str, failure: Option<&str>) -> Result<()> {
        let path = self.here.canary().join("canary.json");
        let mut record = load_canary(&path);
        match canary_step(&record, failure.map(failing_blocks)) {
            CanaryStep::Nothing => {}
            CanaryStep::Pass => {
                for open in record_pass(&mut record, head) {
                    let why = format!(
                        "the head {} of {} passes the canary",
                        short(head),
                        self.work
                    );
                    self.drop_open(ctx, &open.item, why);
                }
            }
            CanaryStep::File(blocks) => {
                let item = self.file_canary(
                    ctx,
                    record.passed.as_deref(),
                    head,
                    failure.unwrap_or_default(),
                )?;
                eprintln!("the head {} fails the canary: {item} is filed", short(head));
                record.items.push(CanaryItem { item, blocks });
            }
        }
        save_canary(&path, &record);
        Ok(())
    }

    /// The batch's worktree emptied of what a batch left: a replay in progress, staged and untracked
    /// files. Ignored files stay, so the next gate's caches are warm.
    fn clear(&self) {
        clear_tree(&self.tree());
    }

    /// The kept worktree at `base`, clean, or a new one when there is none or it cannot be reset.
    fn ready(&self, base: &str) -> Result<()> {
        self.ready_at(&self.tree(), base)
    }

    /// A worktree at `tree`, as [`Self::ready`] makes the batch's.
    fn ready_at(&self, tree: &Path, base: &str) -> Result<()> {
        if tree.join(".git").exists() {
            clear_tree(tree);
            if git(tree, &["checkout", "--quiet", "--force", "--detach", base]).is_ok()
                && git(tree, &["clean", "-ffdq"]).is_ok()
            {
                let logs = self.here.dir.parent().unwrap_or(&self.here.dir);
                self.clean.tidy(job::Moment::Gate, tree, logs);
                return Ok(());
            }
            let _ = git(
                &self.here.repo,
                &["worktree", "remove", "--force", &tree.display().to_string()],
            );
            let _ = fs::remove_dir_all(tree);
        }
        let _ = git(&self.here.repo, &["worktree", "prune"]);
        git(
            &self.here.repo,
            &[
                "worktree",
                "add",
                "--detach",
                &tree.display().to_string(),
                base,
            ],
        )
        .map(|_| ())
        .map_err(Fail::refused)
    }
}

/// A worktree emptied of a replay in progress, staged and untracked files; ignored files stay.
fn clear_tree(tree: &Path) {
    if !tree.join(".git").exists() {
        return;
    }
    let _ = git(tree, &["cherry-pick", "--abort"]);
    let _ = git(tree, &["merge", "--abort"]);
    let _ = git(tree, &["reset", "--hard", "--quiet"]);
    let _ = git(tree, &["clean", "-ffdq"]);
}

/// The built-in settlement, used when `land_resolve` is unset: every conflicted file is rebuilt
/// from its three stages and kept only when each conflict hunk is an append (see
/// `settle_appended`). The files are staged and the replay committed by the caller's check of
/// `CHERRY_PICK_HEAD`; any file that does not qualify leaves the whole replay conflicted.
fn settle_appends(tree: &Path, files: &[String]) -> bool {
    let mut settled = Vec::new();
    for file in files {
        let stage = |n: u8| git(tree, &["show", &format!(":{n}:{file}")]).ok();
        let (Some(base), Some(ours), Some(theirs)) = (stage(1), stage(2), stage(3)) else {
            return false;
        };
        let dir = tree.join(".git");
        let dir = if dir.is_dir() {
            dir
        } else {
            std::env::temp_dir()
        };
        let name = format!("docket-settle-{}", std::process::id());
        let paths = ["ours", "base", "theirs"].map(|k| dir.join(format!("{name}-{k}")));
        let wrote = [&ours, &base, &theirs]
            .iter()
            .zip(&paths)
            .all(|(text, path)| fs::write(path, format!("{text}\n")).is_ok());
        let merged = wrote
            .then(|| {
                Command::new("git")
                    .current_dir(tree)
                    .args(["merge-file", "-p", "--diff3"])
                    .args(&paths)
                    .output()
                    .ok()
            })
            .flatten();
        for path in &paths {
            let _ = fs::remove_file(path);
        }
        let Some(out) = merged else {
            return false;
        };
        let Some(text) = settle_appended(&String::from_utf8_lossy(&out.stdout)) else {
            return false;
        };
        settled.push((file, text));
    }
    for (file, text) in settled {
        if fs::write(tree.join(file), text).is_err() || git(tree, &["add", "--", file]).is_err() {
            return false;
        }
    }
    true
}

/// The text of a three-way merge written with `--diff3`, with each conflict hunk settled by
/// keeping ours then theirs, or `None` when any hunk has a non-empty base or a side that is empty
/// or is not a run of whole items (its brackets do not balance). Text without a hunk is `None`.
fn settle_appended(text: &str) -> Option<String> {
    let mut out = String::new();
    let (mut ours, mut base, mut theirs) = (String::new(), String::new(), String::new());
    let mut part = 0;
    let mut hunks = 0;
    for line in text.split_inclusive('\n') {
        match (part, line) {
            (0, l) if l.starts_with("<<<<<<<") => part = 1,
            (1, l) if l.starts_with("|||||||") => part = 2,
            (2, l) if l.starts_with("=======") => part = 3,
            (3, l) if l.starts_with(">>>>>>>") => {
                let whole = |side: &str| {
                    side.ends_with('\n')
                        && !side.trim().is_empty()
                        && ["{}", "()", "[]"].iter().all(|pair| {
                            let (o, c) = (pair.as_bytes()[0], pair.as_bytes()[1]);
                            side.bytes().filter(|b| *b == o).count()
                                == side.bytes().filter(|b| *b == c).count()
                        })
                };
                if !base.is_empty() || !whole(&ours) || !whole(&theirs) {
                    return None;
                }
                out.push_str(&ours);
                out.push_str(&theirs);
                (ours, base, theirs) = Default::default();
                part = 0;
                hunks += 1;
            }
            (0, l) => out.push_str(l),
            (1, l) => ours.push_str(l),
            (2, l) => base.push_str(l),
            (_, l) => theirs.push_str(l),
        }
    }
    (part == 0 && hunks > 0).then_some(out)
}

/// The paths a replay in progress in `tree` leaves unmerged.
fn unmerged(tree: &Path) -> Vec<String> {
    git(tree, &["diff", "--name-only", "--diff-filter=U"])
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

/// Whether a batch of `batch` builds lands on its job's verdict: one build whose replayed tree is
/// the tree its job gated. A batch of two or more, another tree or no record is gated.
fn takes_jobs_verdict(batch: usize, replayed: &str, gated: Option<&str>) -> bool {
    batch == 1 && gated == Some(replayed)
}

/// Whether `tip` is `sha` or has it as an ancestor.
fn descends(tree: &Path, sha: &str, tip: &str) -> bool {
    !sha.is_empty() && git(tree, &["merge-base", "--is-ancestor", sha, tip]).is_ok()
}

/// What a build does once it has landed in one repository: closes with every `REPO@SHA`, or waits
/// with those landed so far while `awaiting` repositories still hold its branch.
#[derive(Debug, PartialEq, Eq)]
enum Settled {
    Close(String),
    Wait(String),
}

/// `prior` is the note the build was last queued with, the `REPO@SHA` words landed before; `mine`
/// is this repository's. A build naming one repository has no prior and nothing awaiting.
fn settle(prior: Option<&str>, mine: &str, awaiting: &[String]) -> Settled {
    let mut landed: Vec<&str> = prior
        .unwrap_or_default()
        .split_whitespace()
        .filter(|w| w.contains('@'))
        .collect();
    landed.push(mine);
    let words = landed.join(" ");
    if awaiting.is_empty() {
        Settled::Close(words)
    } else {
        Settled::Wait(words)
    }
}

fn has_branch(repo: &Path, branch: &str) -> bool {
    !branch.is_empty()
        && git(
            repo,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/heads/{branch}"),
            ],
        )
        .is_ok()
}

/// The claims a bare `docket land` queues: each reading to land with no landing step yet.
#[must_use]
pub fn unqueued(rows: &[Row]) -> Vec<&str> {
    rows.iter()
        .filter(|r| r.word == "to land" && r.claim_land.is_none())
        .map(|r| r.id.as_str())
        .collect()
}

/// The claims a gate run queues at the top of a round: each `unqueued` one that `ready` accepts,
/// a branch in this checkout or a job that has ended.
#[must_use]
pub fn round_queues(rows: &[Row], ready: impl Fn(&Row) -> bool) -> Vec<&str> {
    rows.iter()
        .filter(|r| r.word == "to land" && r.claim_land.is_none() && ready(r))
        .map(|r| r.id.as_str())
        .collect()
}

/// The builds whose gate run is gone: in the `gating` stage, with their branch in this checkout,
/// while the checkout's lock is free. They go back in the queue.
#[must_use]
pub fn stranded(rows: &[Row], lock_free: bool, here: impl Fn(&str) -> bool) -> Vec<&str> {
    if !lock_free {
        return Vec::new();
    }
    rows.iter()
        .filter(|r| {
            r.claim_land
                .as_ref()
                .is_some_and(|l| l.stage == Stage::Gating)
        })
        .filter(|r| r.claim_branch.as_deref().is_some_and(&here))
        .map(|r| r.id.as_str())
        .collect()
}

/// The builds whose failed gate run is past the grace period with nothing committed on their branch
/// since: `now` and each stamp in epoch seconds, `grace` in minutes, `committed` the time of a
/// branch's newest commit. A build whose branch has a newer commit is being fixed and is left.
#[must_use]
pub fn expired(
    rows: &[Row],
    now: i64,
    grace: i64,
    here: impl Fn(&str) -> bool,
    committed: impl Fn(&str) -> Option<i64>,
) -> Vec<&str> {
    rows.iter()
        .filter_map(|r| {
            let land = r
                .claim_land
                .as_ref()
                .filter(|l| l.stage == Stage::GateFailed)?;
            let branch = r.claim_branch.as_deref().filter(|b| here(b))?;
            let failed = docket_core::pace::epoch(&land.at)?;
            let idle = committed(branch).is_none_or(|at| at <= failed);
            (idle && now - failed >= grace * 60).then_some(r.id.as_str())
        })
        .collect()
}

/// Builds of this checkout whose grace period ended given back, each counted as a send-back; the
/// ids sent back.
fn sweep_expired(ctx: &mut Ctx, slug: &str, here: &Here) -> Result<Vec<String>> {
    let grace = fact::sendback_grace(&ctx.facts_of(slug)?.skills);
    let rows = rows_of(&ctx.read("/wip", &[])?);
    let now = i64::try_from(job::now()).unwrap_or(i64::MAX);
    let late: Vec<String> = expired(
        &rows,
        now,
        grace,
        |b| has_branch(&here.repo, b),
        |b| {
            git(&here.repo, &["log", "-1", "--format=%ct", b])
                .ok()
                .and_then(|t| t.trim().parse().ok())
        },
    )
    .into_iter()
    .map(str::to_string)
    .collect();
    let mut sent = Vec::new();
    for id in late {
        let why = format!("no commit on its branch within {grace} minutes of the failed gate");
        let current = rows_of(&ctx.read("/wip", &[])?);
        if current.iter().any(|r| {
            r.id == id
                && r.claim_land
                    .as_ref()
                    .is_some_and(|l| l.stage == Stage::GateFailed)
        }) {
            send_back(ctx, slug, &id, &why)?;
            unfirst(&here.dir, &id);
            sent.push(id);
        }
    }
    Ok(sent)
}

/// Which of a batch's builds are still in the `gating` stage.
#[must_use]
pub fn still_gating<'a>(rows: &'a [Row], picked: &[String]) -> Vec<&'a str> {
    rows.iter()
        .filter(|r| picked.contains(&r.id))
        .filter(|r| {
            r.claim_land
                .as_ref()
                .is_some_and(|l| l.stage == Stage::Gating)
        })
        .map(|r| r.id.as_str())
        .collect()
}

/// Whether `docket land` makes sure a gate run is going: it queued something, or the queue holds
/// builds.
#[must_use]
pub fn run_wanted(queued: &[String], waiting: &[Row]) -> bool {
    !queued.is_empty() || !waiting.is_empty()
}

/// Where an item's priority puts its build in the queue: critical first, then high, normal, low.
fn rank(priority: &str) -> u8 {
    match priority {
        "critical" => 0,
        "high" => 1,
        "low" => 3,
        _ => 2,
    }
}

/// The next batch: up to `n` queued builds whose branch is in this checkout; those put `first` lead
/// in that order, then the rest by item priority, then oldest queued first.
#[must_use]
pub fn batch(rows: &[Row], n: usize, here: impl Fn(&str) -> bool, first: &[String]) -> Vec<Row> {
    let mut queued: Vec<&Row> = rows
        .iter()
        .filter(|r| {
            r.claim_land
                .as_ref()
                .is_some_and(|l| l.stage == Stage::Queued)
        })
        .filter(|r| r.claim_branch.as_deref().is_some_and(&here))
        .collect();
    queued.sort_by(|a, b| {
        let at = |r: &Row| {
            r.claim_land
                .as_ref()
                .map(|l| l.at.clone())
                .unwrap_or_default()
        };
        let front = |r: &Row| first.iter().position(|f| *f == r.id).unwrap_or(usize::MAX);
        (front(a), rank(&a.priority), at(a)).cmp(&(front(b), rank(&b.priority), at(b)))
    });
    queued.into_iter().take(n).cloned().collect()
}

/// What the gate run takes next: a batch of up to `n`, or while the head is red the first build
/// not yet gated on that head.
#[must_use]
pub fn pick(
    rows: &[Row],
    n: usize,
    here: impl Fn(&str) -> bool,
    first: &[String],
    red: Option<&Red>,
) -> Vec<Row> {
    match red {
        None => batch(rows, n, here, first),
        Some(red) => batch(rows, usize::MAX, here, first)
            .into_iter()
            .filter(|r| !red.tried.contains(&r.id))
            .take(1)
            .collect(),
    }
}

/// A head on the canary's queue, with the head it replaced there before a run took it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Queued {
    head: String,
    replaced: Option<String>,
}

/// The queue file's head on its first line and the head it replaced on its second.
fn read_queued(path: &Path) -> Option<Queued> {
    let text = fs::read_to_string(path).ok()?;
    let mut lines = text.lines().map(str::trim);
    let head = lines.next().filter(|h| !h.is_empty())?.to_string();
    let replaced = lines.next().filter(|h| !h.is_empty()).map(str::to_string);
    Some(Queued { head, replaced })
}

/// `head` queued for the canary, replacing a head still waiting: at most one is queued, the newest.
/// The head it replaced is kept with it and returned; queuing the waiting head again replaces none.
///
/// # Errors
/// The directory or file cannot be written.
fn queue_canary(dir: &Path, head: &str) -> std::io::Result<Option<String>> {
    fs::create_dir_all(dir)?;
    let waiting = read_queued(&dir.join("queued"));
    let replaced = match waiting {
        Some(w) if w.head == head => w.replaced,
        Some(w) => Some(w.head),
        None => None,
    };
    let tmp = dir.join("queued.tmp");
    fs::write(
        &tmp,
        format!("{head}\n{}\n", replaced.as_deref().unwrap_or_default()),
    )?;
    fs::rename(&tmp, dir.join("queued"))?;
    Ok(replaced)
}

/// The queued head, taken off the queue.
fn take_canary(dir: &Path) -> Option<Queued> {
    let path = dir.join("queued");
    let queued = read_queued(&path);
    fs::remove_file(&path).ok()?;
    queued
}

/// The canary command run in `tree` with `DOCKET_LAND_BASE` set to `head`. Its output is the whole
/// log, kept at `log`; when it does not exit 0 the error is the status, where the log is, and the
/// log's last lines.
fn run_canary(
    command: &str,
    tree: &Path,
    head: &str,
    log: &Path,
    summary: &Path,
) -> std::result::Result<(), String> {
    run_check("the canary", command, tree, head, log, Some(summary))
}

/// A named check's command, run as `run_canary` runs the canary's.
fn run_check(
    what: &str,
    command: &str,
    tree: &Path,
    head: &str,
    log: &Path,
    summary: Option<&Path>,
) -> std::result::Result<(), String> {
    if let Some(dir) = log.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let out = fs::File::create(log).map_err(|e| format!("{}: {e}", log.display()))?;
    let err = out.try_clone().map_err(|e| e.to_string())?;
    let mut shell = Command::new("sh");
    shell
        .arg("-c")
        .arg(command)
        .current_dir(tree)
        .env("DOCKET_LAND_BASE", head);
    if let Some(summary) = summary {
        shell.env("DOCKET_LAND_SUMMARY", summary);
    }
    let status = shell
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err)
        .status()
        .map_err(|e| format!("{what} could not start: {e}"))?;
    if status.success() {
        return Ok(());
    }
    let text = fs::read_to_string(log).unwrap_or_default();
    let at = format!("{}:{}", machine(), log.display());
    Err(gate_note(&status.to_string(), &text, None, 80, &at))
}

/// What a canary's verdict does to its own record.
#[derive(Debug, PartialEq, Eq)]
pub enum CanaryStep {
    /// A failure whose blocks no open item has: an item is filed for them.
    File(Vec<String>),
    /// The head passes: the open items nobody holds are dropped.
    Pass,
    Nothing,
}

/// The items a canary has open and the last head it passed, kept in the canary run's directory.
/// It is apart from the gate's red state.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CanaryRecord {
    /// The last head the canary passed.
    #[serde(default)]
    pub passed: Option<String>,
    /// The items filed for failures since.
    #[serde(default)]
    pub items: Vec<CanaryItem>,
}

/// An item a failing canary filed and the blocks it failed on.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CanaryItem {
    pub item: String,
    pub blocks: Vec<String>,
}

fn load_canary(path: &Path) -> CanaryRecord {
    fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn save_canary(path: &Path, record: &CanaryRecord) {
    if let Ok(text) = serde_json::to_string(record) {
        let _ = fs::write(path, text);
    }
}

/// The failing blocks of a canary's log: its lines that name an error or a failure, trimmed,
/// sorted and once each, less the summary line whose counts and timings change every run; the
/// last line when none does.
#[must_use]
pub fn failing_blocks(log: &str) -> Vec<String> {
    let mut blocks: Vec<String> = log
        .lines()
        .map(str::trim)
        .filter(|l| !l.starts_with("test result:"))
        .filter(|l| {
            let lower = l.to_lowercase();
            lower.starts_with("error")
                || lower.starts_with("fail")
                || l.contains(" FAILED")
                || l.contains("panicked at")
                || lower.contains("not found")
        })
        .map(str::to_string)
        .collect();
    if blocks.is_empty() {
        blocks.extend(
            log.lines()
                .map(str::trim)
                .rfind(|l| !l.is_empty())
                .map(str::to_string),
        );
    }
    blocks.sort();
    blocks.dedup();
    blocks
}

/// What a canary's verdict does to its record: a failure files unless an open item already has
/// the same failing blocks; a pass drops the open items. `failure` is the failing blocks.
#[must_use]
pub fn canary_step(record: &CanaryRecord, failure: Option<Vec<String>>) -> CanaryStep {
    match failure {
        None => CanaryStep::Pass,
        Some(blocks) if record.items.iter().any(|i| i.blocks == blocks) => CanaryStep::Nothing,
        Some(blocks) => CanaryStep::File(blocks),
    }
}

/// A passing verdict on `head` applied to the record: `head` becomes the last passing head, whether
/// or not an item is open, and the open items are taken out and returned to be dropped.
pub fn record_pass(record: &mut CanaryRecord, head: &str) -> Vec<CanaryItem> {
    record.passed = Some(head.to_string());
    std::mem::take(&mut record.items)
}

/// The ids of the items closed with the commits in `commits` (`%h %s` lines), from the ledger of
/// lines `ID RESOLUTION` kept as builds land.
#[must_use]
pub fn closed_with(ledger: &str, commits: &str) -> Vec<String> {
    let shas: Vec<&str> = commits
        .lines()
        .filter_map(|l| l.split_whitespace().next())
        .collect();
    ledger
        .lines()
        .filter_map(|l| l.split_once(' '))
        .filter(|(_, res)| shas.iter().any(|s| res.contains(s)))
        .map(|(id, _)| id.to_string())
        .collect()
}

/// The body of the item a failing canary files: what landed since the last passing head.
fn canary_body(
    head: &str,
    passed: Option<&str>,
    work: &str,
    log: &str,
    commits: &str,
    closed: &[String],
) -> String {
    let indent = |text: &str| {
        text.lines()
            .map(|l| format!("    {l}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let landed = match passed {
        None => "No passing head is recorded, so the commits since it are not known.".to_string(),
        Some(p) if commits.trim().is_empty() => {
            format!(
                "No commits are found between {} and {}.",
                short(p),
                short(head)
            )
        }
        Some(p) => format!(
            "Landed between the last passing head {} and {}:\n\n{}",
            short(p),
            short(head),
            indent(commits.trim())
        ),
    };
    let items = if closed.is_empty() {
        String::new()
    } else {
        format!("\n\nItems closed with them: {}.", closed.join(", "))
    };
    format!(
        "**Evidence.** The canary, which runs the whole suite on the head of {work} after each landed batch, fails on {}.\n\n{landed}{items}\n\nThe failing blocks:\n\n{}\n\n**Fix.** Make the head pass the canary, and land the fix first with docket land --first and this item's id.\n\n**Release.** current: a red canary hides what broke the suite.",
        short(head),
        indent(log)
    )
}

/// The body of the item a failing sweep files or is replaced with.
fn sweep_body(head: &str, work: &str, log: &str) -> String {
    let indent = log
        .lines()
        .map(|l| format!("    {l}"))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "**Evidence.** The sweep, which runs the style checks on the head of {work} once a day after a landing, fails on {}:\n\n{indent}\n\n**Fix.** Clear the findings; the next passing sweep drops this item.\n\n**Release.** current: style findings are cleared in the release that carries them.",
        short(head)
    )
}

/// A head that fails the gate on its own, kept in the gate run's directory until a head passes on
/// its paths.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Red {
    /// The work branch's head, in full, the last time it was gated.
    pub head: String,
    /// The paths it fails on, those of the builds it held.
    pub paths: Vec<String>,
    /// The critical item filed for it.
    pub item: String,
    /// The builds already gated on this head, which are not gated on it again.
    #[serde(default)]
    pub tried: Vec<String>,
}

fn load_red(dir: &Path) -> Option<Red> {
    serde_json::from_str(&fs::read_to_string(dir.join("red.json")).ok()?).ok()
}

/// The red state written to the gate run's directory, or removed.
pub fn save_red(dir: &Path, red: Option<&Red>) {
    let path = dir.join("red.json");
    match red.and_then(|r| serde_json::to_string(r).ok()) {
        Some(text) => {
            let _ = fs::write(path, text);
        }
        None => {
            let _ = fs::remove_file(path);
        }
    }
}

/// `id` and the resolution it closed with, added to the ledger the canary reads.
fn note_closed(dir: &Path, id: &str, resolution: &str) {
    use std::io::Write;
    if let Ok(mut f) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("landed-items"))
    {
        let _ = writeln!(f, "{id} {resolution}");
    }
}

/// A sha cut to the length a line shows.
fn short(sha: &str) -> &str {
    &sha[..sha.len().min(7)]
}

/// The file a head's verdict on a path set is kept in: the head, then a hash of the sorted paths.
#[must_use]
pub fn verdict_name(head: &str, paths: &[String]) -> String {
    let mut sorted: Vec<&String> = paths.iter().collect();
    sorted.sort();
    sorted.dedup();
    let mut hash = std::hash::DefaultHasher::new();
    sorted.hash(&mut hash);
    format!("{head}-{:016x}", hash.finish())
}

/// What a kept pass holds: the word, then the path set it was gated on, one path a line.
#[must_use]
pub fn pass_record(paths: &[String]) -> String {
    format!("pass\n{}", paths.join("\n"))
}

/// What a canary's pass holds: it ran the whole suite, so it covers every path set.
pub const CANARY_PASS: &str = "pass-all";

/// The file a canary's pass on a head is kept in, beside the head's other verdicts.
#[must_use]
pub fn canary_verdict_name(head: &str) -> String {
    format!("{head}-canary")
}

/// What a kept verdict answers for a head on a path set.
#[derive(Debug, PartialEq, Eq)]
pub enum Kept {
    Pass,
    Fail(String),
    Nothing,
}

/// The kept verdict for `head` on `paths` among `kept` (file name, content). A fail answers only its exact path
/// set. A pass answers that set or any subset of it, since a gate that scopes lanes by path runs
/// no lane for a subset it skipped for the whole, and a canary's pass answers any set.
#[must_use]
pub fn kept_verdict(head: &str, paths: &[String], kept: &[(String, String)]) -> Kept {
    let exact = verdict_name(head, paths);
    let mut passed = false;
    for (name, text) in kept {
        if *name == exact {
            if let Some(log) = text.strip_prefix("fail\n") {
                return Kept::Fail(log.to_string());
            }
            passed |= text.starts_with("pass");
        } else if name.starts_with(head) && name[head.len()..].starts_with('-') {
            if text == CANARY_PASS {
                passed = true;
            } else if let Some(list) = text.strip_prefix("pass\n") {
                let gated: Vec<&str> = list.lines().collect();
                passed |= !paths.is_empty() && paths.iter().all(|p| gated.contains(&p.as_str()));
            }
        }
    }
    if passed { Kept::Pass } else { Kept::Nothing }
}

/// The `Red:` line `docket next` and `docket jobs` print for a red head.
#[must_use]
pub fn red_line(red: &Red) -> String {
    const SHOWN: usize = 5;
    let shown = red
        .paths
        .iter()
        .take(SHOWN)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    let paths = match red.paths.len().saturating_sub(SHOWN) {
        0 => shown,
        more => format!("{shown} and {more} more"),
    };
    format!(
        "Red: the head {} fails the gate on its own on {paths}: {} fixes it; dispatch it at once and land it with docket land --first {}",
        short(&red.head),
        red.item,
        red.item
    )
}

/// The `Red:` lines of every gate run of the project on this machine.
#[must_use]
pub fn red_lines(root: &Path, slug: &str) -> Vec<String> {
    let Ok(dirs) = fs::read_dir(job::project_dir(root, slug)) else {
        return Vec::new();
    };
    let mut lines: Vec<String> = dirs
        .flatten()
        .filter(|d| d.file_name().to_string_lossy().starts_with(".land-"))
        .filter_map(|d| load_red(&d.path()))
        .map(|r| red_line(&r))
        .collect();
    lines.sort();
    lines
}

/// The body of the item a red head is filed as.
fn red_body(head: &str, work: &str, paths: &[String], log: &str, builds: &[&str]) -> String {
    let indent = |text: &str| {
        text.lines()
            .map(|l| format!("    {l}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    format!(
        "**Evidence.** The head {} of {work} fails the gate on its own, with DOCKET_LAND_PATHS naming the paths the builds it held change:\n\n{}\n\nThe gate's last lines:\n\n{}\n\nIt held {}, queued again and not sent back.\n\n**Fix.** Make the head pass the gate on those paths, and land the fix first with docket land --first and this item's id. Until a head passes on them, builds are gated one at a time.\n\n**Release.** current: a red head holds every build that touches these paths.",
        short(head),
        indent(&paths.join("\n")),
        indent(log),
        builds.join(", ")
    )
}

/// The other builds of a failed gate run, which go back in the queue when one is sent back.
#[must_use]
pub fn rest_of_batch<'a>(rows: &'a [Row], id: &str, name: &str) -> Vec<&'a str> {
    rows.iter()
        .filter(|r| r.id != id)
        .filter(|r| {
            r.claim_land
                .as_ref()
                .is_some_and(|l| l.stage == Stage::GateFailed && l.batch.as_deref() == Some(name))
        })
        .map(|r| r.id.as_str())
        .collect()
}

/// A checkout's gate run directory under the job state root, beside the project's jobs: `.land-`
/// and the checkout's path. It holds no `meta.json`, so it is never read as a job.
#[must_use]
pub fn run_dir(root: &Path, slug: &str, checkout: &Path) -> PathBuf {
    job::project_dir(root, slug).join(format!(
        ".land-{}",
        job::name_of(&checkout.display().to_string())
    ))
}

/// What a failed gate leaves on its builds: the exit status, where the whole log is, and the
/// gate's summary (the first 300 lines) or, with none, the log's last `lines` lines.
#[must_use]
pub fn gate_note(status: &str, log: &str, summary: Option<&str>, lines: usize, at: &str) -> String {
    let body = match summary.filter(|t| !t.trim().is_empty()) {
        Some(t) => t.lines().take(SUMMARY_LINES).collect::<Vec<_>>().join("\n"),
        None => log_tail(log, lines),
    };
    format!("{status}\nthe whole log is at {at}\n{body}")
}

/// The names of the logs to remove: those beyond the newest `keep` that are also older than
/// `max_age` seconds. `logs` is each log's name and age in seconds.
#[must_use]
pub fn prunable(logs: &[(String, u64)], keep: usize, max_age: u64) -> Vec<String> {
    let mut sorted: Vec<&(String, u64)> = logs.iter().collect();
    sorted.sort_by_key(|(_, age)| *age);
    sorted
        .into_iter()
        .skip(keep)
        .filter(|(_, age)| *age > max_age)
        .map(|(name, _)| name.clone())
        .collect()
}

/// Old gate run logs removed from `dir`, as `prunable` decides.
fn prune_logs(dir: &Path) {
    let now = std::time::SystemTime::now();
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let logs: Vec<(String, u64)> = entries
        .filter_map(std::result::Result::ok)
        .filter(|e| e.path().extension().is_some_and(|x| x == "log"))
        .filter_map(|e| {
            let age = now
                .duration_since(e.metadata().ok()?.modified().ok()?)
                .ok()?;
            Some((e.file_name().to_string_lossy().into_owned(), age.as_secs()))
        })
        .collect();
    for name in prunable(&logs, KEEP_LOGS, KEEP_SECS) {
        let _ = fs::remove_file(dir.join(name));
    }
}

/// This machine's host name.
pub(crate) fn machine() -> String {
    let mut buf = [0u8; 256];
    // SAFETY: gethostname writes at most `buf.len()` bytes into the buffer it is given.
    let ok = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } == 0;
    if !ok {
        return "localhost".to_string();
    }
    let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

/// The last `n` lines of a log.
#[must_use]
pub fn log_tail(log: &str, n: usize) -> String {
    let lines: Vec<&str> = log.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

#[cfg(test)]
#[path = "../tests/land.rs"]
mod tests;
