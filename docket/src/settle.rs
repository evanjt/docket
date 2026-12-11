//! The settle step between a build's session and its report. A build that ends DONE with a change
//! in its worktree has that change carried onto the newest head the machine holds and gated there
//! with the `gate` fact, so its DONE stands only on a change that passes on the head it will land
//! on. A failure goes back to the same session, resumed with what failed, at most `tries` times
//! inside the job's budget.
//!
//! The head is the work branch's tip the lander shares with each machine under [`head_ref`]. The
//! change is carried as a three-way merge from the job's base, in no index of the job's and no
//! stash: the worktree ends on the head with the change uncommitted, and the job's recorded base
//! becomes that head, so the lead's collect commits onto it. A submodule the change moved is
//! replayed in its own repository onto the commit the head pins, and one with edits of its own is
//! checked out there with them kept; a submodule the head moved is checked out at its new pin. A
//! job in several repositories carries each onto its own head and gates once in the job directory.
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

/// The branch that holds a build's settled change from the moment it is snapshotted until its job
/// is removed, so a collect that is refused leaves the change reachable from a ref.
#[must_use]
pub fn kept_ref(id: &str, job: &str) -> String {
    format!("kept/{}-{job}-settled", id.to_lowercase())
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
/// session reported otherwise or left no change, and that session's own report stands.
///
/// # Errors
/// The job's record cannot be read, or git fails in its worktree.
pub fn settle(dir: &Path, plan: &Plan) -> Result<Option<Settled>, String> {
    let meta = job::meta(dir).ok_or_else(|| format!("{}: no job here", dir.display()))?;
    if meta.role != "build" {
        return Ok(None);
    }
    let tree = PathBuf::from(&meta.worktree);
    let units = if meta.parts.is_empty() {
        vec![Unit {
            repo: None,
            tree: tree.clone(),
            base: meta.base.clone().unwrap_or_default(),
            apart: Vec::new(),
            prefix: String::new(),
        }]
    } else {
        meta.parts
            .iter()
            .map(|p| {
                let at = PathBuf::from(&p.worktree);
                let rel = |o: &Path| {
                    o.strip_prefix(&at)
                        .ok()
                        .filter(|r| !r.as_os_str().is_empty())
                        .map(|r| r.display().to_string())
                };
                Unit {
                    repo: Some(p.repo.clone()),
                    base: p.base.clone(),
                    apart: meta
                        .parts
                        .iter()
                        .filter_map(|o| rel(Path::new(&o.worktree)))
                        .collect(),
                    prefix: at
                        .strip_prefix(&tree)
                        .map(|r| r.display().to_string())
                        .unwrap_or_default(),
                    tree: at,
                }
            })
            .collect()
    };
    let _marker = Marker::new(dir);
    let kept = kept_ref(&meta.id, &meta.name);
    let mut s = Step {
        dir,
        plan,
        tree,
        units,
        runner: meta.runner,
        model: meta.model,
        effort: meta.effort,
        resumes: 0,
        head_checked: None,
        runs: 0,
        kept,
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

/// One repository of a job: the job's worktree of it and the commit its change is taken against.
struct Unit {
    /// The repository as the item names it, for a job in several.
    repo: Option<String>,
    tree: PathBuf,
    base: String,
    /// The worktrees of the job's other repositories inside this one, which are not its change.
    apart: Vec<String>,
    /// Where `tree` sits in the job's directory, empty for its top.
    prefix: String,
}

impl Unit {
    /// `path`, a path in this repository, as it reads from the job's directory.
    fn in_job(&self, path: &str) -> String {
        if self.prefix.is_empty() {
            path.to_string()
        } else {
            format!("{}/{path}", self.prefix)
        }
    }
}

/// What carrying every repository's change onto its head came to.
enum Heads {
    /// The step ends here with this.
    Decided(Settled),
    /// The change conflicts with the head, named first, in these files, now in the worktrees.
    Conflicts(String, Vec<String>),
    /// Every change is on its head, or its head had not moved.
    Carried,
}

/// One repository's change worked out to be carried onto its head, nothing written yet.
struct Carry {
    unit: usize,
    head: String,
    /// The tree of the head with the change merged in.
    merged: String,
    /// Each submodule's worktree with the tree and the commit it ends on.
    inside: Vec<(PathBuf, String, String)>,
    /// The files the change conflicts with the head in, from the job's directory.
    files: Vec<String>,
}

/// One job's settle step under way.
struct Step<'a> {
    dir: &'a Path,
    plan: &'a Plan<'a>,
    /// The job's directory of worktrees, or its one worktree.
    tree: PathBuf,
    units: Vec<Unit>,
    runner: String,
    model: String,
    effort: Option<String>,
    resumes: u32,
    /// The head already gated alone, which is gated once.
    head_checked: Option<String>,
    /// Gate runs so far, which name their logs.
    runs: u32,
    /// The branch each repository's snapshot of the change is kept on.
    kept: String,
}

impl Step<'_> {
    fn run(&mut self) -> Result<Option<Settled>, String> {
        loop {
            let row = job::row(self.dir, job::now()).ok_or("the job's record cannot be read")?;
            let said = row.last.as_deref().map(job::report).and_then(|(r, _)| r);
            if !matches!(said, Some(Report::Done(_))) {
                return Ok(None);
            }
            if self.units.iter().any(|u| u.base.is_empty()) {
                return Err("the job records no base".into());
            }
            let mut snaps = Vec::new();
            let mut changed_any = false;
            for u in &self.units {
                let snap = snapshot(&u.tree, &u.base, &u.apart)?;
                let moved = tree_of(&u.tree, &snap)? != tree_of(&u.tree, &u.base)?;
                if moved {
                    git(&u.tree, &["branch", "-f", &self.kept, &snap])?;
                }
                changed_any |= moved;
                snaps.push(snap);
            }
            if !changed_any {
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
            match self.carry_heads(&snaps)? {
                Heads::Decided(d) => return Ok(Some(d)),
                Heads::Conflicts(head, files) => {
                    self.resume(&conflicts(&head, &files))?;
                    continue;
                }
                Heads::Carried => {}
            }
            let mut paths = Vec::new();
            for u in &self.units {
                for p in changed(&u.tree, &u.base, &u.apart)? {
                    paths.push(u.in_job(&p));
                }
            }
            let base = self.units[0].base.clone();
            let Err(failure) = self.gate(&base, &paths) else {
                let tree = tree_of(
                    &self.tree,
                    &snapshot(&self.tree, &base, &self.units[0].apart)?,
                )?;
                let mut settled = self.decided(format!("DONE gated {}", short(&base)), Some(base));
                settled.tree = Some(tree);
                return Ok(Some(settled));
            };
            let bases = self
                .units
                .iter()
                .map(|u| u.base.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            if self.head_checked.as_deref() != Some(bases.as_str()) {
                self.head_checked = Some(bases);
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

    /// Each repository whose head moved carried onto it, or what stops that.
    fn carry_heads(&mut self, snaps: &[String]) -> Result<Heads, String> {
        let mut carries = Vec::new();
        for (i, u) in self.units.iter().enumerate() {
            let Some(head) = self.head(u).filter(|h| *h != u.base) else {
                continue;
            };
            match self.plan_carry(i, &head, &snaps[i])? {
                Ok(c) => carries.push(c),
                Err(files) => {
                    return Ok(Heads::Decided(self.decided(
                        format!(
                            "FAILED the change to a submodule conflicts with the head {} in {}",
                            short(&head),
                            files.join(", ")
                        ),
                        None,
                    )));
                }
            }
        }
        let files: Vec<String> = carries.iter().flat_map(|c| c.files.clone()).collect();
        if !files.is_empty() && !self.can_resume() {
            return Ok(Heads::Decided(self.decided(
                format!(
                    "FAILED the change conflicts with the head {} in {}",
                    short(&carries[0].head),
                    files.join(", ")
                ),
                None,
            )));
        }
        for c in &carries {
            self.apply(c)?;
        }
        Ok(match carries.first() {
            Some(c) if !files.is_empty() => Heads::Conflicts(c.head.clone(), files),
            _ => Heads::Carried,
        })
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
    fn head(&self, unit: &Unit) -> Option<String> {
        let (tree, base) = (&unit.tree, unit.base.as_str());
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

    /// Whether the heads fail the gate on their own on `paths`: each change set aside in a commit,
    /// each worktree and submodule reset to its head with ignored files kept, gated, and the
    /// changes put back.
    fn head_fails(&mut self, head: &str, paths: &[String]) -> Result<bool, String> {
        let mut aside = Vec::new();
        for u in &self.units {
            aside.push(Aside::of(u)?);
        }
        for (u, a) in self.units.iter().zip(&aside) {
            git(&u.tree, &["reset", "--hard", "--quiet", &u.base])?;
            git(&u.tree, &["clean", "-fdq"])?;
            for (inside, _, _) in &a.subs {
                let rel = inside.strip_prefix(&u.tree).unwrap_or(inside);
                let links = job::gitlinks(&u.tree, &["ls-tree", "-r", "-z", &u.base], 2)?;
                if let Some((_, pin)) = links.iter().find(|(p, _)| Path::new(p) == rel) {
                    put(inside, &tree_of(inside, pin)?, pin)?;
                }
            }
        }
        let fails = self.gate(head, paths).is_err();
        for (u, a) in self.units.iter().zip(&aside) {
            put(&u.tree, &tree_of(&u.tree, &a.snap)?, &u.base)?;
            for (inside, was, snap) in &a.subs {
                put(inside, &tree_of(inside, snap)?, was)?;
            }
        }
        Ok(fails)
    }

    /// `unit`'s change worked out to be carried onto `head`: each submodule the change moved
    /// replayed in its own repository onto the commit the head pins, and the commit each
    /// submodule's worktree ends on, with its edits kept. The files of a submodule's own conflict
    /// instead when its replay conflicts.
    fn plan_carry(
        &self,
        i: usize,
        head: &str,
        snap: &str,
    ) -> Result<Result<Carry, Vec<String>>, String> {
        let u = &self.units[i];
        let checkout = machine_checkout(&u.tree);
        for (path, pin) in job::gitlinks(&u.tree, &["ls-tree", "-r", "-z", head], 2)? {
            let inside = u.tree.join(&path);
            if job::is_repository(&inside) {
                let from = checkout.as_ref().map(|c| c.join(&path));
                job::fetch_pin(&inside, &pin, from.as_deref())
                    .map_err(|e| format!("{path}: {e}"))?;
            }
        }
        let prepared =
            match crate::replay::prepare(&u.tree, &u.tree, &u.base, snap, head, "settle")? {
                Ok(p) => p,
                Err(files) => return Ok(Err(files)),
            };
        let (merged, parent_files) =
            crate::replay::merge_tree(&u.tree, &prepared.from, head, &prepared.carried)?;
        let mut files: Vec<String> = parent_files.iter().map(|f| u.in_job(f)).collect();
        let mut inside = Vec::new();
        for (path, pin) in job::gitlinks(&u.tree, &["ls-tree", "-r", "-z", &merged], 2)? {
            let at = u.tree.join(&path);
            if !job::is_repository(&at) {
                continue;
            }
            let was = git(&at, &["rev-parse", "HEAD"])?;
            let edits = snapshot(&at, &was, &[])?;
            let dirty = tree_of(&at, &edits)? != tree_of(&at, &was)?;
            if !dirty && was == pin {
                continue;
            }
            let tree = if dirty {
                let (t, f) = crate::replay::merge_tree(&at, &was, &pin, &edits)?;
                files.extend(f.iter().map(|f| u.in_job(&format!("{path}/{f}"))));
                t
            } else {
                tree_of(&at, &pin)?
            };
            inside.push((at, tree, pin));
        }
        Ok(Ok(Carry {
            unit: i,
            head: head.to_string(),
            merged,
            inside,
            files,
        }))
    }

    /// `c` written: the worktree on the head with the change uncommitted, each submodule on its
    /// commit with its edits, and the head recorded as the base.
    fn apply(&mut self, c: &Carry) -> Result<(), String> {
        let u = &mut self.units[c.unit];
        put(&u.tree, &c.merged, &c.head)?;
        for (at, tree, pin) in &c.inside {
            git(at, &["checkout", "--quiet", "--detach"])?;
            put(at, tree, pin)?;
        }
        match &u.repo {
            Some(repo) => job::set_part_base(self.dir, repo, &c.head)?,
            None => job::set_base(self.dir, &c.head)?,
        }
        u.base.clone_from(&c.head);
        Ok(())
    }
}

/// A repository's worktree and each submodule's set aside as commits, to be put back.
struct Aside {
    snap: String,
    /// Each submodule's worktree, its commit and a commit of its worktree on that.
    subs: Vec<(PathBuf, String, String)>,
}

impl Aside {
    fn of(u: &Unit) -> Result<Self, String> {
        let mut subs = Vec::new();
        for (path, _) in job::gitlinks(&u.tree, &["ls-tree", "-r", "-z", &u.base], 2)? {
            let at = u.tree.join(path);
            if job::is_repository(&at) {
                let was = git(&at, &["rev-parse", "HEAD"])?;
                let snap = snapshot(&at, &was, &[])?;
                subs.push((at, was, snap));
            }
        }
        Ok(Self {
            snap: snapshot(&u.tree, &u.base, &u.apart)?,
            subs,
        })
    }
}

/// The checkout of the repository a worktree belongs to, which holds the commits the lander shares.
fn machine_checkout(tree: &Path) -> Option<PathBuf> {
    git(
        tree,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .ok()
    .and_then(|common| Path::new(&common).parent().map(Path::to_path_buf))
}

/// What the worktree holds, tracked and untracked files alike, as a commit on `parent`, read through
/// an index of its own so the job's index is left as it is. The worktrees of `apart` inside it
/// belong to other repositories and are left out.
fn snapshot(tree: &Path, parent: &str, apart: &[String]) -> Result<String, String> {
    let index = scratch("index");
    let at = Some(index.as_path());
    let mut add = vec!["add".to_string(), "-A".into(), "--".into(), ".".into()];
    add.extend(apart.iter().map(|a| format!(":(exclude,literal){a}")));
    let made = (|| {
        index_git(tree, at, &["read-tree", "HEAD"])?;
        index_git(
            tree,
            at,
            &add.iter().map(String::as_str).collect::<Vec<_>>(),
        )?;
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
fn changed(tree: &Path, base: &str, apart: &[String]) -> Result<Vec<String>, String> {
    let snap = snapshot(tree, base, apart)?;
    Ok(git(tree, &["diff", "--name-only", base, &snap])?
        .lines()
        .map(str::to_string)
        .collect())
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
