//! What a lead does to a machine: choose one with a free slot, reach it, push a branch to it, fetch
//! one back and commit a job's change here. A machine is the one this client runs on when its name is the host of this client's key,
//! and any other is reached over ssh at the address the server records for it. Nothing here names a
//! machine, an address or a path: they all come from the server and the machine itself.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

use docket_core::machine::Machine;

use crate::job::Change;

/// Where a lead stands on this machine: the roots bound here, its directory, the outermost
/// checkout that directory belongs to, and the repository it is in.
pub struct Here<'a> {
    pub roots: &'a [docket_client::roots::Root],
    pub slug: &'a str,
    pub cwd: &'a str,
    pub top: Option<&'a str>,
    pub own: Option<&'a Path>,
}

impl Here<'_> {
    /// The lead's repository for an item: the one the item names, else `default`, the `checkout`
    /// fact, under the root the lead stands in. A lead outside every root, in a worktree of its
    /// own, keeps that worktree for an item naming none, and finds a named one under the root of
    /// the checkout its worktree belongs to. `None` when no root is found.
    #[must_use]
    pub fn repo(&self, named: Option<&str>, default: &str) -> Option<PathBuf> {
        let rel = named.unwrap_or(default);
        let under = |top: Option<&str>| {
            crate::ctx::root_at(self.roots, self.slug, self.cwd, top)
                .map(|root| crate::local::expand(&root, rel))
        };
        if let Some(dir) = under(None) {
            return Some(dir);
        }
        match (named, self.own) {
            (None, Some(own)) => Some(own.to_path_buf()),
            _ => under(self.top),
        }
    }
}

/// The job role to dispatch an item as: the one the lead names, else the role of the item's row in
/// the ready queue. An item the queue does not offer, and no role named, is refused with why.
///
/// # Errors
/// The item is not in the ready queue and the lead named no role.
pub fn role_for(
    row: Option<&serde_json::Value>,
    named: Option<&str>,
    id: &str,
) -> Result<String, String> {
    if let Some(role) = named {
        return Ok(role.to_string());
    }
    row.and_then(|r| r["role"].as_str())
        .map(str::to_string)
        .ok_or_else(|| {
            format!(
                "{id} is not in the ready queue (held, waiting, the owner's turn or a plan with open work): \
                 name --role to dispatch it anyway"
            )
        })
}

/// The assignments under an audit's plan by runner, as its ready row counts them.
#[must_use]
pub fn runner_counts(row: Option<&serde_json::Value>) -> BTreeMap<String, usize> {
    row.and_then(|r| r["audit_runners"].as_object())
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| Some((k.clone(), usize::try_from(v.as_u64()?).ok()?)))
                .collect()
        })
        .unwrap_or_default()
}

/// The branch a dispatch claims an item on: the lead's prefix, the id, and a number nobody guesses.
#[must_use]
pub fn branch_for(id: &str, n: u32) -> String {
    format!("lead/{}-{n}", id.to_lowercase())
}

/// A number for a branch, from the clock and the process, so two leads never pick the same one.
#[must_use]
pub fn nonce() -> u32 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or_default();
    (nanos ^ std::process::id().rotate_left(16)) % 100_000
}

/// The machines a job may start on, in the order they are tried: those with the runner, not under
/// a usage limit of it at `now`, and a free slot, the most free first, this machine first among
/// equals, then by name. `running` counts the jobs running on each machine.
#[must_use]
pub fn ranked<'a>(
    machines: &'a [Machine],
    running: &BTreeMap<String, usize>,
    runner: &str,
    here: &str,
    now: &str,
) -> Vec<&'a Machine> {
    let mut out: Vec<(&Machine, usize)> = machines
        .iter()
        .filter(|m| m.runners.iter().any(|r| r == runner) && m.limited(runner, now).is_none())
        .map(|m| (m, free(m, running)))
        .filter(|(_, free)| *free > 0)
        .collect();
    out.sort_by_key(|(m, free)| (std::cmp::Reverse(*free), m.name != here, m.name.clone()));
    out.into_iter().map(|(m, _)| m).collect()
}

/// The machines a project's `machines` fact allows: `local` is the machine named `here`, else the
/// comma-separated names; unset allows the whole fleet.
///
/// # Errors
/// The fact names no machine of the fleet, which says which name or that `here` is not in it.
pub fn allowed(
    fleet: Vec<Machine>,
    fact: Option<&str>,
    here: &str,
) -> Result<Vec<Machine>, String> {
    let Some(fact) = fact.map(str::trim).filter(|f| !f.is_empty()) else {
        return Ok(fleet);
    };
    let names: Vec<&str> = if fact == "local" {
        if !fleet.iter().any(|m| m.name == here) {
            return Err(format!(
                "the machines fact is local, and {here} is not a machine: docket machines"
            ));
        }
        vec![here]
    } else {
        let names: Vec<&str> = fact.split(',').map(str::trim).collect();
        if let Some(bad) = names.iter().find(|n| !fleet.iter().any(|m| m.name == **n)) {
            return Err(format!(
                "the machines fact names {bad}, which is not a machine: docket machines"
            ));
        }
        names
    };
    Ok(fleet
        .into_iter()
        .filter(|m| names.contains(&m.name.as_str()))
        .collect())
}

/// The runners under a usage limit at `now` on every machine that has them, each with the earliest
/// reset among those machines: the runners no dispatch can use until then.
#[must_use]
pub fn limited_runners(machines: &[Machine], now: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for runner in docket_core::machine::RUNNERS {
        let having: Vec<&Machine> = machines
            .iter()
            .filter(|m| m.runners.iter().any(|r| r == runner))
            .collect();
        let resets: Vec<&str> = having
            .iter()
            .filter_map(|m| m.limited(runner, now))
            .collect();
        if !having.is_empty() && resets.len() == having.len() {
            if let Some(first) = resets.into_iter().min() {
                out.insert(runner.to_string(), first.to_string());
            }
        }
    }
    out
}

/// A claim held by a job a lead started on a machine, and whether the job has reported its end.
pub struct JobClaim {
    pub project: String,
    pub id: String,
    pub machine: String,
    pub job: String,
    pub branch: String,
    pub ended: bool,
    /// When its landing stage last moved, if it has one.
    pub land_at: Option<String>,
}

/// The claims among a project's `/wip` rows that a job holds on a machine. A job has ended once its
/// claim holds the word its end left.
#[must_use]
pub fn job_claims(slug: &str, rows: &serde_json::Value) -> Vec<JobClaim> {
    let mut out = Vec::new();
    for r in rows.as_array().into_iter().flatten() {
        if let (Some(id), Some(machine), Some(job), Some(branch)) = (
            r["id"].as_str(),
            r["claim_on"].as_str(),
            r["claim_job"].as_str(),
            r["claim_branch"].as_str(),
        ) {
            out.push(JobClaim {
                project: slug.to_string(),
                id: id.to_string(),
                machine: machine.to_string(),
                job: job.to_string(),
                branch: branch.to_string(),
                ended: !r["claim_report"].is_null(),
                land_at: r["claim_land"]["at"].as_str().map(str::to_string),
            });
        }
    }
    out
}

/// The names of the gate runs a machine's job rows show running.
#[must_use]
pub fn running_gate_runs(rows: &[serde_json::Value]) -> Vec<String> {
    rows.iter()
        .filter(|r| r["role"] == "gate" && r["state"] == "running")
        .filter_map(|r| r["name"].as_str().map(str::to_string))
        .collect()
}

/// Whether a gate run of `started` no longer shows running in `now`.
#[must_use]
pub fn gate_run_ended(started: &[String], now: &[serde_json::Value]) -> bool {
    let still = running_gate_runs(now);
    started.iter().any(|n| !still.contains(n))
}

/// Whether a job of the claims `held` has ended by `now`, the claims read since: its claim holds the
/// word its end left, or is held no more.
#[must_use]
pub fn any_ended(held: &[JobClaim], now: &[JobClaim]) -> bool {
    held.iter().any(|h| {
        !now.iter()
            .any(|c| !c.ended && c.project == h.project && c.id == h.id && c.branch == h.branch)
    })
}

/// Whether a land event has happened between the claims `before` and `now`: a claim's landing
/// stage moved or appeared, or a claim that had one is held no more.
#[must_use]
pub fn land_moved(before: &[JobClaim], now: &[JobClaim]) -> bool {
    let same =
        |a: &JobClaim, b: &JobClaim| a.project == b.project && a.id == b.id && a.branch == b.branch;
    now.iter().any(|c| {
        c.land_at.is_some() && !before.iter().any(|b| same(b, c) && b.land_at == c.land_at)
    }) || before
        .iter()
        .any(|b| b.land_at.is_some() && !now.iter().any(|c| same(b, c)))
}

/// The end a job reported for the claim on `branch`, from the item's log: the data of the newest
/// `job_reported` event of that claim that carries an `end`.
#[must_use]
pub fn ended_in(log: &serde_json::Value, branch: &str) -> Option<serde_json::Value> {
    log.as_array()?
        .iter()
        .rev()
        .filter(|e| e["kind"] == "job_reported" && e["branch"] == branch)
        .map(|e| &e["data"])
        .find(|d| d["end"].is_string())
        .cloned()
}

/// Whether a machine is to be read over ssh for the jobs being waited on: only when `since` the
/// last read, or the start of the wait, has passed `fallback`, a report being then overdue.
#[must_use]
pub fn read_machines_now(since: std::time::Duration, fallback: std::time::Duration) -> bool {
    since >= fallback
}

/// Whether a job being waited on, as (machine, job name), is no longer running in the rows read
/// from its machine.
#[must_use]
pub fn gone(waited: &[(String, String)], rows: &[serde_json::Value]) -> bool {
    waited.iter().any(|(machine, name)| {
        !rows.iter().any(|r| {
            r["state"] == "running"
                && r["machine"] == machine.as_str()
                && r["name"] == name.as_str()
        })
    })
}

/// The slots a machine has left.
#[must_use]
pub fn free(m: &Machine, running: &BTreeMap<String, usize>) -> usize {
    let slots = usize::try_from(m.slots).unwrap_or(0);
    slots.saturating_sub(running.get(&m.name).copied().unwrap_or(0))
}

/// Each running canary row added to the jobs running on its machine: it holds a slot as a job does.
pub fn count_canaries(counts: &mut BTreeMap<String, usize>, rows: &[serde_json::Value]) {
    for r in rows {
        if r["role"] == "canary" && r["state"] == "running" {
            if let Some(m) = r["machine"].as_str() {
                *counts.entry(m.to_string()).or_insert(0) += 1;
            }
        }
    }
}

/// Each canary row's report followed by the project's last canary verdict and its run time, as the
/// server recorded it at `now` (epoch seconds). None leaves the rows as they are.
pub fn with_canary_verdict(
    rows: &mut [serde_json::Value],
    last: Option<&docket_core::canary::Run>,
    now: i64,
) {
    let Some(last) = last else {
        return;
    };
    for r in rows.iter_mut().filter(|r| r["role"] == "canary") {
        let head = r["report"].as_str().unwrap_or_default().trim();
        let verdict = format!("last {}", last.line(now));
        r["report"] = serde_json::Value::String(if head.is_empty() {
            verdict
        } else {
            format!("{head}; {verdict}")
        });
    }
}

/// A word for a POSIX shell, quoted so it reaches the program as it is.
#[must_use]
pub fn quote(word: &str) -> String {
    if !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./=:,@+%".contains(c))
    {
        return word.to_string();
    }
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// The directories put before `PATH` on a machine whose record names none.
const DEFAULT_PATH: &str = "$HOME/.local/bin:$HOME/.cargo/bin";

/// The command line run on another machine: `docket` with the arguments, found in the machine's
/// path prefix, a user install's directories by default, when the login's path does not have it.
#[must_use]
pub fn remote_line(args: &[String], path: Option<&str>) -> String {
    let words: Vec<String> = args.iter().map(|a| quote(a)).collect();
    format!(
        "PATH=\"{}:$PATH\" docket {}",
        path.unwrap_or(DEFAULT_PATH),
        words.join(" ")
    )
}

/// How a machine is reached from the one this client runs on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Via {
    Here,
    /// The address and the machine's path prefix.
    Ssh(String, Option<String>),
}

impl Via {
    #[must_use]
    pub fn of(m: &Machine, here: &str) -> Self {
        if m.name == here {
            Via::Here
        } else {
            Via::Ssh(m.ssh.clone(), m.path.clone())
        }
    }

    /// The git address of a repository at `path` on the machine: `user@host:path`, or a URL for an
    /// address given as `ssh://user@host:port`, the form that carries a port.
    #[must_use]
    pub fn git_url(&self, path: &str) -> String {
        match self {
            Via::Here => path.to_string(),
            Via::Ssh(addr, _) if addr.starts_with("ssh://") => {
                format!(
                    "{}/{}",
                    addr.trim_end_matches('/'),
                    path.trim_start_matches('/')
                )
            }
            Via::Ssh(addr, _) => format!("{addr}:{path}"),
        }
    }

    /// `docket ARGS` on the machine: its output, or what it printed when it failed.
    ///
    /// # Errors
    /// The command could not be started or exited non-zero.
    pub fn docket(&self, args: &[String]) -> Result<String, String> {
        let mut cmd = match self {
            Via::Here => {
                let exe = std::env::current_exe().map_err(|e| format!("docket: {e}"))?;
                let mut c = Command::new(exe);
                c.args(args);
                c
            }
            Via::Ssh(addr, path) => {
                let mut c = Command::new(ssh_program());
                c.args(ssh_options());
                c.args([addr.as_str(), &remote_line(args, path.as_deref())]);
                c
            }
        };
        output(&mut cmd, &self.label())
    }

    fn label(&self) -> String {
        match self {
            Via::Here => "this machine".into(),
            Via::Ssh(addr, _) => addr.clone(),
        }
    }
}

/// The ssh program, `DOCKET_SSH` when set, which a test points at a stand-in.
#[must_use]
pub fn ssh_program() -> String {
    std::env::var("DOCKET_SSH")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "ssh".into())
}

/// The options of every ssh connection: no password prompt, and one master connection per
/// machine kept for a minute under the job state root, so the calls of a command share a
/// handshake. A `DOCKET_SSH` stand-in gets the plain options only.
#[must_use]
pub fn ssh_options() -> Vec<String> {
    let mut opts = vec!["-o".to_string(), "BatchMode=yes".to_string()];
    if std::env::var_os("DOCKET_SSH").is_some_and(|s| !s.is_empty()) {
        return opts;
    }
    opts.extend(control_options(&crate::job::state_root().join("ssh")));
    opts
}

/// The options that share a connection through sockets in `dir`, which is made private to the
/// owner when it can be; ssh falls back to a plain connection when the master cannot start.
fn control_options(dir: &Path) -> Vec<String> {
    if std::fs::create_dir_all(dir).is_ok() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        }
    }
    vec![
        "-o".into(),
        "ControlMaster=auto".into(),
        "-o".into(),
        format!("ControlPath={}/%C", dir.display()),
        "-o".into(),
        "ControlPersist=60".into(),
    ]
}

fn output(cmd: &mut Command, label: &str) -> Result<String, String> {
    let out = cmd.output().map_err(|e| format!("{label}: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if out.status.success() {
        return Ok(stdout);
    }
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    Err(format!(
        "{label}: {}",
        if stderr.is_empty() { stdout } else { stderr }
    ))
}

/// The identity of the commits docket makes for its own bookkeeping (snapshots, carried changes,
/// replays), so they do not depend on the machine having a git identity configured.
fn bookkeeping_identity(cmd: &mut Command) {
    for role in ["AUTHOR", "COMMITTER"] {
        cmd.env(format!("GIT_{role}_NAME"), "docket")
            .env(format!("GIT_{role}_EMAIL"), "docket@localhost");
    }
}

/// `git ARGS` in a repository, its ssh the one `docket` uses, never asking for a password.
///
/// # Errors
/// git could not be started or exited non-zero.
pub fn git(repo: &Path, args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(repo).args(args);
    bookkeeping_identity(&mut cmd);
    if std::env::var_os("GIT_SSH_COMMAND").is_none() {
        cmd.env(
            "GIT_SSH_COMMAND",
            format!("{} {}", ssh_program(), ssh_options().join(" ")),
        );
    }
    output(&mut cmd, "git")
}

/// Pushes `refspec` to a machine of the fleet. Nothing leaves the owner's machines, so the
/// pre-push hooks that look for private names do not run.
///
/// # Errors
/// git could not be started or exited non-zero.
pub fn push_to_machine(repo: &Path, url: &str, refspec: &str) -> Result<String, String> {
    git(repo, &["push", "--no-verify", url, refspec])
}

/// Each submodule commit `base` pins, pushed from the lead's checkout of that submodule to the
/// machine's checkout of it, under `refs/docket/pins/`. A pin may be a commit made here and pushed
/// nowhere, and a job there checks the submodule out at it. Returns what could not be pushed, as
/// `path: why`, for a submodule this checkout or the machine's does not hold as a repository.
#[must_use]
pub fn push_pins(repo: &Path, base: &str, url: &str) -> Vec<String> {
    let Ok(links) = crate::job::gitlinks(repo, &["ls-tree", "-r", "-z", base], 2) else {
        return vec![format!("{base}: its tree could not be read")];
    };
    let mut missed = Vec::new();
    for (path, pinned) in links {
        let inside = repo.join(&path);
        if !crate::job::is_repository(&inside) {
            missed.push(format!("{path}: not checked out here"));
            continue;
        }
        let there = format!("{}/{path}", url.trim_end_matches('/'));
        let refspec = format!("{pinned}:refs/docket/pins/{pinned}");
        if let Err(why) = push_to_machine(&inside, &there, &refspec) {
            missed.push(format!("{path}: {why}"));
        }
    }
    missed
}

/// The commits a job's change was made into here, none of them on a branch yet.
#[derive(Debug)]
pub struct Made {
    /// The commit in the lead's checkout.
    pub sha: String,
    /// Each submodule's commit, with the repository it was made in.
    pub inside: Vec<(PathBuf, String)>,
    /// Each submodule, by path, pinned at a commit no remote ref of its repository holds.
    pub unpublished: Vec<String>,
}

impl Made {
    /// The branch set to these commits, in the checkout and in each submodule they were made in.
    ///
    /// # Errors
    /// git refuses to set a branch.
    pub fn keep(&self, repo: &Path, branch: &str) -> Result<(), String> {
        for (dir, sha) in &self.inside {
            git(dir, &["branch", "-f", branch, sha])?;
        }
        git(repo, &["branch", "-f", branch, &self.sha]).map(|_| ())
    }
}

/// A job's change committed with `message` on `base`, in a worktree of `repo` removed afterwards.
/// Each submodule's change is first made a commit in this checkout's own repository of that
/// submodule, on the commit it is pinned at, and the commit here points at it. No branch moves.
///
/// # Errors
/// A submodule is not checked out here or lacks its pinned commit, a patch does not apply, or a
/// commit is refused, or a moved pin cannot be fetched from the job's machine `from`.
pub fn commit_change(
    repo: &Path,
    base: &str,
    change: &Change,
    message: &str,
    from: &Via,
) -> Result<Made, String> {
    let mut inside = Vec::new();
    let mut unpublished = Vec::new();
    let pins = commit_submodules(repo, change, message, from, &mut inside, &mut unpublished)?;
    let tmp = scratch("worktree");
    let tmp_s = tmp.display().to_string();
    git(repo, &["worktree", "add", "--detach", &tmp_s, base])?;
    let done = (|| {
        if !change.patch.trim().is_empty() {
            apply(&tmp, None, "--index", &change.patch)?;
        }
        pin(&tmp, None, &pins)?;
        git(&tmp, &["commit", "-q", "-m", message])?;
        git(&tmp, &["rev-parse", "HEAD"])
    })();
    let _ = git(repo, &["worktree", "remove", "--force", &tmp_s]);
    Ok(Made {
        sha: done?,
        inside,
        unpublished,
    })
}

/// Each submodule's change committed in its repository under `dir`, as the path and commit to pin.
fn commit_submodules(
    dir: &Path,
    change: &Change,
    message: &str,
    from: &Via,
    inside: &mut Vec<(PathBuf, String)>,
    unpublished: &mut Vec<String>,
) -> Result<Vec<(String, String)>, String> {
    let mut pins = Vec::new();
    for s in &change.submodules {
        let sub = dir.join(&s.path);
        let sha =
            match moved_pin(&sub, s, from).map_err(|e| format!("submodule {}: {e}", s.path))? {
                Some(sha) => {
                    if !on_a_remote_ref(&sub, &sha) {
                        unpublished.push(s.path.clone());
                    }
                    sha
                }
                None => commit_inside(&sub, &s.base, &s.change, message, from, inside, unpublished)
                    .map_err(|e| format!("submodule {}: {e}", s.path))?,
            };
        pins.push((s.path.clone(), sha));
    }
    Ok(pins)
}

/// The commit a job moved a submodule's pin to: a moved pin is pinned as it is, and nothing is
/// committed inside. A commit this checkout of the submodule lacks is fetched from the job's
/// repository of it on `from`. `None` when the job moved no pin, or this checkout is not a
/// repository, and the change is committed inside like any other.
///
/// # Errors
/// The commit is missing here and could not be fetched from the job's machine.
fn moved_pin(dir: &Path, s: &crate::job::Submodule, from: &Via) -> Result<Option<String>, String> {
    let Some(to) = s.moved_to.as_deref() else {
        return Ok(None);
    };
    if !crate::job::is_repository(dir) {
        return Ok(None);
    }
    let commit = format!("{to}^{{commit}}");
    let held = || git(dir, &["rev-parse", "--verify", "--quiet", &commit]).ok();
    if let Some(sha) = held() {
        return Ok(Some(sha));
    }
    let Some(at) = s.at.as_deref() else {
        return Ok(None);
    };
    let url = from.git_url(at);
    git(dir, &["fetch", "--no-tags", "--quiet", &url, to]).map_err(|why| {
        format!("{to} is in no clone here and could not be fetched from {url}: {why}")
    })?;
    Ok(held())
}

/// Whether a remote-tracking ref of the repository at `dir` holds `sha`.
fn on_a_remote_ref(dir: &Path, sha: &str) -> bool {
    git(
        dir,
        &[
            "for-each-ref",
            "--count=1",
            "--contains",
            sha,
            "refs/remotes",
        ],
    )
    .is_ok_and(|out| !out.is_empty())
}

/// A submodule's change as one commit on `base` in the repository at `dir`.
fn commit_inside(
    dir: &Path,
    base: &str,
    change: &Change,
    message: &str,
    from: &Via,
    inside: &mut Vec<(PathBuf, String)>,
    unpublished: &mut Vec<String>,
) -> Result<String, String> {
    if !crate::job::is_repository(dir) {
        return Err(format!(
            "not checked out at {}: git submodule update --init, then collect again",
            dir.display()
        ));
    }
    git(dir, &["cat-file", "-e", &format!("{base}^{{commit}}")]).map_err(|_| {
        format!(
            "no commit {base} in {}, the one it is pinned at",
            dir.display()
        )
    })?;
    let pins = commit_submodules(dir, change, message, from, inside, unpublished)?;
    let index = scratch("index");
    let made = (|| {
        let at = Some(index.as_path());
        index_git(dir, at, &["read-tree", base])?;
        if !change.patch.trim().is_empty() {
            apply(dir, at, "--cached", &change.patch)?;
        }
        pin(dir, at, &pins)?;
        let tree = index_git(dir, at, &["write-tree"])?;
        let signs = git(dir, &["config", "--type=bool", "--get", "commit.gpgsign"])
            .is_ok_and(|v| v == "true");
        let mut args = vec!["commit-tree"];
        if signs {
            args.push("-S");
        }
        args.extend([tree.as_str(), "-p", base, "-m", message]);
        git(dir, &args)
    })();
    let _ = std::fs::remove_file(&index);
    let sha = made?;
    inside.push((dir.to_path_buf(), sha.clone()));
    Ok(sha)
}

/// Each submodule at `path` pinned at its commit in the index.
fn pin(dir: &Path, index: Option<&Path>, pins: &[(String, String)]) -> Result<(), String> {
    for (path, sha) in pins {
        let info = format!("160000,{sha},{path}");
        index_git(dir, index, &["update-index", "--cacheinfo", &info])?;
    }
    Ok(())
}

/// A patch applied to the index, given on standard input so nothing of it is lost on the way.
fn apply(dir: &Path, index: Option<&Path>, to: &str, patch: &str) -> Result<(), String> {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(dir)
        .args(["apply", to, "--binary"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(i) = index {
        cmd.env("GIT_INDEX_FILE", i);
    }
    let mut child = cmd.spawn().map_err(|e| format!("git: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let mut text = patch.to_string();
        if !text.ends_with('\n') {
            text.push('\n');
        }
        stdin
            .write_all(text.as_bytes())
            .map_err(|e| format!("git apply: {e}"))?;
    }
    let out = child.wait_with_output().map_err(|e| format!("git: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    Err(format!(
        "git apply: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    ))
}

/// `git ARGS` on the index at `index`, or the repository's own when none is given.
///
/// # Errors
/// git could not be started or exited non-zero.
pub fn index_git(dir: &Path, index: Option<&Path>, args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(dir).args(args);
    bookkeeping_identity(&mut cmd);
    if let Some(i) = index {
        cmd.env("GIT_INDEX_FILE", i);
    }
    output(&mut cmd, "git")
}

/// The message a change is committed under: the lead's own when it gave one, else the job's.
#[must_use]
pub fn commit_message<'a>(own: Option<&'a str>, proposed: Option<&'a str>) -> Option<&'a str> {
    own.filter(|m| !m.is_empty()).or(proposed)
}

/// A path for a scratch file or worktree of this process, a different one on every call.
#[must_use]
pub fn scratch(kind: &str) -> PathBuf {
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("docket-collect-{}-{n}.{kind}", std::process::id()))
}

#[cfg(test)]
#[path = "tests/dispatch.rs"]
mod tests;
