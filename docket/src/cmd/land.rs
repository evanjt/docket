//! `docket land`: finished builds queued to land, and one gate run per checkout that takes them in
//! batches until the queue is empty: each batch merged onto the work branch's head in a worktree,
//! gated with the `gate` fact's command, fast-forwarded and its items closed. It never pushes.
//!
//! The worktree is kept from batch to batch, reset to the work branch's head with its ignored files
//! left, so a gate that builds starts warm. Merges there run no hooks: the `gate` fact is the gate.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use docket_core::api::{CloseRequest, Closed, Common, LandRequest, MovedMany};
use docket_core::assignment::Stage;
use docket_core::fact;
use docket_core::rows::Row;

use crate::cmd::write::refuse_in_job;
use crate::ctx::Ctx;
use crate::dispatch::git;
use crate::fail::{Fail, Result};
use crate::job;
use crate::row::rows_of;

/// The most lines of a gate's summary file its items carry.
const SUMMARY_LINES: usize = 300;

/// Gate run logs kept regardless of age, and the age in seconds past which one beyond that count
/// is removed: the count or the age, whichever keeps more.
const KEEP_LOGS: usize = 50;
const KEEP_SECS: u64 = 14 * 86_400;

/// Merges and commits in the batch's worktree run no hooks. A kept worktree has whatever hooks its
/// gate installed, and a hook on every merge would run the gate once per build.
const NO_HOOKS: [&str; 2] = ["-c", "core.hooksPath=/dev/null"];

/// What `docket land` was asked for.
pub struct Ask<'a> {
    pub ids: &'a [String],
    /// The build sent back out of a failed gate run, and why.
    pub back: Option<(&'a str, &'a str)>,
    /// Print a gate run's log: the last gate run of this build's, or the newest when empty.
    pub log: Option<&'a str>,
    /// Run the gate loop itself on this work branch, as `docket land` starts it.
    pub run: Option<&'a str>,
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
    gate_of(ctx, &slug)?;
    let (queued, refused) = match ask.back {
        Some((id, why)) => (send_back(ctx, &slug, id, why)?, Vec::new()),
        None => queue(ctx, &slug, &here, ask.ids)?,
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
    let waiting = batch(&rows, usize::MAX, |b| has_branch(&here.repo, b));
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
            "log": here.logs(),
        });
        println!("{out}");
    } else {
        say(&queued, &refused, started, &waiting, &here);
    }
    Ok(i32::from(!refused.is_empty()))
}

/// What a `docket land` that queued did, in lines.
fn say(queued: &[String], refused: &[String], started: Option<bool>, waiting: &[Row], here: &Here) {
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
    println!("log: docket land --log [ID], or {}", here.logs().display());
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
    let fact = ctx.api.facts(slug)?.skills.get("work").cloned();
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
    let facts = ctx.api.facts(slug)?;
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
    step(ctx, slug, &branch, "queue", id, |_| {})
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

/// The gate run: batches taken oldest first until none is queued, holding the checkout's lock. The
/// lock is let go before the last look at the queue, so a build queued while it ends either is
/// seen here or finds the lock free and starts the next run.
fn lander(ctx: &mut Ctx, slug: &str, here: &Here, work: &str) -> Result<i32> {
    let Some(mut held) = lock(&here.dir)? else {
        eprintln!("another gate run holds {}", here.dir.display());
        return Ok(0);
    };
    loop {
        let gate = gate_of(ctx, slug)?;
        let n = fact::land_batch(&ctx.api.facts(slug)?.skills);
        let rows = rows_of(&ctx.read("/wip", &[])?);
        let picked = batch(&rows, n, |b| has_branch(&here.repo, b));
        if picked.is_empty() {
            drop(held);
            let rows = rows_of(&ctx.read("/wip", &[])?);
            if batch(&rows, 1, |b| has_branch(&here.repo, b)).is_empty() {
                return Ok(0);
            }
            let Some(again) = lock(&here.dir)? else {
                return Ok(0);
            };
            held = again;
            continue;
        }
        let skills = ctx.api.facts(slug)?.skills;
        let bisect = fact::land_bisect(&skills);
        let resolve = fact::effective(&skills, "land_resolve");
        let run = Run {
            slug,
            here,
            work,
            gate: &gate,
            bisect,
            lines: fact::land_log_lines(&skills),
            resolve: resolve.as_deref(),
            clean: job::Clean::of(&skills),
        };
        if let Err(e) = run.batch(ctx, &picked) {
            run.requeue(ctx, &picked);
            return Err(e);
        }
    }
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
    /// The `land_resolve` fact's command, run on a conflicting merge.
    resolve: Option<&'a str>,
    /// The `job_clean` facts: the kept worktree is cleaned between batches only while the disk is
    /// short, since its warm build is what makes a gate run quick.
    clean: job::Clean,
}

/// How a set of builds fared at the gate.
enum Gated {
    /// Every build conflicted, so nothing was gated.
    Empty,
    /// The gate passed on `base`, the work branch's head; `clean` when nothing conflicted or moved.
    /// `tip` is the worktree's head: the last merge, or a commit the gate made over it.
    Passed {
        merged: Vec<Merged>,
        base: String,
        tip: String,
        clean: bool,
    },
    Failed {
        merged: Vec<Merged>,
        log: String,
    },
    /// The set could not be gated to a verdict, as the work branch kept moving.
    Stopped {
        merged: Vec<Merged>,
        why: String,
    },
}

fn rows_of_merged(merged: Vec<Merged>) -> Vec<Row> {
    merged.into_iter().map(|m| m.row).collect()
}

/// A build merged into the batch, and the merge commit that brought it in.
struct Merged {
    row: Row,
    sha: String,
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

    /// The batch gated and, when the gate passes, landed and closed. A failed gate splits the batch
    /// when `land_bisect` is on, and keeps its builds out as failed when it is off.
    fn batch(&self, ctx: &mut Ctx, picked: &[Row]) -> Result<()> {
        let stem = format!("{}-{}", job::name_of(self.work), job::now());
        let mut name = stem.clone();
        let mut again = 1;
        while self.here.logs().join(format!("{name}.log")).exists() {
            again += 1;
            name = format!("{stem}-{again}");
        }
        match self.gate_set(ctx, picked, &name)? {
            Gated::Empty => {}
            Gated::Passed {
                merged, base, tip, ..
            } => self.land(ctx, &merged, &base, &tip)?,
            Gated::Stopped { merged, why } => self.fail(ctx, &merged, &why)?,
            Gated::Failed { merged, log } => {
                if self.bisect {
                    self.settle(ctx, rows_of_merged(merged), &log, &name)?;
                } else {
                    self.fail(ctx, &merged, &log)?;
                }
            }
        }
        self.clear();
        Ok(())
    }

    /// Builds that fail the gate on the work branch's head, split in halves and gated again until
    /// the build that fails is found. The first half is gated: a passing half lands and the rest,
    /// which fails on the new head by what was already gated, is split in turn; a failing half is
    /// settled itself before the rest is gated. A build that fails alone goes back to its item with
    /// the log's tail.
    fn settle(&self, ctx: &mut Ctx, mut rows: Vec<Row>, log: &str, name: &str) -> Result<()> {
        let mut log = log.to_string();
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
                    Gated::Failed { merged, log: tail } => {
                        rows = rows_of_merged(merged);
                        log = tail;
                    }
                }
            }
            if rows.len() == 1 {
                let why = format!(
                    "the gate fails with this build merged onto {}:\n{log}",
                    self.work
                );
                self.step(ctx, &rows[0], "back", |r| r.reason = Some(why))?;
                eprintln!("{} fails the gate and goes back", rows[0].id);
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
                Gated::Failed { merged, log: tail } => {
                    self.settle(ctx, rows_of_merged(merged), &tail, &sub)?;
                    failing = false;
                }
            }
        }
        self.clear();
        Ok(())
    }

    /// The builds merged in a fresh worktree on the work branch's head and gated under a batch
    /// name. A work branch that moved during the gate run is merged onto again, once.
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
            if let Err(log) = self.gate(&base, name) {
                eprintln!("the gate failed for {}", members.join(", "));
                return Ok(Gated::Failed { merged, log });
            }
            let now = self.head()?;
            if now == base {
                let clean = !moved && merged.len() == picked.len();
                let tip = git(&tree, &["rev-parse", "HEAD"]).map_err(Fail::refused)?;
                let last = merged.last().map(|m| m.sha.clone()).unwrap_or_default();
                if !descends(&tree, &last, &tip) {
                    let why = "the gate moved the batch's worktree off its merges".to_string();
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

    /// A gated set fast-forwarded onto the work branch at `tip`, which holds every merge, and
    /// closed.
    fn land(&self, ctx: &mut Ctx, merged: &[Merged], base: &str, tip: &str) -> Result<()> {
        if let Err(why) = self.fast_forward(base, tip) {
            return self.fail(ctx, merged, &why);
        }
        self.close(ctx, merged)
    }

    /// Each build merged `--no-ff` under its commit's subject onto `base`. One that conflicts is
    /// handed to the `land_resolve` command when there is one, and left out with its files named on
    /// its item when there is none or it does not settle the merge.
    fn merge_all(&self, ctx: &mut Ctx, rows: &[Row], base: &str) -> Result<Vec<Merged>> {
        let tree = self.tree();
        let mut out = Vec::new();
        for row in rows {
            let branch = row.claim_branch.clone().unwrap_or_default();
            let reference = format!("refs/heads/{branch}");
            let subject =
                git(&tree, &["log", "-1", "--format=%s", &reference]).map_err(Fail::refused)?;
            let message = subject;
            let before = git(&tree, &["rev-parse", "HEAD"]).map_err(Fail::refused)?;
            let mut args = NO_HOOKS.to_vec();
            args.extend(["merge", "--no-ff", "--quiet", "-m", &message, &reference]);
            let merge = git(&tree, &args);
            if let Err(why) = &merge {
                let mut files = unmerged(&tree);
                if files.is_empty() {
                    files.push(why.lines().next().unwrap_or_default().to_string());
                }
                if self.resolved(row, &branch, &message, &files, base) {
                    eprintln!(
                        "{} conflicted in {}; land_resolve settled it",
                        row.id,
                        files.join(", ")
                    );
                } else {
                    let _ = git(&tree, &["merge", "--abort"]);
                    let _ = git(&tree, &["reset", "--hard", "--quiet", &before]);
                    eprintln!("{} conflicts in {}", row.id, files.join(", "));
                    self.step(ctx, row, "conflict", |r| r.files = files)?;
                    continue;
                }
            }
            let sha = git(&tree, &["rev-parse", "HEAD"]).map_err(Fail::refused)?;
            out.push(Merged {
                row: row.clone(),
                sha,
            });
        }
        Ok(out)
    }

    /// Whether the `land_resolve` command settled a conflicting merge of `branch`: it exited 0, left
    /// no path unmerged, and the worktree's head is a merge of the branch, committed here under
    /// `message` when the command left it staged. Its output goes to the run's `resolve.log`.
    fn resolved(
        &self,
        row: &Row,
        branch: &str,
        message: &str,
        files: &[String],
        base: &str,
    ) -> bool {
        let Some(command) = self.resolve else {
            return false;
        };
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
        if !status.is_ok_and(|s| s.success()) || !unmerged(&tree).is_empty() {
            return false;
        }
        if git(&tree, &["rev-parse", "--quiet", "--verify", "MERGE_HEAD"]).is_ok() {
            let mut args = NO_HOOKS.to_vec();
            args.extend(["commit", "--quiet", "--no-edit", "-m", message]);
            if git(&tree, &args).is_err() {
                return false;
            }
        }
        let tip = git(&tree, &["rev-parse", &format!("refs/heads/{branch}")]).unwrap_or_default();
        let parents = git(&tree, &["log", "-1", "--format=%P", "HEAD"]).unwrap_or_default();
        let parents: Vec<&str> = parents.split_whitespace().collect();
        parents.len() == 2 && parents[1] == tip
    }

    /// The `gate` command run in the batch's worktree with `DOCKET_LAND_BASE` set to the head the
    /// batch merged onto and `DOCKET_LAND_SUMMARY` to a file the gate may write its failing blocks
    /// to. Its output is the run's whole log, kept as `logs/<name>.log`; when it does not exit 0
    /// the error is the status, where the log is, and the summary or the log's last lines.
    fn gate(&self, base: &str, name: &str) -> std::result::Result<(), String> {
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
                }
            }
            if let Err(why) = git(&self.here.repo, &["branch", "-D", &branch]) {
                eprintln!("{branch} is kept: {why}");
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
        Common {
            project: self.slug.to_string(),
            branch: Some(branch.to_string()),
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

    /// The batch's worktree emptied of what a batch left: a merge in progress, staged and untracked
    /// files. Ignored files stay, so the next gate's caches are warm.
    fn clear(&self) {
        let tree = self.tree();
        if !tree.join(".git").exists() {
            return;
        }
        let _ = git(&tree, &["merge", "--abort"]);
        let _ = git(&tree, &["reset", "--hard", "--quiet"]);
        let _ = git(&tree, &["clean", "-ffdq"]);
    }

    /// The kept worktree at `base`, clean, or a new one when there is none or it cannot be reset.
    fn ready(&self, base: &str) -> Result<()> {
        let tree = self.tree();
        if tree.join(".git").exists() {
            self.clear();
            if git(&tree, &["checkout", "--quiet", "--force", "--detach", base]).is_ok()
                && git(&tree, &["clean", "-ffdq"]).is_ok()
            {
                let logs = self.here.dir.parent().unwrap_or(&self.here.dir);
                self.clean.tidy(job::Moment::Gate, &tree, logs);
                return Ok(());
            }
            let _ = git(
                &self.here.repo,
                &["worktree", "remove", "--force", &tree.display().to_string()],
            );
            let _ = fs::remove_dir_all(&tree);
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

/// The paths a merge in progress in `tree` leaves unmerged.
fn unmerged(tree: &Path) -> Vec<String> {
    git(tree, &["diff", "--name-only", "--diff-filter=U"])
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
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

/// The next batch: up to `n` queued builds whose branch is in this checkout, oldest queued first.
#[must_use]
pub fn batch(rows: &[Row], n: usize, here: impl Fn(&str) -> bool) -> Vec<Row> {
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
        at(a).cmp(&at(b))
    });
    queued.into_iter().take(n).cloned().collect()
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
fn machine() -> String {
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
