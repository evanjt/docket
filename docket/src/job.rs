//! A job under a lead: one item worked by a headless Claude Code or Codex session in a worktree of
//! its own on this machine. Its state is a directory the lead reads, here or over ssh: `meta.json`,
//! the brief, the session's event stream, the pid and process group, the exit code and the final
//! message. Nothing here names a machine: the lead says where a job runs.

use std::fmt::Write as _;
use std::fs;
use std::io;
use std::io::Write as _;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use docket_core::fact::DEFAULT_MODEL;

/// The runners a job can be started on.
pub const RUNNERS: &[&str] = docket_core::machine::RUNNERS;

/// Each role's brief, with `{id}` and `{branch}` filled in when a job starts.
pub const BRIEFS: &[(&str, &str)] = &[
    ("build", include_str!("../../skills/job/build.md")),
    ("audit", include_str!("../../skills/job/audit.md")),
    ("plan", include_str!("../../skills/job/plan.md")),
];

/// The verbs only the lead runs: a job asking for one is refused.
pub const LEAD_VERBS: &[&str] = &[
    "start", "unclaim", "release", "close", "drop", "reopen", "land", "rebase",
];

/// The shell that runs the session, has the reporter settle it, records its exit code, then has the
/// reporter post the end to the server. `$1` is the job's directory, `$2` the reporter's path or
/// nothing, the rest the session's command. The settle step runs before the exit is written, so the
/// job reads as running while its change is gated, and writes `exit.session` when a resumed session
/// ended last. A reporter that fails changes nothing: the exit is the session's.
const WRAP: &str = r#"d=$1; r=$2; shift 2
"$@" </dev/null >"$d/events.jsonl" 2>"$d/stderr"
s=$?
if [ -n "$r" ]; then
  echo $s >"$d/exit.session"
  "$r" job settle "$d" </dev/null >>"$d/settle.log" 2>&1
  s=$(cat "$d/exit.session" 2>/dev/null || echo $s)
fi
echo $s >"$d/exit.part" && mv "$d/exit.part" "$d/exit"
[ -z "$r" ] || "$r" job report "$d" </dev/null >/dev/null 2>&1
true"#;

/// The line appended to a job's event stream before a session is resumed: the final message read
/// is the resumed session's, while tokens and cost keep summing over every session.
pub const RESUMED: &str = r#"{"type":"docket.resumed"}"#;

/// The most processes a job may hold at once.
pub const PROCESS_CAP: u32 = 2000;

/// How a job's process count is capped, so a runaway job stops at the cap and not the machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cap {
    /// A transient systemd scope of the user manager, limited in tasks.
    Systemd(u32),
    /// `RLIMIT_NPROC` set in the job's process before it runs, where no user manager is there.
    Rlimit(u32),
}

impl Cap {
    /// The cap for a machine: systemd's where `systemd-run` is on the path and a user manager runs.
    #[must_use]
    pub fn choose(has_systemd_run: bool, user_manager: bool, tasks: u32) -> Self {
        if has_systemd_run && user_manager {
            Self::Systemd(tasks)
        } else {
            Self::Rlimit(tasks)
        }
    }

    /// The cap this machine can enforce.
    #[must_use]
    pub fn detect() -> Self {
        let on_path = std::env::var_os("PATH")
            .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("systemd-run").is_file()));
        let manager = std::env::var_os("XDG_RUNTIME_DIR")
            .is_some_and(|d| Path::new(&d).join("systemd/private").exists());
        Self::choose(on_path, manager, PROCESS_CAP)
    }

    /// The program and arguments that start `argv` (a program and its arguments) under the cap.
    #[must_use]
    pub fn command(self, argv: &[String]) -> (String, Vec<String>) {
        match self {
            Self::Systemd(tasks) => {
                let mut line: Vec<String> = [
                    "--user".to_string(),
                    "--scope".to_string(),
                    "--quiet".to_string(),
                    "-p".to_string(),
                    format!("TasksMax={tasks}"),
                    "--".to_string(),
                ]
                .to_vec();
                line.extend_from_slice(argv);
                ("systemd-run".to_string(), line)
            }
            Self::Rlimit(_) => (argv[0].clone(), argv[1..].to_vec()),
        }
    }
}

/// The minutes a job may run when the lead names no budget.
pub const BUDGET: u64 = 240;

/// The minutes a Claude session's Bash tool gives a command that names no timeout of its own.
pub const COMMAND_DEFAULT: u64 = 30;

/// How a job is launched: who reports its end, what caps its processes, and how long it may run.
#[derive(Clone, Debug)]
pub struct Launch {
    /// The program run as `job report DIR` once the session ends. None where nothing should run: a
    /// reporter is never taken from the running executable by the library, since that is a test
    /// binary under test.
    pub reporter: Option<PathBuf>,
    pub cap: Cap,
    /// The job's budget in minutes, the lead's `job_timeout`.
    pub minutes: u64,
    /// The caller's environment, read for a value it already sets.
    pub inherited: fn(&str) -> Option<String>,
}

impl Default for Launch {
    fn default() -> Self {
        Self {
            reporter: None,
            cap: Cap::detect(),
            minutes: BUDGET,
            inherited: |k| std::env::var(k).ok(),
        }
    }
}

/// The Bash tool's timeouts a session starts with, in milliseconds. Claude Code caps one command
/// at ten minutes unless told otherwise, which a native build outlasts, so a command may run as
/// long as the job may, `minutes`, and one naming no timeout gets half an hour. A value the
/// caller's environment sets is kept. Codex reads neither.
#[must_use]
pub fn bash_timeouts(
    runner: &str,
    minutes: u64,
    inherited: impl Fn(&str) -> Option<String>,
) -> Vec<(&'static str, String)> {
    if runner != "claude" {
        return Vec::new();
    }
    [
        ("BASH_MAX_TIMEOUT_MS", minutes),
        ("BASH_DEFAULT_TIMEOUT_MS", COMMAND_DEFAULT),
    ]
    .into_iter()
    .map(|(key, m)| {
        let kept = inherited(key).filter(|v| !v.trim().is_empty());
        (
            key,
            kept.unwrap_or_else(|| m.saturating_mul(60_000).to_string()),
        )
    })
    .collect()
}

/// What a job is started with, recorded as `meta.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Meta {
    pub name: String,
    pub project: String,
    pub id: String,
    pub branch: String,
    pub runner: String,
    pub model: String,
    pub effort: Option<String>,
    pub role: String,
    pub worktree: String,
    /// Seconds since the epoch.
    pub started: u64,
    /// The commit the job started from, which its diff is taken against; the head its change was
    /// carried onto once the settle step carries it.
    #[serde(default)]
    pub base: Option<String>,
    /// The minutes the job may run, its `job_timeout`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minutes: Option<u64>,
    /// The repository the item named, under the project root, which the lead commits the change
    /// in; none is the `checkout` fact's.
    #[serde(default)]
    pub repo: Option<String>,
    /// Each repository of an item that names several, whose worktrees the job directory, then
    /// `worktree`, holds; empty for an item naming one or none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<Part>,
}

/// One repository of a job whose item names several.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    /// The repository as the item names it.
    pub repo: String,
    /// This machine's checkout of it, which the job's worktree belongs to.
    pub checkout: String,
    /// The job's worktree of it, inside the job directory.
    pub worktree: String,
    /// The commit the job started from there.
    pub base: String,
}

/// Where a repository sits in a job directory: its path under the project root, and another
/// project's root at that project's last word, so the directory is laid out like the root.
#[must_use]
pub fn place_of(repo: &str) -> PathBuf {
    let rel = match docket_core::label::foreign(repo) {
        Some((slug, sub)) => Path::new(slug.rsplit('/').next().unwrap_or(slug)).join(sub),
        None => PathBuf::from(repo),
    };
    rel.components()
        .filter(|c| matches!(c, std::path::Component::Normal(_)))
        .collect()
}

/// The brief for a role, filled in for one item on one branch.
#[must_use]
pub fn brief(role: &str, id: &str, branch: &str) -> Option<String> {
    BRIEFS
        .iter()
        .find(|(r, _)| *r == role)
        .map(|(_, text)| text.replace("{id}", id).replace("{branch}", branch))
}

/// A job's name: its branch, with anything but letters, digits, `.`, `_` and `-` as `-`.
#[must_use]
pub fn name_of(branch: &str) -> String {
    let name: String = branch
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect();
    name.trim_matches('-').to_string()
}

/// The directory a project's jobs live in under the state root: the slug with `/` as `-`.
#[must_use]
pub fn project_dir(root: &Path, slug: &str) -> PathBuf {
    root.join(slug.replace('/', "-"))
}

/// Where jobs are kept: `DOCKET_JOB_STATE`, else `$XDG_STATE_HOME/docket/jobs`, else
/// `~/.local/state/docket/jobs`.
#[must_use]
pub fn state_root() -> PathBuf {
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    if let Some(dir) = var("DOCKET_JOB_STATE") {
        return PathBuf::from(dir);
    }
    let base = var("XDG_STATE_HOME").map_or_else(
        || PathBuf::from(var("HOME").unwrap_or_default()).join(".local/state"),
        PathBuf::from,
    );
    base.join("docket/jobs")
}

/// The program a runner starts: `DOCKET_JOB_RUNNER_CLAUDE` or `DOCKET_JOB_RUNNER_CODEX` when set,
/// else the runner's own name on the path.
#[must_use]
pub fn program(runner: &str) -> String {
    std::env::var(format!("DOCKET_JOB_RUNNER_{}", runner.to_uppercase()))
        .ok()
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| runner.to_string())
}

/// The session's arguments for a runner: headless, every permission granted inside the worktree,
/// the events as JSON lines, and for Codex the final message written to `last`.
#[must_use]
pub fn args(
    runner: &str,
    model: &str,
    effort: Option<&str>,
    brief: &str,
    worktree: &Path,
    last: &Path,
) -> Vec<String> {
    let s = |v: &str| v.to_string();
    let mut out = Vec::new();
    if runner == "codex" {
        out.extend([s("exec"), s("--json")]);
        if model != DEFAULT_MODEL {
            out.extend([s("-m"), s(model)]);
        }
        if let Some(e) = effort {
            out.extend([s("-c"), format!("model_reasoning_effort=\"{e}\"")]);
        }
        out.extend([
            s("--dangerously-bypass-approvals-and-sandbox"),
            s("-C"),
            worktree.display().to_string(),
            s("-o"),
            last.display().to_string(),
            s(brief),
        ]);
    } else {
        out.extend([s("-p"), s(brief)]);
        if model != DEFAULT_MODEL {
            out.extend([s("--model"), s(model)]);
        }
        if let Some(e) = effort {
            out.extend([s("--effort"), s(e)]);
        }
        out.extend([
            s("--dangerously-skip-permissions"),
            s("--output-format"),
            s("stream-json"),
            s("--verbose"),
        ]);
    }
    out
}

/// The arguments that resume a session, `session`, with `prompt`, on the same model and flags it
/// was started with: Claude Code's `--resume`, Codex's `exec resume`, which runs in the worktree
/// it is started in.
#[must_use]
pub fn resume_args(
    runner: &str,
    model: &str,
    effort: Option<&str>,
    session: &str,
    prompt: &str,
    last: &Path,
) -> Vec<String> {
    let s = |v: &str| v.to_string();
    if runner == "codex" {
        let mut out = vec![s("exec"), s("resume"), s("--json")];
        if model != DEFAULT_MODEL {
            out.extend([s("-m"), s(model)]);
        }
        if let Some(e) = effort {
            out.extend([s("-c"), format!("model_reasoning_effort=\"{e}\"")]);
        }
        out.extend([
            s("--dangerously-bypass-approvals-and-sandbox"),
            s("-o"),
            last.display().to_string(),
            s(session),
            s(prompt),
        ]);
        return out;
    }
    let mut out = vec![s("--resume"), s(session)];
    out.extend(args(runner, model, effort, prompt, Path::new(""), last));
    out
}

/// The session a runner's event stream names last: Claude Code's `session_id`, Codex's thread.
#[must_use]
pub fn session_of(runner: &str, events: &str) -> Option<String> {
    events
        .lines()
        .rev()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find_map(|e| {
            let id = if runner == "codex" {
                (e["type"] == "thread.started").then(|| e["thread_id"].as_str())?
            } else {
                e["session_id"].as_str()
            };
            id.filter(|i| !i.is_empty()).map(str::to_string)
        })
}

/// Why a verb is refused inside a job, when it is one only the lead runs.
#[must_use]
pub fn refusal(verb: &str, job: Option<&str>) -> Option<String> {
    let job = job.filter(|j| !j.is_empty())?;
    LEAD_VERBS.contains(&verb).then(|| {
        format!(
            "docket {verb} is refused inside the job {job}: the lead claims, merges and closes. \
             End with the report line and the lead reads it."
        )
    })
}

/// Why a change to the releases or the areas, `verb`, is refused inside a job: they are the owner's
/// plan. Listing is not.
#[must_use]
pub fn owner_plan_refusal(verb: &str, action: &str, job: Option<&str>) -> Option<String> {
    let job = job.filter(|j| !j.is_empty())?;
    (action != "list").then(|| {
        format!(
            "docket {verb} {action} is refused inside the job {job}: the {verb} are the owner's \
             plan. Name what should change in your report."
        )
    })
}

/// Why installing instructions or skills, `what`, is refused inside a job: they are written outside
/// its worktree. Showing the diff is not.
#[must_use]
pub fn install_refusal(what: &str, job: Option<&str>) -> Option<String> {
    let job = job.filter(|j| !j.is_empty())?;
    (what == "install").then(|| {
        format!(
            "docket install is refused inside the job {job}: a job writes nothing outside its \
             worktree, and the owner installs the instructions and skills. Name what should \
             change in your report."
        )
    })
}

/// Why `new` or `add` is refused inside a job: every item a job files names its release, an empty
/// one the backlog, and its area or the plan it files under.
#[must_use]
pub fn unfiled(
    verb: &str,
    job: Option<&str>,
    release: Option<&str>,
    area: Option<&str>,
    parent: Option<&str>,
) -> Option<String> {
    let job = job.filter(|j| !j.is_empty())?;
    if release.is_none() {
        return Some(format!(
            "docket {verb} inside the job {job} needs --release: current, a later release, or \
             \"\" for the backlog, chosen by what the item is, as the brief's triage says."
        ));
    }
    (area.is_none() && parent.is_none()).then(|| {
        format!(
            "docket {verb} inside the job {job} needs --area NAME, or --parent PLAN to file it \
             under its plan and take the plan's area: every item names its area."
        )
    })
}

/// The report a job ends its final message with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "word", content = "what", rename_all = "UPPERCASE")]
pub enum Report {
    /// Done: its change is left in its worktree for the lead to commit. A sha, from a job that
    /// committed, is kept.
    Done(String),
    /// Waiting on this question.
    Waiting(String),
    /// Not done, for this reason.
    Failed(String),
}

impl Report {
    #[must_use]
    pub fn line(&self) -> String {
        match self {
            Report::Done(s) if s.is_empty() => "DONE".into(),
            Report::Done(s) => format!("DONE {s}"),
            Report::Waiting(q) => format!("WAITING {q}"),
            Report::Failed(r) => format!("FAILED {r}"),
        }
    }
}

/// One line read as a report: `DONE`, `WAITING Q<n>` or `FAILED <reason>`; `DONE <sha>` from a
/// job that committed is read too.
fn report_line(line: &str) -> Option<Report> {
    let line = line.trim().trim_matches('`').trim();
    if line == "DONE" {
        return Some(Report::Done(String::new()));
    }
    let (word, rest) = line.split_once(char::is_whitespace)?;
    let rest = rest.trim();
    match word {
        "DONE" if rest.len() >= 7 && rest.chars().all(|c| c.is_ascii_hexdigit()) => {
            Some(Report::Done(rest.to_string()))
        }
        "WAITING"
            if rest.len() > 1
                && rest.starts_with('Q')
                && rest[1..].chars().all(|c| c.is_ascii_digit()) =>
        {
            Some(Report::Waiting(rest.to_string()))
        }
        "FAILED" if !rest.is_empty() => Some(Report::Failed(rest.to_string())),
        _ => None,
    }
}

/// The text after a report marker at the start of a line, trimmed, with the marker optionally
/// wrapped in `**`: `MESSAGE text` and `**MESSAGE** text` both give `text`. None for another
/// line, and for a marker with nothing after it.
fn marked<'a>(line: &'a str, marker: &str) -> Option<&'a str> {
    let line = line.strip_prefix("**").unwrap_or(line);
    let rest = line.strip_prefix(marker)?;
    let rest = rest.strip_prefix("**").unwrap_or(rest);
    let rest = rest.strip_prefix(' ')?.trim();
    (!rest.is_empty()).then_some(rest)
}

/// The report and note of a final message: the report is its last line that says something (a
/// code fence aside), and the note the last line starting `NOTE `.
#[must_use]
pub fn report(text: &str) -> (Option<Report>, Option<String>) {
    let last = text
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty() && !l.chars().all(|c| c == '`'));
    let note = text
        .lines()
        .map(str::trim)
        .rev()
        .find_map(|l| marked(l, "NOTE"))
        .map(str::to_string);
    (last.and_then(report_line), note)
}

/// What a job saw on the way that is below the bar for an item of its own: every line of its final
/// message starting `OBSERVE `, in order.
#[must_use]
pub fn observations(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter_map(|l| marked(l, "OBSERVE"))
        .filter(|o| !o.is_empty())
        .map(str::to_string)
        .collect()
}

/// An observation split into the repository it names and its text: `[REPO] text` names a repository
/// as an item does, anything else is text alone.
#[must_use]
pub fn observation(line: &str) -> (Option<&str>, &str) {
    let line = line.trim();
    if let Some((repo, text)) = line.strip_prefix('[').and_then(|rest| rest.split_once(']'))
        && matches!(docket_core::label::repo_path(repo), Ok(Some(p)) if p == repo)
    {
        return (Some(repo), text.trim());
    }
    (None, line)
}

/// The observations as appended to the job's item.
#[must_use]
pub fn observed(job: &str, observations: &[String]) -> String {
    let list: Vec<String> = observations
        .iter()
        .map(|o| match observation(o) {
            (Some(repo), text) => format!("- [{repo}] {text}"),
            (None, text) => format!("- {text}"),
        })
        .collect();
    format!(
        "**Observations, from the job {job}.**\n\n{}",
        list.join("\n")
    )
}

/// The commit message a job proposes: the last line of its final message starting `MESSAGE `.
#[must_use]
pub fn message(text: &str) -> Option<String> {
    text.lines()
        .map(str::trim)
        .rev()
        .find_map(|l| marked(l, "MESSAGE"))
        .map(str::to_string)
}

/// What a session's event stream says: its final message, the tokens it spent and the cost it reported.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Read {
    pub last: Option<String>,
    pub tokens: Option<u64>,
    pub tokens_in: Option<u64>,
    /// The cost the runner reported, summed over its results; Codex reports none.
    pub cost: Option<f64>,
    /// The last error the runner's own stream reported, which is where a usage limit shows when the
    /// session ended without a final message.
    pub error: Option<String>,
}

/// A Claude Code stream: the longest `result` is the final message, and the tokens are summed over
/// every result. A Codex stream: the tokens of every completed turn; its final message is a file.
#[must_use]
pub fn read_events(runner: &str, events: &str) -> Read {
    let mut out = Read::default();
    for line in events.lines() {
        let Ok(e) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let counted = match (runner, e["type"].as_str()) {
            (_, Some("docket.resumed")) => {
                out.last = None;
                out.error = None;
                false
            }
            ("codex", Some("turn.completed")) => true,
            ("claude", Some("result")) => {
                if let Some(r) = e["result"].as_str()
                    && out.last.as_ref().is_none_or(|l| r.len() > l.len())
                {
                    out.last = Some(r.to_string());
                }
                true
            }
            (_, Some("error")) => {
                out.error = e["message"].as_str().map(str::to_string).or(out.error);
                false
            }
            ("codex", Some("turn.failed")) => {
                out.error = e["error"]["message"]
                    .as_str()
                    .map(str::to_string)
                    .or(out.error);
                false
            }
            _ => false,
        };
        if counted && let Some(n) = e["usage"]["output_tokens"].as_u64() {
            out.tokens = Some(out.tokens.unwrap_or(0) + n);
        }
        if counted && let Some(n) = e["usage"]["input_tokens"].as_u64() {
            out.tokens_in = Some(out.tokens_in.unwrap_or(0) + n);
        }
        if counted && let Some(c) = e["total_cost_usd"].as_f64() {
            out.cost = Some(out.cost.unwrap_or(0.0) + c);
        }
    }
    out
}

/// Where a job stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Running,
    Done,
    Failed,
    /// No exit was recorded and its process is gone.
    Lost,
}

impl State {
    #[must_use]
    pub fn word(self) -> &'static str {
        match self {
            State::Running => "running",
            State::Done => "done",
            State::Failed => "failed",
            State::Lost => "lost",
        }
    }
}

/// A job's state from its exit code, whether it was killed, and whether its process lives.
#[must_use]
pub fn state(exit: Option<&str>, killed: bool, alive: bool) -> State {
    match exit.map(str::trim) {
        Some("0") => State::Done,
        Some(_) => State::Failed,
        None if killed => State::Failed,
        None if alive => State::Running,
        None => State::Lost,
    }
}

/// Whether a process runs, as opposed to having ended or waiting to be reaped.
#[must_use]
pub fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks that the process exists and may be signalled.
    if pid <= 0 || unsafe { libc::kill(pid, 0) } != 0 {
        return false;
    }
    stat(pid).is_none_or(|(st, _)| st != 'Z')
}

/// A process's state letter and process group, from `/proc` where there is one.
fn stat(pid: i32) -> Option<(char, i32)> {
    let text = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let after = text.rsplit_once(')')?.1;
    let mut f = after.split_whitespace();
    let st = f.next()?.chars().next()?;
    let _ppid = f.next()?;
    let pgrp = f.next()?.parse().ok()?;
    Some((st, pgrp))
}

/// Whether any process of a group still runs.
#[must_use]
pub fn group_alive(pgid: i32) -> bool {
    if pgid <= 0 {
        return false;
    }
    if let Ok(entries) = fs::read_dir("/proc") {
        return entries
            .flatten()
            .filter_map(|e| e.file_name().to_str()?.parse::<i32>().ok())
            .filter_map(stat)
            .any(|(st, g)| g == pgid && st != 'Z');
    }
    // SAFETY: signal 0 only checks that a member of the group exists.
    unsafe { libc::killpg(pgid, 0) == 0 }
}

/// Seconds since the epoch.
#[must_use]
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn read(dir: &Path, file: &str) -> Option<String> {
    fs::read_to_string(dir.join(file)).ok()
}

fn number(dir: &Path, file: &str) -> Option<i32> {
    read(dir, file)?.trim().parse().ok()
}

/// A job's record read from its directory.
#[must_use]
pub fn meta(dir: &Path) -> Option<Meta> {
    serde_json::from_str(&read(dir, "meta.json")?).ok()
}

/// The commit the part of a job in `repo` is taken against recorded as `base`.
///
/// # Errors
/// The job's record cannot be read or written, or has no such part.
pub fn set_part_base(dir: &Path, repo: &str, base: &str) -> Result<(), String> {
    let mut m = meta(dir).ok_or_else(|| format!("{}: no job here", dir.display()))?;
    let part = m
        .parts
        .iter_mut()
        .find(|p| p.repo == repo)
        .ok_or_else(|| format!("{}: no part {repo}", dir.display()))?;
    part.base = base.to_string();
    write_meta(dir, &m)
}

/// The commit a job's change is taken against recorded as `base`, once its change is carried onto
/// that commit.
///
/// # Errors
/// The job's record cannot be read or written.
pub fn set_base(dir: &Path, base: &str) -> Result<(), String> {
    let mut m = meta(dir).ok_or_else(|| format!("{}: no job here", dir.display()))?;
    m.base = Some(base.to_string());
    write_meta(dir, &m)
}

fn write_meta(dir: &Path, m: &Meta) -> Result<(), String> {
    let text = serde_json::to_string_pretty(m).map_err(|e| e.to_string())?;
    let part = dir.join("meta.json.part");
    fs::write(&part, text).map_err(|e| format!("{}: {e}", part.display()))?;
    fs::rename(&part, dir.join("meta.json")).map_err(|e| format!("{}: {e}", dir.display()))
}

/// One job as `status` lists it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Row {
    pub name: String,
    pub project: String,
    pub id: String,
    pub branch: String,
    pub runner: String,
    pub model: String,
    pub effort: Option<String>,
    pub role: String,
    pub state: State,
    pub minutes: u64,
    pub tokens: Option<u64>,
    pub tokens_in: Option<u64>,
    /// The cost the runner reported.
    pub cost: Option<f64>,
    /// Seconds since the epoch at the job's start and end.
    pub started: u64,
    pub ended: u64,
    pub exit: Option<i32>,
    pub report: Option<String>,
    pub note: Option<String>,
    /// The one-line commit message the job proposes.
    pub message: Option<String>,
    /// What it saw on the way, below the bar for an item of its own.
    pub observations: Vec<String>,
    /// The commit the job started from.
    pub base: Option<String>,
    /// The repository the item named, under the project root; none is the `checkout` fact's.
    pub repo: Option<String>,
    /// The repositories of a job whose item names several, in the order its directory was made.
    pub repos: Vec<String>,
    /// The final message in full: the result of a Claude session, the last message file of Codex.
    pub last: Option<String>,
    /// The reset of the usage limit the job reported, as a stamp.
    pub limit: Option<String>,
    /// The head its change passed the gate on, once the settle step gated it.
    pub gated: Option<String>,
    /// The tree of that head with its change, the tree the gate passed on.
    pub gated_tree: Option<String>,
    /// Whether its session has ended and its change is being gated before the report stands.
    pub settling: bool,
    pub worktree: String,
    pub dir: String,
}

/// A job read from its directory; `None` when it holds no readable `meta.json`.
#[must_use]
pub fn row(dir: &Path, at: u64) -> Option<Row> {
    let meta: Meta = serde_json::from_str(&read(dir, "meta.json")?).ok()?;
    let exit = read(dir, "exit");
    let killed = dir.join("killed").exists();
    let live = number(dir, "pid").is_some_and(|pid| {
        alive(pid) && number(dir, "pgid").is_none_or(|g| stat(pid).is_none_or(|(_, pg)| pg == g))
    });
    let st = state(exit.as_deref(), killed, live);
    let events = read(dir, "events.jsonl").unwrap_or_default();
    let got = read_events(&meta.runner, &events);
    let last = read(dir, "final").or(got.last);
    let (said, note) = last.as_deref().map_or((None, None), report);
    let said = said.or_else(|| killed.then(|| Report::Failed("killed".into())));
    let settled = crate::settle::read(dir);
    // A job that finished or waits reports its work, which may quote a limit; only one that ended
    // without that report, or failed, ended on the limit.
    let limit = (!matches!(said, Some(Report::Done(_) | Report::Waiting(_))))
        .then(|| {
            last.as_deref()
                .and_then(docket_core::machine::reset_of)
                .or_else(|| {
                    got.error
                        .as_deref()
                        .and_then(docket_core::machine::reset_of)
                })
        })
        .flatten();
    let ended = ["exit", "killed"]
        .iter()
        .filter_map(|f| fs::metadata(dir.join(f)).ok()?.modified().ok())
        .filter_map(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .min()
        .unwrap_or(at);
    Some(Row {
        name: meta.name,
        project: meta.project,
        id: meta.id,
        branch: meta.branch,
        runner: meta.runner,
        model: meta.model,
        effort: meta.effort,
        role: meta.role,
        state: st,
        minutes: ended.saturating_sub(meta.started) / 60,
        tokens: got.tokens,
        tokens_in: got.tokens_in,
        cost: got.cost,
        started: meta.started,
        ended,
        exit: exit.as_deref().and_then(|e| e.trim().parse().ok()),
        report: settled
            .as_ref()
            .map(|s| s.report.clone())
            .or_else(|| said.map(|r| r.line())),
        note,
        message: last.as_deref().and_then(message),
        observations: last.as_deref().map(observations).unwrap_or_default(),
        base: meta.base,
        repo: meta.repo,
        repos: meta.parts.iter().map(|p| p.repo.clone()).collect(),
        last,
        limit,
        gated: settled.as_ref().and_then(|s| s.gated.clone()),
        gated_tree: settled.and_then(|s| s.tree),
        settling: st == State::Running && dir.join(crate::settle::SETTLING).exists(),
        worktree: meta.worktree,
        dir: dir.display().to_string(),
    })
}

/// Every job under the state root, by project and then start.
#[must_use]
pub fn rows(root: &Path, at: u64) -> Vec<(Row, u64)> {
    let mut out = Vec::new();
    let Ok(projects) = fs::read_dir(root) else {
        return out;
    };
    for p in projects.flatten() {
        let Ok(jobs) = fs::read_dir(p.path()) else {
            continue;
        };
        for j in jobs.flatten() {
            let dir = j.path();
            let started = read(&dir, "meta.json")
                .and_then(|m| serde_json::from_str::<Meta>(&m).ok())
                .map_or(0, |m| m.started);
            if let Some(r) = row(&dir, at) {
                out.push((r, started));
            }
        }
    }
    out.sort_by(|(a, sa), (b, sb)| (&a.project, sa, &a.name).cmp(&(&b.project, sb, &b.name)));
    out
}

/// The gate, canary and sweep runs of a project as job rows: each `.land-`, `.canary-` and `.sweep-` directory under
/// its jobs, with the batch members or the head its run recorded. A run is running while its process lives and no exit is written.
#[must_use]
pub fn gate_runs(root: &Path, slug: &str, at: u64) -> Vec<Value> {
    let Ok(dirs) = fs::read_dir(project_dir(root, slug)) else {
        return Vec::new();
    };
    let mut out: Vec<Value> = dirs
        .flatten()
        .filter_map(|d| {
            let name = d.file_name().to_string_lossy().into_owned();
            let role = if name.starts_with(".land-") {
                "gate"
            } else if name.starts_with(".canary-") {
                "canary"
            } else if name.starts_with(".sweep-") {
                "sweep"
            } else {
                return None;
            };
            Some((d, role))
        })
        .filter_map(|(d, role)| {
            let dir = d.path();
            let exit = read(&dir, "exit");
            let live = number(&dir, "pid").is_some_and(alive);
            let state = match exit.as_deref().map(str::trim) {
                Some("0") => "done",
                Some(_) => "failed",
                None if live => "running",
                None if number(&dir, "pid").is_none() => return None,
                None => "dead",
            };
            let from = fs::metadata(dir.join("pid"))
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(at, |t| t.as_secs());
            let to = if state == "running" {
                at
            } else {
                fs::metadata(dir.join("exit"))
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(at, |t| t.as_secs())
            };
            Some(serde_json::json!({
                "name": d.file_name().to_string_lossy(),
                "project": slug,
                "id": "",
                "role": role,
                "state": state,
                "minutes": to.saturating_sub(from) / 60,
                "report": read(&dir, "members").unwrap_or_default().trim(),
                "dir": dir.display().to_string(),
            }))
        })
        .collect();
    out.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    out
}

/// The directory of the job with this name, within one project when one is given.
///
/// # Errors
/// No job has the name, or jobs of several projects do and none was given.
pub fn find(root: &Path, name: &str, project: Option<&str>) -> Result<PathBuf, String> {
    let found: Vec<PathBuf> = rows(root, now())
        .into_iter()
        .filter(|(r, _)| r.name == name && project.is_none_or(|p| r.project == p))
        .map(|(r, _)| PathBuf::from(r.dir))
        .collect();
    match found.as_slice() {
        [one] => Ok(one.clone()),
        [] => Err(format!("no job {name} on this machine")),
        _ => Err(format!(
            "jobs named {name} in several projects here: pass -p SLUG"
        )),
    }
}

/// What a job is started from.
#[derive(Clone, Debug)]
pub struct Spec {
    pub project: String,
    pub id: String,
    pub branch: String,
    pub runner: String,
    pub model: String,
    pub effort: Option<String>,
    pub role: String,
    /// A shell command run in the new worktree before the session starts.
    pub provision: Option<String>,
    /// What cleans a reused slot while the disk is short.
    pub clean: Clean,
    /// The repository the item names, under the project root; none is the `checkout` fact's.
    pub repo: Option<String>,
    pub launch: Launch,
}

/// A job started: its name, its directory, and the process the caller may wait on or leave.
pub struct Started {
    pub name: String,
    pub dir: PathBuf,
    pub worktree: PathBuf,
    pub child: Child,
}

/// What a reusable worktree is named after the project: `<stem>-slot1`, `<stem>-slot2`.
const SLOT: &str = "slot";

/// What a job's worktrees are named after: the project's last word, then the repository the item
/// names with `/` as `-`, so the slots of sibling repositories beside one another stay apart.
fn slot_stem(project: &str, repo: Option<&str>) -> String {
    let stem = project.rsplit('/').next().unwrap_or(project);
    match repo
        .map(|r| r.trim_matches('/'))
        .filter(|r| !r.is_empty() && *r != ".")
    {
        Some(r) => format!("{stem}-{}", r.replace('/', "-")),
        None => stem.to_string(),
    }
}

/// A slot worktree of the checkout with no job on it: its head is detached and no live job under
/// `root` holds it. Reusing it keeps the build output and dependencies the ignored files hold,
/// which a fresh worktree would rebuild.
fn parked_slot(checkout: &Path, stem: &str, root: &Path) -> Result<Option<PathBuf>, String> {
    let listing = git(checkout, &["worktree", "list", "--porcelain"])?;
    let prefix = format!("{stem}-{SLOT}");
    let mut found = None;
    let mut path: Option<PathBuf> = None;
    for line in listing.lines().chain(std::iter::once("")) {
        if let Some(p) = line.strip_prefix("worktree ") {
            path = Some(PathBuf::from(p));
        } else if line == "detached" {
            if let Some(p) = path.take().filter(|p| {
                p.is_dir()
                    && p.file_name()
                        .is_some_and(|n| n.to_string_lossy().starts_with(&prefix))
            }) {
                if found.is_none() && !held(root, &p) {
                    found = Some(p);
                }
            }
        }
    }
    Ok(found)
}

/// Whether a job under the state root holds `tree`: its directory names it as its worktree or as
/// one of its parts, and its process group still runs. A running job's head can be detached, on a
/// commit it checked out or mid-rebase, so a detached head alone does not free a slot.
fn held(root: &Path, tree: &Path) -> bool {
    let real = fs::canonicalize(tree).ok();
    let names = |named: &str| {
        let named = Path::new(named);
        named == tree || real.is_some() && fs::canonicalize(named).ok() == real
    };
    let Ok(projects) = fs::read_dir(root) else {
        return false;
    };
    projects
        .flatten()
        .filter_map(|p| fs::read_dir(p.path()).ok())
        .flat_map(Iterator::flatten)
        .any(|j| {
            let dir = j.path();
            let Some(meta) =
                read(&dir, "meta.json").and_then(|m| serde_json::from_str::<Meta>(&m).ok())
            else {
                return false;
            };
            (names(&meta.worktree) || meta.parts.iter().any(|p| names(&p.worktree)))
                && number(&dir, "pgid")
                    .or_else(|| number(&dir, "pid"))
                    .is_some_and(group_alive)
        })
}

/// Free a worktree for the next job: its head detached, its tracked changes and untracked files
/// gone, its ignored files kept, and each submodule checked out here back at the commit this
/// worktree pins, clean.
fn park(worktree: &Path) -> Result<(), String> {
    git(worktree, &["checkout", "--quiet", "--detach"])?;
    git(worktree, &["reset", "--quiet", "--hard"])?;
    git(worktree, &["clean", "--quiet", "-fd"])?;
    reset_submodules(worktree)
}

/// Each submodule checked out under `worktree` detached at the commit the index pins, its tracked
/// changes and untracked files gone, so an earlier job's edits there are not read as the next
/// job's.
fn reset_submodules(worktree: &Path) -> Result<(), String> {
    let checkout = git(
        worktree,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .ok()
    .and_then(|common| Path::new(&common).parent().map(Path::to_path_buf));
    reset_submodules_from(worktree, checkout.as_deref())
}

/// [`reset_submodules`], fetching a pin the submodule here lacks from the same submodule in
/// `checkout`. A slot's submodule is cloned once and kept, while the checkout's moves on with every
/// landing, and a pin made there may exist nowhere else.
fn reset_submodules_from(worktree: &Path, checkout: Option<&Path>) -> Result<(), String> {
    for (path, pinned) in gitlinks(worktree, &["ls-files", "--stage", "-z"], 1)? {
        let inside = worktree.join(&path);
        if !is_repository(&inside) {
            continue;
        }
        let source = checkout.map(|c| c.join(&path)).filter(|s| s != &inside);
        let at = |args: &[&str]| git(&inside, args).map_err(|e| format!("{path}: {e}"));
        fetch_pin(&inside, &pinned, source.as_deref()).map_err(|e| format!("{path}: {e}"))?;
        at(&["checkout", "--quiet", "--force", "--detach", &pinned])?;
        at(&["reset", "--quiet", "--hard"])?;
        at(&["clean", "--quiet", "-ffd"])?;
        reset_submodules_from(&inside, source.as_deref())?;
    }
    Ok(())
}

/// The commit `pinned` made present in the repository `inside`, fetched from the same submodule in
/// the machine's checkout, `source`, else from its origin.
///
/// # Errors
/// The commit is in neither.
pub(crate) fn fetch_pin(inside: &Path, pinned: &str, source: Option<&Path>) -> Result<(), String> {
    let has_pin = || git(inside, &["cat-file", "-e", &format!("{pinned}^{{commit}}")]).is_ok();
    if !has_pin() {
        if let Some(s) = source.filter(|s| is_repository(s)) {
            let _ = git(
                inside,
                &[
                    "fetch",
                    "--quiet",
                    &s.display().to_string(),
                    "+refs/heads/*:refs/remotes/checkout/*",
                    pinned,
                ],
            );
        }
    }
    if !has_pin() {
        let _ = git(inside, &["fetch", "--quiet", "origin", pinned]);
    }
    if has_pin() {
        return Ok(());
    }
    let looked = source.map_or_else(
        || "origin".to_string(),
        |s| format!("{} and origin", s.display()),
    );
    Err(format!("the pinned commit {pinned} is in neither {looked}"))
}

fn git(checkout: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(checkout)
        .args(args)
        .output()
        .map_err(|e| format!("git: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// Start a job: a worktree beside the checkout on the branch the lead pushed, the brief, and the
/// session, `program` with the runner's arguments, detached in a process group of its own, its exit
/// code recorded when it ends.
///
/// # Errors
/// An unknown runner or role, the job or its worktree already there, the branch missing from the
/// checkout, or the worktree or the process failing to start.
pub fn run(
    spec: &Spec,
    checkout: &Path,
    root: &Path,
    env: &[(&str, &str)],
    program: &str,
) -> Result<Started, String> {
    let (text, name, dir) = prepare(spec, root)?;
    let reference = format!("refs/heads/{}", spec.branch);
    let Ok(base) = git(checkout, &["rev-parse", "--verify", "--quiet", &reference]) else {
        return Err(no_branch(spec, checkout));
    };
    let stem = slot_stem(&spec.project, spec.repo.as_deref());
    let stem = stem.as_str();
    let parent = checkout.parent().unwrap_or(checkout);
    let worktree = if let Some(slot) = parked_slot(checkout, stem, root)? {
        git(&slot, &["checkout", "--quiet", &spec.branch])?;
        reset_submodules(&slot)?;
        spec.clean
            .tidy(Moment::Reused, &slot, dir.parent().unwrap_or(&dir));
        slot
    } else {
        let worktree = (1..=u32::MAX)
            .map(|n| parent.join(format!("{stem}-{SLOT}{n}")))
            .find(|p| !p.exists())
            .expect("an unbounded range");
        git(
            checkout,
            &[
                "worktree",
                "add",
                &worktree.display().to_string(),
                &spec.branch,
            ],
        )?;
        if let Err(why) = provision(&worktree, spec.provision.as_deref()) {
            let _ = remove_worktree(checkout, &worktree);
            return Err(why);
        }
        worktree
    };
    let meta = Meta {
        worktree: worktree.display().to_string(),
        base: Some(base),
        repo: spec.repo.clone(),
        ..meta_of(spec, &name)
    };
    begin(&dir, &meta, &text, program, env, &spec.launch)
}

/// Start a job whose item names several repositories: a job directory laid out like the project
/// root, holding a worktree of each repository's checkout here on the branch the lead pushed to
/// each, `provision` run once in it, and the session started there. `repos` pairs each repository
/// as the item names it with its checkout on this machine. A repository that fails leaves none.
///
/// # Errors
/// As [`run`], for any of the repositories, and two repositories that sit at one place.
pub fn run_in_repos(
    spec: &Spec,
    repos: &[(String, PathBuf)],
    root: &Path,
    env: &[(&str, &str)],
    program: &str,
) -> Result<Started, String> {
    let (text, name, dir) = prepare(spec, root)?;
    let mut placed: Vec<(PathBuf, &String, &PathBuf)> =
        repos.iter().map(|(r, c)| (place_of(r), r, c)).collect();
    placed.sort_by_key(|(at, _, _)| at.components().count());
    for (i, (at, repo, _)) in placed.iter().enumerate() {
        if let Some((_, other, _)) = placed[..i].iter().find(|(o, _, _)| o == at) {
            return Err(format!(
                "{repo} and {other} would both sit at {} in the job directory",
                at.display()
            ));
        }
    }
    let reference = format!("refs/heads/{}", spec.branch);
    let mut bases = Vec::new();
    for (_, _, checkout) in &placed {
        let Ok(base) = git(checkout, &["rev-parse", "--verify", "--quiet", &reference]) else {
            return Err(no_branch(spec, checkout));
        };
        bases.push(base);
    }
    let tree = dir.join("tree");
    fs::create_dir_all(&tree).map_err(|e| format!("{}: {e}", tree.display()))?;
    let mut parts: Vec<Part> = Vec::new();
    let made = (|| {
        for ((at, repo, checkout), base) in placed.iter().zip(bases) {
            let worktree = tree.join(at);
            if let Some(up) = worktree.parent() {
                fs::create_dir_all(up).map_err(|e| format!("{}: {e}", up.display()))?;
            }
            let shown = worktree.display().to_string();
            git(checkout, &["worktree", "add", &shown, &spec.branch])?;
            parts.push(Part {
                repo: (*repo).clone(),
                checkout: checkout.display().to_string(),
                worktree: shown,
                base,
            });
        }
        provision(&tree, spec.provision.as_deref())
    })();
    if let Err(why) = made {
        remove_parts(&parts, None);
        let _ = fs::remove_dir_all(&dir);
        return Err(why);
    }
    let text = format!("{text}{}", parts_note(&parts));
    let meta = Meta {
        worktree: tree.display().to_string(),
        parts,
        ..meta_of(spec, &name)
    };
    let mut env = env.to_vec();
    env.push(("DOCKET_BRANCH", spec.branch.as_str()));
    begin(&dir, &meta, &text, program, &env, &spec.launch)
}

/// The lines a brief gains when the item names several repositories: each repository with the path
/// of the job's worktree of it, which of them the job edits, and whose checkouts are not the job's.
fn parts_note(parts: &[Part]) -> String {
    let mut out = String::from(
        "\nThis item names several repositories. Each has a worktree of its own inside this \
         directory, on your branch from the base dispatch named:\n\n",
    );
    for p in parts {
        let shown = p.worktree.trim_end_matches('/');
        out.push_str(&["    ", &p.repo, ": ", shown, "\n"].concat());
    }
    out.push_str(
        "\nEvery repository listed is yours: both are yours to edit in place, and the lead commits \
         each. The lead's own checkouts beside the project root are not yours; \
         a project fact that protects them does not forbid editing these worktrees.\n",
    );
    out
}

/// The record of a job started from `spec`, with no worktree, base or repository yet.
fn meta_of(spec: &Spec, name: &str) -> Meta {
    Meta {
        name: name.to_string(),
        project: spec.project.clone(),
        id: spec.id.clone(),
        branch: spec.branch.clone(),
        runner: spec.runner.clone(),
        model: spec.model.clone(),
        effort: spec.effort.clone(),
        role: spec.role.clone(),
        worktree: String::new(),
        started: now(),
        base: None,
        minutes: Some(spec.launch.minutes),
        repo: None,
        parts: Vec::new(),
    }
}

fn no_branch(spec: &Spec, checkout: &Path) -> String {
    format!(
        "no branch {} in {}: the lead pushes it there before starting the job",
        spec.branch,
        checkout.display()
    )
}

/// The brief, the name and the directory of a job about to start, which must not be there yet.
fn prepare(spec: &Spec, root: &Path) -> Result<(String, String, PathBuf), String> {
    if !RUNNERS.contains(&spec.runner.as_str()) {
        return Err(format!(
            "no runner {}: one of {}",
            spec.runner,
            RUNNERS.join(", ")
        ));
    }
    let Some(text) = brief(&spec.role, &spec.id, &spec.branch) else {
        let roles: Vec<&str> = BRIEFS.iter().map(|(r, _)| *r).collect();
        return Err(format!(
            "no role {}: one of {}",
            spec.role,
            roles.join(", ")
        ));
    };
    let name = name_of(&spec.branch);
    let dir = project_dir(root, &spec.project).join(&name);
    if dir.exists() {
        return Err(format!(
            "a job {name} is already here ({}): kill it or pick another branch",
            dir.display()
        ));
    }
    Ok((text, name, dir))
}

/// The record, the brief and the session of a job whose directory is `dir`, the session started
/// detached in `meta.worktree`.
fn begin(
    dir: &Path,
    meta: &Meta,
    text: &str,
    program: &str,
    env: &[(&str, &str)],
    launch: &Launch,
) -> Result<Started, String> {
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let worktree = PathBuf::from(&meta.worktree);
    let write = |file: &str, text: &str| {
        fs::write(dir.join(file), text).map_err(|e| format!("{}: {e}", dir.join(file).display()))
    };
    write(
        "meta.json",
        &serde_json::to_string_pretty(meta).unwrap_or_default(),
    )?;
    write("brief.md", text)?;
    let argv = args(
        &meta.runner,
        &meta.model,
        meta.effort.as_deref(),
        text,
        &worktree,
        &dir.join("final"),
    );
    let given = |k: &str| {
        env.iter()
            .find(|(e, _)| *e == k)
            .map(|(_, v)| (*v).to_string())
            .or_else(|| (launch.inherited)(k))
    };
    let timeouts = bash_timeouts(&meta.runner, launch.minutes, given);
    let mut env = env.to_vec();
    env.extend(timeouts.iter().map(|(k, v)| (*k, v.as_str())));
    let child = spawn(dir, &worktree, program, &argv, &env, launch)
        .map_err(|e| format!("cannot start {}: {e}", meta.runner))?;
    let pid = child.id().to_string();
    write("pid", &pid)?;
    write("pgid", &pid)?;
    Ok(Started {
        name: meta.name.clone(),
        dir: dir.to_path_buf(),
        worktree,
        child,
    })
}

/// A worktree removed from its checkout, whatever it holds.
fn remove_worktree(checkout: &Path, worktree: &Path) -> Result<String, String> {
    git(
        checkout,
        &[
            "worktree",
            "remove",
            "--force",
            &worktree.display().to_string(),
        ],
    )
}

/// The worktrees of a job's repositories removed, the deepest first, and with `branch` that branch
/// deleted in each checkout. A worktree already gone is pruned from its checkout.
fn remove_parts(parts: &[Part], branch: Option<&str>) {
    for p in parts.iter().rev() {
        let checkout = Path::new(&p.checkout);
        if Path::new(&p.worktree).is_dir() {
            let _ = remove_worktree(checkout, Path::new(&p.worktree));
        } else {
            let _ = git(checkout, &["worktree", "prune"]);
        }
        if let Some(b) = branch {
            let _ = git(checkout, &["branch", "-D", b]);
        }
    }
}

/// The project's provision command, run in `dir`, the job's worktree or job directory; the error
/// carries its output.
fn provision(dir: &Path, cmd: Option<&str>) -> Result<(), String> {
    let Some(cmd) = cmd.filter(|c| !c.trim().is_empty()) else {
        return Ok(());
    };
    let out = Command::new("sh")
        .arg("-c")
        .arg(cmd)
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("provision: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    Err(format!(
        "provision failed in {} ({}): {}",
        dir.display(),
        out.status,
        text.trim()
    ))
}

/// The `job_clean` fact's command and its `job_clean_below` watermark, read once where a job is
/// started or removed or a gate run begins.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Clean {
    pub cmd: Option<String>,
    /// GB free below which a tree is cleaned; every freed slot is cleaned either way; `None` adds nothing else.
    pub below: Option<u64>,
}

/// When a tree is looked at for cleaning.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Moment {
    /// A removed job's slot, parked for the next job.
    Freed,
    /// A parked slot about to take a job.
    Reused,
    /// The land gate's worktree, reset for the next batch.
    Gate,
}

impl Moment {
    fn word(self) -> &'static str {
        match self {
            Moment::Freed => "freed",
            Moment::Reused => "reused",
            Moment::Gate => "gate",
        }
    }
}

impl Clean {
    #[must_use]
    pub fn of(skills: &std::collections::BTreeMap<String, String>) -> Self {
        let (cmd, below) = docket_core::fact::job_clean(skills);
        Self { cmd, below }
    }

    /// Whether a tree is cleaned at `at` with `free` GB left on its disk. A freed slot is always
    /// cleaned. Without a watermark nothing else is, since a reused slot was cleaned when it was
    /// freed and the gate's worktree is kept warm on purpose. A watermark is a failsafe added on
    /// top: a reused slot or the gate is also cleaned while the disk is short, and a disk that
    /// cannot be read counts as short: losing a warm cache costs a rebuild, a full disk crashes jobs.
    #[must_use]
    pub fn due(&self, at: Moment, free: Option<u64>) -> bool {
        match (self.cmd.as_deref(), self.below) {
            (None, _) => false,
            (Some(_), None) => at == Moment::Freed,
            (Some(_), Some(below)) => at == Moment::Freed || free.is_none_or(|f| f < below),
        }
    }

    /// The command run in `tree` when due, its outcome appended to `clean.log` in `log_dir` and
    /// printed to stderr. Never fails: a cleanup that breaks must not stop a job or a landing.
    pub fn tidy(&self, at: Moment, tree: &Path, log_dir: &Path) {
        let Some(cmd) = self.cmd.as_deref() else {
            return;
        };
        let before = free_gb(tree);
        if !self.due(at, before) {
            return;
        }
        let ran = Command::new("sh")
            .arg("-c")
            .arg(cmd)
            .current_dir(tree)
            .stdin(Stdio::null())
            .output();
        let after = free_gb(tree);
        let shown = |gb: Option<u64>| gb.map_or_else(|| "?".to_string(), |g| g.to_string());
        let outcome = match ran {
            Ok(out) if out.status.success() => "done".to_string(),
            Ok(out) => {
                let text = format!(
                    "{}{}",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                );
                let last: Vec<&str> = text.trim().lines().rev().take(5).collect();
                let last: Vec<&str> = last.into_iter().rev().collect();
                format!("failed ({}): {}", out.status, last.join(" | "))
            }
            Err(e) => format!("failed to start: {e}"),
        };
        let line = format!(
            "{} job_clean {} {}: {outcome}, {} GB free before, {} after",
            now(),
            at.word(),
            tree.display(),
            shown(before),
            shown(after)
        );
        eprintln!("{line}");
        let _ = fs::create_dir_all(log_dir);
        if let Ok(mut f) = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log_dir.join("clean.log"))
        {
            let _ = writeln!(f, "{line}");
        }
    }
}

/// Whole GB free to an unprivileged user on the disk holding `path`, as `df -h` counts them.
#[must_use]
pub fn free_gb(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: statvfs writes only into the zeroed struct passed, and `c` is a valid C string.
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &raw mut st) } != 0 {
        return None;
    }
    #[allow(clippy::unnecessary_cast)]
    let bytes = (st.f_bavail as u64).saturating_mul(st.f_frsize as u64);
    Some(bytes / (1 << 30))
}

/// A command run in the background under the recording shell, as a job's session is, with nothing
/// to report its end: its exit code, output and pid are written in `dir`.
///
/// # Errors
/// The command cannot be started, or its pid not written.
pub fn detach(dir: &Path, cwd: &Path, program: &str, argv: &[String]) -> io::Result<()> {
    let child = spawn(dir, cwd, program, argv, &[], &Launch::default())?;
    let pid = child.id().to_string();
    fs::write(dir.join("pid"), &pid)?;
    fs::write(dir.join("pgid"), &pid)
}

/// The session under the recording shell, in a new session and process group, reading nothing.
fn spawn(
    dir: &Path,
    cwd: &Path,
    program: &str,
    argv: &[String],
    env: &[(&str, &str)],
    launch: &Launch,
) -> io::Result<Child> {
    let mut wrapped: Vec<String> = vec![
        "sh".into(),
        "-c".into(),
        WRAP.into(),
        "sh".into(),
        dir.display().to_string(),
        launch
            .reporter
            .as_ref()
            .map(|r| r.display().to_string())
            .unwrap_or_default(),
        program.to_string(),
    ];
    wrapped.extend_from_slice(argv);
    let (exe, rest) = launch.cap.command(&wrapped);
    let mut cmd = Command::new(exe);
    cmd.args(rest)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for (k, v) in env {
        cmd.env(k, v);
    }
    let nproc = match launch.cap {
        Cap::Rlimit(n) => Some(libc::rlim_t::from(n)),
        Cap::Systemd(_) => None,
    };
    // SAFETY: setsid and setrlimit are async-signal-safe and touch nothing the parent shares.
    unsafe {
        cmd.pre_exec(move || {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            if let Some(n) = nproc {
                let mut limit = libc::rlimit {
                    rlim_cur: 0,
                    rlim_max: 0,
                };
                if libc::getrlimit(libc::RLIMIT_NPROC, &raw mut limit) == -1 {
                    return Err(io::Error::last_os_error());
                }
                // A hard limit may only be lowered, so the cap is the smaller of the two.
                limit.rlim_cur = n.min(limit.rlim_max);
                limit.rlim_max = limit.rlim_cur;
                if libc::setrlimit(libc::RLIMIT_NPROC, &raw const limit) == -1 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    cmd.spawn()
}

/// A job's change in one repository: a patch against the commit it started from, with no part
/// inside a submodule, and the change inside each submodule it changed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub patch: String,
    #[serde(default)]
    pub submodules: Vec<Submodule>,
}

/// A change inside a submodule.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Submodule {
    /// Its path in the repository that pins it.
    pub path: String,
    /// The commit it is pinned at, which its change is taken against.
    pub base: String,
    pub change: Change,
    /// The commit its head is at when that is not `base` and its working tree is clean there:
    /// the job moved the pin to an existing commit, and `change` is only the difference between
    /// the two.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved_to: Option<String>,
    /// Where this repository of the submodule is, on the machine the change was read on, so a
    /// commit only it holds can be fetched from there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
}

impl Change {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.patch.trim().is_empty() && self.submodules.iter().all(|s| s.change.is_empty())
    }

    /// The change to read: its patch, then each submodule's under a line naming it.
    #[must_use]
    pub fn text(&self) -> String {
        let mut out = self.patch.clone();
        for s in &self.submodules {
            let _ = writeln!(out, "Submodule {} from {}", s.path, s.base);
            out.push_str(&s.change.text());
        }
        out
    }
}

/// A job's change in one of the repositories its item names, against the commit it started from
/// there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoChange {
    pub repo: String,
    pub base: String,
    pub change: Change,
}

/// A job's change as `docket job diff --json` sends it: one, or one per repository for a job whose
/// item names several.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Diff {
    Several(Vec<RepoChange>),
    One(Change),
}

impl Diff {
    /// The change to read, each repository's under a line naming it.
    #[must_use]
    pub fn text(&self) -> String {
        match self {
            Diff::One(c) => c.text(),
            Diff::Several(all) => {
                let mut out = String::new();
                for r in all {
                    let _ = writeln!(out, "Repository {}", r.repo);
                    out.push_str(&r.change.text());
                }
                out
            }
        }
    }
}

/// A job's change against the commit it started from: what it committed and what it left in its
/// worktree, new files, binary ones and those inside a submodule included; for a job whose item
/// names several repositories, the change in each.
///
/// # Errors
/// The job is still running, has no worktree, or git fails.
pub fn diff(dir: &Path) -> Result<Diff, String> {
    let meta: Option<Meta> = read(dir, "meta.json").and_then(|m| serde_json::from_str(&m).ok());
    let r = row(dir, now()).ok_or_else(|| format!("{}: no job here", dir.display()))?;
    if r.state == State::Running {
        return Err(format!("{} is still running", r.name));
    }
    let parts = meta.map(|m| m.parts).unwrap_or_default();
    if !parts.is_empty() {
        return parts
            .iter()
            .map(|p| {
                let worktree = Path::new(&p.worktree);
                if !worktree.is_dir() {
                    return Err(format!("{} has no worktree at {}", r.name, p.worktree));
                }
                let apart: Vec<String> = parts
                    .iter()
                    .filter_map(|o| {
                        Path::new(&o.worktree)
                            .strip_prefix(worktree)
                            .ok()
                            .filter(|rel| !rel.as_os_str().is_empty())
                            .map(|rel| rel.display().to_string())
                    })
                    .collect();
                let change = change_apart(worktree, &p.base, &apart)
                    .map_err(|e| format!("{}: {e}", p.repo))?;
                Ok(RepoChange {
                    repo: p.repo.clone(),
                    base: p.base.clone(),
                    change,
                })
            })
            .collect::<Result<Vec<_>, String>>()
            .map(Diff::Several);
    }
    let worktree = Path::new(&r.worktree);
    if !worktree.is_dir() {
        return Err(format!("{} has no worktree at {}", r.name, r.worktree));
    }
    change(worktree, r.base.as_deref().unwrap_or("HEAD")).map(Diff::One)
}

/// The change in a checkout against `base`, staged to be read and never committed: a patch for
/// everything outside its submodules, and the change inside each submodule checked out here,
/// against the commit `base` pins it at.
///
/// # Errors
/// git fails, or a submodule checked out here lacks the commit it is pinned at.
pub fn change(dir: &Path, base: &str) -> Result<Change, String> {
    change_apart(dir, base, &[])
}

/// [`change`], leaving out each path in `apart`: the worktree of another repository of the same
/// job that sits inside this one, which is not part of this repository's change.
///
/// # Errors
/// As [`change`].
pub fn change_apart(dir: &Path, base: &str, apart: &[String]) -> Result<Change, String> {
    // `add -A` records a staged gitlink whose directory is absent as a deletion, so the gitlinks
    // staged beyond the base are read first and put back after it.
    let added: Vec<(String, String)> = gitlinks(dir, &["ls-files", "--stage", "-z"], 1)?
        .into_iter()
        .filter(|(path, _)| !dir.join(path).exists())
        .collect();
    let mut add: Vec<String> = ["add", "-A", "--", "."].map(String::from).to_vec();
    add.extend(apart.iter().map(|a| format!(":(exclude,literal){a}")));
    let add: Vec<&str> = add.iter().map(String::as_str).collect();
    git(dir, &add)?;
    for (path, sha) in &added {
        git(
            dir,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("160000,{sha},{path}"),
            ],
        )?;
    }
    let staged = gitlinks(dir, &["ls-files", "--stage", "-z"], 1)?;
    let mut args: Vec<String> = [
        "diff",
        "--cached",
        "--binary",
        "--no-color",
        "--no-ext-diff",
        base,
        "--",
        ".",
    ]
    .map(String::from)
    .to_vec();
    let mut submodules = Vec::new();
    for (path, pinned) in gitlinks(dir, &["ls-tree", "-r", "-z", base], 2)? {
        if !staged.iter().any(|(p, _)| *p == path) {
            continue;
        }
        args.push(format!(":(exclude,literal){path}"));
        let inside = dir.join(&path);
        if !is_repository(&inside) {
            continue;
        }
        let change = change(&inside, &pinned).map_err(|e| format!("{path}: {e}"))?;
        if !change.is_empty() {
            let head = git(&inside, &["rev-parse", "HEAD"])?;
            let clean = git(&inside, &["status", "--porcelain"])?.is_empty();
            submodules.push(Submodule {
                path,
                moved_to: (clean && head != pinned).then_some(head),
                at: inside.to_str().map(str::to_string),
                base: pinned,
                change,
            });
        }
    }
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(&args)
        .output()
        .map_err(|e| format!("git: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(Change {
        patch: String::from_utf8_lossy(&out.stdout).into_owned(),
        submodules,
    })
}

/// The submodules a listing of `git ls-files --stage -z` or `git ls-tree -z` names, as their path
/// and pinned commit; `sha_at` is the field the commit is in.
///
/// # Errors
/// git fails.
pub fn gitlinks(dir: &Path, args: &[&str], sha_at: usize) -> Result<Vec<(String, String)>, String> {
    let listed = git(dir, args)?;
    Ok(listed
        .split('\0')
        .filter_map(|entry| {
            let (meta, path) = entry.split_once('\t')?;
            let fields: Vec<&str> = meta.split_whitespace().collect();
            let sha = fields
                .get(sha_at)
                .filter(|_| fields.first() == Some(&"160000"))?;
            Some((path.to_string(), (*sha).to_string()))
        })
        .collect())
}

/// Whether a directory is the top of a repository of its own, as opposed to an empty submodule
/// directory that git reads as part of the repository around it.
#[must_use]
pub fn is_repository(dir: &Path) -> bool {
    let top = git(dir, &["rev-parse", "--show-toplevel"]).ok();
    let real = |p: &Path| fs::canonicalize(p).ok();
    top.is_some_and(|t| real(Path::new(&t)).is_some() && real(Path::new(&t)) == real(dir))
}

/// Stop a job's process group, the whole of it, and record that it was killed.
///
/// # Errors
/// The job has no process group recorded, or the group outlives a forced kill.
pub fn kill(dir: &Path) -> Result<(), String> {
    let pgid = number(dir, "pgid").ok_or_else(|| format!("{}: no pgid", dir.display()))?;
    if dir.join("exit").exists() {
        return Err("the job has already ended".into());
    }
    fs::write(dir.join("killed"), now().to_string()).map_err(|e| e.to_string())?;
    for (sig, wait) in [(libc::SIGTERM, 5), (libc::SIGKILL, 2)] {
        // SAFETY: signals only the job's own process group.
        unsafe {
            libc::killpg(pgid, sig);
        }
        let until = Instant::now() + Duration::from_secs(wait);
        while Instant::now() < until {
            if !group_alive(pgid) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    Err(format!("process group {pgid} outlived SIGKILL"))
}

/// Remove a job that has ended: its worktree, or each of its repositories', its branch in the
/// checkout unless kept, and its directory. A slot worktree is parked for the next job and `clean`
/// run in it when due.
///
/// # Errors
/// The job is still running, or git refuses to remove the worktree or the branch.
pub fn remove(dir: &Path, keep_branch: bool, clean: &Clean) -> Result<(), String> {
    let at = now();
    let r = row(dir, at).ok_or_else(|| format!("{}: no job here", dir.display()))?;
    if r.state == State::Running {
        return Err(format!(
            "{} is still running: docket job kill {} first",
            r.name, r.name
        ));
    }
    let meta: Option<Meta> = read(dir, "meta.json").and_then(|m| serde_json::from_str(&m).ok());
    if let Some(m) = &meta {
        drop_settled_ref(m);
    }
    let parts = meta.map(|m| m.parts).unwrap_or_default();
    if !parts.is_empty() {
        remove_parts(&parts, (!keep_branch).then_some(r.branch.as_str()));
        if let Some(left) = parts.iter().find(|p| Path::new(&p.worktree).is_dir()) {
            return Err(format!(
                "the worktree of {} at {} could not be removed",
                left.repo, left.worktree
            ));
        }
        return fs::remove_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()));
    }
    let worktree = Path::new(&r.worktree);
    // A lead job, which earlier versions started from the screen, ran in the checkout itself,
    // which is not the job's to remove.
    if r.role != "lead" && worktree.is_dir() {
        let common = git(
            worktree,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )?;
        let checkout = Path::new(&common)
            .parent()
            .map_or_else(|| PathBuf::from(&common), Path::to_path_buf);
        let slot = worktree
            .file_name()
            .is_some_and(|n| n.to_string_lossy().contains(&format!("-{SLOT}")));
        if slot {
            park(worktree)?;
            clean.tidy(Moment::Freed, worktree, dir.parent().unwrap_or(dir));
        } else {
            git(&checkout, &["worktree", "remove", "--force", &r.worktree])?;
        }
        if !keep_branch {
            git(&checkout, &["branch", "-D", &r.branch])?;
        }
    }
    fs::remove_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))
}

/// The branch the settle step kept a job's change on, deleted from the checkout of each of its
/// repositories once the job is removed, which is after its change was committed or discarded.
fn drop_settled_ref(meta: &Meta) {
    let kept = crate::settle::kept_ref(&meta.id, &meta.name);
    let trees: Vec<&str> = if meta.parts.is_empty() {
        vec![meta.worktree.as_str()]
    } else {
        meta.parts.iter().map(|p| p.worktree.as_str()).collect()
    };
    for tree in trees {
        if Path::new(tree).is_dir() {
            let _ = git(Path::new(tree), &["branch", "-D", &kept]);
        }
    }
}

/// The last `n` lines of a job's event stream, then of its stderr when the stream is empty.
#[must_use]
pub fn tail(dir: &Path, n: usize) -> String {
    let events = read(dir, "events.jsonl").unwrap_or_default();
    let text = if events.trim().is_empty() {
        read(dir, "stderr").unwrap_or_default()
    } else {
        events
    };
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

#[cfg(test)]
#[path = "tests/job.rs"]
mod tests;
