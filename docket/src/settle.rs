//! The settle step between a build's session and its report. A build that ends DONE with a change
//! in its worktree has that change carried onto the newest head the machine holds and gated there
//! with the `gate` fact, so its DONE stands only on a change that passes on the head it will land
//! on. A failure goes back to the same session, resumed with what failed, at most `tries` times
//! inside the job's budget.
//!
//! The head is the work branch's tip the lander shares with each machine under [`head_ref`]. The
//! change is carried as a three-way merge from the job's base, in no index of the job's and no
//! stash: the worktree ends on the head with the change uncommitted, and the job's recorded base
//! becomes that head, so the lead's collect commits onto it.
//!
//! What the step decides is written as `settled.json` in the job's directory, which the job's row
//! reads as its report: `DONE gated <sha>` on a pass, DONE with a note when the head fails the gate
//! on its own, and FAILED when the tries run out.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::dispatch::{git, index_git, scratch};
use crate::job::{self, Report};

/// The file in a job's directory that marks its settle step under way.
pub const SETTLING: &str = "settling";

/// The file in a job's directory the settle step writes its outcome to.
const SETTLED: &str = "settled.json";

/// The lines of a gate's summary a resumed session is given.
const SUMMARY_LINES: usize = 300;

/// The lines of a gate's log a resumed session is given when the gate wrote no summary.
const LOG_LINES: usize = 80;

/// The ref under which the lander shares the work branch `work`'s head with each machine.
#[must_use]
pub fn head_ref(work: &str) -> String {
    format!("refs/docket/head/{work}")
}

/// What the settle step decided, which stands as the job's report.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settled {
    /// The report line, in place of the one the session's final message ends with.
    pub report: String,
    /// The head the change passed the gate on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gated: Option<String>,
    /// The tree of that head with the change, the tree the gate passed on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree: Option<String>,
    /// The times the session was resumed.
    #[serde(default)]
    pub resumes: u32,
}

/// What the settle step of a job read from its directory decided, when it decided anything.
#[must_use]
pub fn read(dir: &Path) -> Option<Settled> {
    serde_json::from_str(&fs::read_to_string(dir.join(SETTLED)).ok()?).ok()
}

/// How a job is settled.
pub struct Plan<'a> {
    /// The `gate` fact's command.
    pub gate: &'a str,
    /// The most times the session is resumed.
    pub tries: u32,
    /// The work branch whose shared head the change is carried onto; none takes the newest shared
    /// head that holds the job's base.
    pub work: Option<&'a str>,
    /// Seconds since the epoch past which no session is resumed, and a resumed one is stopped.
    pub deadline: u64,
    /// The runner's program.
    pub program: &'a str,
    /// Variables the gate and a resumed session get beyond those this process holds.
    pub env: Vec<(String, String)>,
}

/// The settle step of the job in `dir`, for a build whose session ended DONE with a change. Returns
/// what it decided, also written as `settled.json`; `None` when the job is no build, its last
/// session reported otherwise or left no change, and that session's own report stands. A job in
/// several repositories is not settled.
///
/// # Errors
/// The job's record cannot be read, or git fails in its worktree.
pub fn settle(dir: &Path, plan: &Plan) -> Result<Option<Settled>, String> {
    let meta = job::meta(dir).ok_or_else(|| format!("{}: no job here", dir.display()))?;
    if meta.role != "build" || !meta.parts.is_empty() {
        return Ok(None);
    }
    let _marker = Marker::new(dir);
    let mut s = Step {
        dir,
        plan,
        tree: PathBuf::from(&meta.worktree),
        runner: meta.runner,
        model: meta.model,
        effort: meta.effort,
        resumes: 0,
        head_checked: None,
        runs: 0,
    };
    let decided = s.run()?;
    if let Some(d) = &decided {
        let text = serde_json::to_string_pretty(d).map_err(|e| e.to_string())?;
        fs::write(dir.join(SETTLED), text).map_err(|e| format!("{SETTLED}: {e}"))?;
    }
    Ok(decided)
}

/// The `settling` file, there while the step runs.
struct Marker(PathBuf);

impl Marker {
    fn new(dir: &Path) -> Self {
        let path = dir.join(SETTLING);
        let _ = fs::write(&path, job::now().to_string());
        Self(path)
    }
}

impl Drop for Marker {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// A failed gate run: the line a FAILED report quotes and the block a resumed session is given.
struct Failure {
    first: String,
    block: String,
}

/// One job's settle step under way.
struct Step<'a> {
    dir: &'a Path,
    plan: &'a Plan<'a>,
    tree: PathBuf,
    runner: String,
    model: String,
    effort: Option<String>,
    resumes: u32,
    /// The head already gated alone, which is gated once.
    head_checked: Option<String>,
    /// Gate runs so far, which name their logs.
    runs: u32,
}

impl Step<'_> {
    fn run(&mut self) -> Result<Option<Settled>, String> {
        loop {
            let row = job::row(self.dir, job::now()).ok_or("the job's record cannot be read")?;
            let said = row.last.as_deref().map(job::report).and_then(|(r, _)| r);
            if !matches!(said, Some(Report::Done(_))) {
                return Ok(None);
            }
            let mut base = row.base.clone().ok_or("the job records no base")?;
            let snap = snapshot(&self.tree, &base)?;
            if tree_of(&self.tree, &snap)? == tree_of(&self.tree, &base)? {
                return Ok(None);
            }
            if row.message.is_none() {
                if !self.can_resume() {
                    return Ok(Some(self.decided(
                        "FAILED the report has a change and no MESSAGE line".into(),
                        None,
                    )));
                }
                self.resume(&no_message())?;
                continue;
            }
            let head = self
                .head(&base)
                .filter(|h| *h != base && !pins_move(&self.tree, &base, h, &snap));
            if let Some(head) = head {
                let (merged, files) = crate::replay::merge_tree(&self.tree, &base, &head, &snap)?;
                if !files.is_empty() && !self.can_resume() {
                    return Ok(Some(self.decided(
                        format!(
                            "FAILED the change conflicts with the head {} in {}",
                            short(&head),
                            files.join(", ")
                        ),
                        None,
                    )));
                }
                put(&self.tree, &merged, &head)?;
                job::set_base(self.dir, &head)?;
                base = head;
                if !files.is_empty() {
                    self.resume(&conflicts(&base, &files))?;
                    continue;
                }
            }
            let paths = changed(&self.tree, &base)?;
            let Err(failure) = self.gate(&base, &paths) else {
                let tree = tree_of(&self.tree, &snapshot(&self.tree, &base)?)?;
                let mut settled = self.decided(format!("DONE gated {}", short(&base)), Some(base));
                settled.tree = Some(tree);
                return Ok(Some(settled));
            };
            if self.head_checked.as_deref() != Some(base.as_str()) {
                self.head_checked = Some(base.clone());
                if self.head_fails(&base, &paths)? {
                    return Ok(Some(self.decided(
                        format!(
                            "DONE ungated: the head {} fails the gate on its own",
                            short(&base)
                        ),
                        None,
                    )));
                }
            }
            if !self.can_resume() {
                return Ok(Some(self.decided(
                    format!(
                        "FAILED the gate fails on {}: {}",
                        short(&base),
                        failure.first
                    ),
                    None,
                )));
            }
            self.resume(&failed(&base, &failure))?;
        }
    }

    fn decided(&self, report: String, gated: Option<String>) -> Settled {
        Settled {
            report,
            gated,
            tree: None,
            resumes: self.resumes,
        }
    }

    /// The newest head this machine was given: the work branch's when named, else the shared head
    /// that holds `base` and was committed last.
    fn head(&self, base: &str) -> Option<String> {
        let tree = &self.tree;
        if let Some(work) = self.plan.work {
            return commit(tree, &head_ref(work));
        }
        let listed = git(
            tree,
            &[
                "for-each-ref",
                "--sort=-committerdate",
                "--format=%(objectname)",
                "refs/docket/head/",
            ],
        )
        .ok()?;
        listed
            .lines()
            .find(|sha| git(tree, &["merge-base", "--is-ancestor", base, sha]).is_ok())
            .map(str::to_string)
    }

    fn can_resume(&self) -> bool {
        self.resumes < self.plan.tries
            && job::now() < self.plan.deadline
            && self.session().is_some()
    }

    fn session(&self) -> Option<String> {
        let events = fs::read_to_string(self.dir.join("events.jsonl")).unwrap_or_default();
        job::session_of(&self.runner, &events)
    }

    /// The same session resumed with `prompt` in the worktree, its events appended to the job's,
    /// stopped at the deadline. Its exit is recorded as the session's.
    fn resume(&mut self, prompt: &str) -> Result<(), String> {
        let session = self.session().ok_or("no session to resume")?;
        self.resumes += 1;
        let append = |file: &str| {
            fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.dir.join(file))
                .map_err(|e| format!("{file}: {e}"))
        };
        let mut events = append("events.jsonl")?;
        std::io::Write::write_all(&mut events, format!("{}\n", job::RESUMED).as_bytes())
            .map_err(|e| format!("events.jsonl: {e}"))?;
        let _ = fs::remove_file(self.dir.join("final"));
        let argv = job::resume_args(
            &self.runner,
            &self.model,
            self.effort.as_deref(),
            &session,
            prompt,
            &self.dir.join("final"),
        );
        let mut cmd = Command::new(self.plan.program);
        cmd.args(&argv)
            .current_dir(&self.tree)
            .stdin(Stdio::null())
            .stdout(events)
            .stderr(append("stderr")?)
            .envs(self.plan.env.iter().map(|(k, v)| (k, v)));
        let code = wait_until(&mut cmd, self.plan.deadline)?;
        fs::write(self.dir.join("exit.session"), format!("{code}\n"))
            .map_err(|e| format!("exit.session: {e}"))
    }

    /// The gate run in the worktree on `base`, its log kept in the job's directory.
    fn gate(&mut self, base: &str, paths: &[String]) -> Result<(), Failure> {
        self.runs += 1;
        let log = self.dir.join(format!("gate-{}.log", self.runs));
        let summary = self.dir.join(format!("gate-{}.summary", self.runs));
        let _ = fs::remove_file(&summary);
        let fail = |why: String| Failure {
            first: why.clone(),
            block: why,
        };
        let out = fs::File::create(&log).map_err(|e| fail(format!("{}: {e}", log.display())))?;
        let err = out.try_clone().map_err(|e| fail(e.to_string()))?;
        let status = Command::new("sh")
            .arg("-c")
            .arg(self.plan.gate)
            .current_dir(&self.tree)
            .env("DOCKET_LAND_BASE", base)
            .env("DOCKET_LAND_PATHS", paths.join("\n"))
            .env("DOCKET_LAND_SUMMARY", &summary)
            .env("DOCKET_JOB_GATE", "1")
            .env_remove("DOCKET_JOB")
            .env_remove("DOCKET_BRANCH")
            .envs(self.plan.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::null())
            .stdout(out)
            .stderr(err)
            .status()
            .map_err(|e| fail(format!("the gate could not start: {e}")))?;
        if status.success() {
            return Ok(());
        }
        let text = fs::read_to_string(&log).unwrap_or_default();
        let block = fs::read_to_string(&summary)
            .ok()
            .filter(|t| !t.trim().is_empty());
        let first = block
            .as_deref()
            .and_then(|b| b.lines().map(str::trim).find(|l| !l.is_empty()))
            .or_else(|| text.lines().map(str::trim).rfind(|l| !l.is_empty()))
            .unwrap_or("no output")
            .to_string();
        let body = block.map_or_else(
            || crate::cmd::land::log_tail(&text, LOG_LINES),
            |b| b.lines().take(SUMMARY_LINES).collect::<Vec<_>>().join("\n"),
        );
        Err(Failure {
            first,
            block: format!(
                "{status}\nthe whole log is at {}:{}\n{body}",
                crate::cmd::land::machine(),
                log.display()
            ),
        })
    }

    /// Whether `head` fails the gate on its own on `paths`: the change set aside in a commit, the
    /// worktree reset to the head with its ignored files kept, gated, and the change put back.
    fn head_fails(&mut self, head: &str, paths: &[String]) -> Result<bool, String> {
        let snap = snapshot(&self.tree, head)?;
        git(&self.tree, &["reset", "--hard", "--quiet", head])?;
        git(&self.tree, &["clean", "-fdq"])?;
        let fails = self.gate(head, paths).is_err();
        put(&self.tree, &tree_of(&self.tree, &snap)?, head)?;
        Ok(fails)
    }
}

/// What the worktree holds, tracked and untracked files alike, as a commit on `parent`, read through
/// an index of its own so the job's index is left as it is.
fn snapshot(tree: &Path, parent: &str) -> Result<String, String> {
    let index = scratch("index");
    let at = Some(index.as_path());
    let made = (|| {
        index_git(tree, at, &["read-tree", "HEAD"])?;
        index_git(tree, at, &["add", "-A", "--", "."])?;
        index_git(tree, at, &["write-tree"])
    })();
    let _ = fs::remove_file(&index);
    throwaway(tree, &made?, parent)
}

/// The worktree set to the files of `files`, a tree, on `head`: the head checked out and the
/// difference left uncommitted, files the head does not track left untracked.
fn put(tree: &Path, files: &str, head: &str) -> Result<(), String> {
    let carried = throwaway(tree, files, head)?;
    git(tree, &["reset", "--hard", "--quiet", &carried])?;
    git(tree, &["reset", "--quiet", head]).map(|_| ())
}

/// A commit of `tree` on `parent`, never signed and on no branch.
fn throwaway(dir: &Path, tree: &str, parent: &str) -> Result<String, String> {
    git(
        dir,
        &[
            "-c",
            "user.name=docket",
            "-c",
            "user.email=docket@localhost",
            "commit-tree",
            "--no-gpg-sign",
            tree,
            "-p",
            parent,
            "-m",
            "settle",
        ],
    )
}

/// The paths the worktree's change touches against `base`.
fn changed(tree: &Path, base: &str) -> Result<Vec<String>, String> {
    let snap = snapshot(tree, base)?;
    Ok(git(tree, &["diff", "--name-only", base, &snap])?
        .lines()
        .map(str::to_string)
        .collect())
}

/// Whether carrying the change onto `head` would move a submodule: the head or the change pins
/// one anew, or a submodule checked out here holds edits of its own. The carry resets only this
/// repository's files, so such a change is gated where it was made, on its own base.
fn pins_move(tree: &Path, base: &str, head: &str, snap: &str) -> bool {
    let links = |rev: &str| job::gitlinks(tree, &["ls-tree", "-r", "-z", rev], 2).ok();
    let (Some(at_base), Some(at_head), Some(at_snap)) = (links(base), links(head), links(snap))
    else {
        return true;
    };
    at_base != at_head
        || at_base != at_snap
        || at_base.iter().any(|(path, _)| {
            let inside = tree.join(path);
            job::is_repository(&inside)
                && git(&inside, &["status", "--porcelain"]).is_ok_and(|s| !s.is_empty())
        })
}

fn tree_of(dir: &Path, commit: &str) -> Result<String, String> {
    git(dir, &["rev-parse", &format!("{commit}^{{tree}}")])
}

fn commit(dir: &Path, rev: &str) -> Option<String> {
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

fn short(sha: &str) -> &str {
    &sha[..sha.len().min(10)]
}

/// `cmd` run to its end, or stopped at `deadline`: its exit code, 124 when it was stopped. It stays
/// in the job's process group, so a kill of the job stops it too.
fn wait_until(cmd: &mut Command, deadline: u64) -> Result<i32, String> {
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("the session could not resume: {e}"))?;
    let left = deadline.saturating_sub(job::now());
    let until = Instant::now() + Duration::from_secs(left);
    loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            return Ok(status.code().unwrap_or(1));
        }
        if Instant::now() >= until {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(124);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// How to report again, the close of every prompt a resumed session is given.
const AGAIN: &str = "Fix it in this worktree, run the gate again, and end with your report as \
                     the brief says: OBSERVE lines, NOTE, MESSAGE, then DONE, or FAILED with the \
                     reason. Never commit.";

fn no_message() -> String {
    format!(
        "Your report says DONE and your worktree holds a change, but the report has no MESSAGE \
         line, so the lead cannot commit it. End with your report again, with the MESSAGE line: \
         one short imperative line, as the brief says. {AGAIN}"
    )
}

fn conflicts(head: &str, files: &[String]) -> String {
    format!(
        "After your report, your change was carried onto the newest head, {}, where it will land, \
         and it conflicts with that head in {}. The conflict markers are in those files in this \
         worktree, now on that head with your change uncommitted. Settle them, keeping both \
         sides' intent. {AGAIN}",
        short(head),
        files.join(", ")
    )
}

fn failed(head: &str, failure: &Failure) -> String {
    format!(
        "After your report, your change was gated on the head {}, where it will land, and the \
         gate failed. The head passes the gate on its own, so the failure is the change's. What \
         failed:\n\n{}\n\n{AGAIN}",
        short(head),
        failure.block
    )
}

#[cfg(test)]
#[path = "tests/settle.rs"]
mod tests;
