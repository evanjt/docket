//! A project's facts: what each one means, its default, and which a lead needs before it dispatches.

use std::collections::BTreeMap;

use crate::item::Refused;
use crate::text::quoted;

/// Every fact a project carries, in the order `docket skills` prints them, with its one-line meaning.
pub const FACTS: &[(&str, &str)] = &[
    ("owner", "the owner's name, as the skills address them"),
    (
        "worktree",
        "the command that makes a worktree for item B14 on branch audit/b14-$n",
    ),
    ("merge", "the command that merges audit/b14-$n back"),
    (
        "publish",
        "the remote ref the work branch is pushed to, as \"origin/main\": a squash rewrites the work branch's landings above it into grouped commits in place, and the owner pushes the work branch there; an old \"main origin/main\" reads as its second word; unset, the project does not squash",
    ),
    (
        "work",
        "the branch builds land on, which a squash rewrites in place and the owner pushes; held on the project and set by the owner only; unset, a squash is refused",
    ),
    (
        "provision",
        "a shell command run in each job's new worktree before the job starts, such as linking node_modules; the job is refused when it fails",
    ),
    (
        "job_clean",
        "a shell command run in a job's slot worktree as soon as collect, a discard or a remove clears the job and parks the slot, before the change is queued to land, and, as a failsafe, in a reused slot or the land gate's worktree while free space is below job_clean_below, such as removing build output; a failure is logged to clean.log beside the jobs and fails nothing",
    ),
    (
        "job_clean_below",
        "GB free on the disk holding a slot below which job_clean runs; job_clean always runs on every slot a cleared job frees; unset, it never runs on a reused slot or the gate's worktree, set, it also runs on those while the disk is that short, a failsafe added to the freed-slot cleanup, so warm caches stay while space is ample",
    ),
    (
        "traps",
        "what breaks in a fresh worktree here, in a sentence or two",
    ),
    (
        "measure",
        "where a real number comes from: a key, a fixture, a stack, a device",
    ),
    (
        "hands",
        "what only the owner can do: devices, accounts, pushes, judgement calls",
    ),
    (
        "checkout",
        "the repository under the root that jobs build in, . for the root itself",
    ),
    (
        "gates",
        "the quick checks a job runs on what it changed before DONE, in words a job can follow: its types and the tests it wrote or changed, never the whole suite or style checks",
    ),
    (
        "gate",
        "the shell command docket land runs in a batch's worktree, whose exit 0 lets the batch land; unset, docket land refuses. It is the cheap blocking check that the landed tree builds and its generated files are current, the same command in a build's settle step and at landing; the whole suite and the slow guards go in canary, style checks in sweep. The worktree is kept between batches with its ignored files, so build caches stay warm; DOCKET_LAND_BASE names the head the batch was carried onto and DOCKET_LAND_PATHS the paths it changes, one per line, for a gate that scopes its lanes to them; a commit the gate makes lands with the batch. DOCKET_LAND_SUMMARY names a file the gate may write its failing blocks to; a failed build carries that file's first 300 lines, else the last land_log_lines lines of the log, and the whole log is kept under the run's directory. Before a failing build is sent back, the head is gated alone on its paths, and a head that fails is red. A build's settle step runs it in the job's worktree as well, with DOCKET_JOB_GATE=1, before the job's DONE stands",
    ),
    (
        "deploy",
        "the steps that put a plan's landed change into use on every machine, which each plan's last ticket carries out; unset, a plan ends without one",
    ),
    (
        "land_resolve",
        "a shell command docket land runs in the batch's worktree when a build's replay onto the head conflicts, with the cherry-pick in progress and DOCKET_LAND_ITEM, DOCKET_LAND_BRANCH, DOCKET_LAND_FILES and DOCKET_LAND_BASE set; exit 0 with nothing left unmerged keeps the build in the batch for the gate to judge; unset, a file whose every conflict hunk has an empty base and two sides that are each whole items (both appended at one point) is settled by keeping ours then theirs, and any other conflicting build is left out for the lead",
    ),
    (
        "land_batch",
        "the most finished builds docket land carries onto the head and gates in one run",
    ),
    (
        "land_log_lines",
        "the last lines of a failed gate's log a build carries when the gate wrote no DOCKET_LAND_SUMMARY file; default 80",
    ),
    (
        "land_bisect",
        "on splits a failed batch of builds in halves and gates them again until the build that fails is found, off sends the whole batch back for the lead to read",
    ),
    (
        "canary",
        "a shell command run on the work branch's head after each landed batch, in a worktree of its own so the gate is not slowed, with DOCKET_LAND_BASE naming the head; at most one runs and a newer head replaces a queued one. Each queued head and each run's verdict, wall time and machine are recorded on the server, and docket jobs shows the canary with its last verdict and run time, docket status with a Canary line; its whole log is kept with the gate runs', and a failure files one critical item naming the commits landed since the last passing head, another for each failure with different failing blocks, and drops them when a later head passes; builds keep batching; unset, no canary runs",
    ),
    (
        "sweep",
        "a shell command for style, lint and format checks, run on the work branch's head in the canary's worktree after a landing, when no sweep has run for sweep_every hours and no canary is running, with DOCKET_LAND_BASE naming the head; its failure never marks the head red and holds no landing, job or canary. It shows in docket jobs as sweep. One normal item, \"style sweep of WORK\", keeps the newest findings: filed on the first failure, its body replaced while it is open, filed anew after it closes, and dropped by a passing sweep while it is unclaimed. Style checks go here, never in gate, gates or canary; unset, no sweep runs",
    ),
    ("sweep_every", "the hours between sweeps; default 24"),
    (
        "suite_budget",
        "minutes a passing canary may take; a passing run over it files one normal item, \"the suite ran M min on HEAD, over its budget of N min\", with the canary's lane timings where it wrote a summary to DOCKET_LAND_SUMMARY, and files no other while that one is open, and docket status shows the median canary run time of the last seven days against the seven days ending four weeks ago; unset, no budget",
    ),
    (
        "mode",
        "what a lead does: run dispatches, drain lets running jobs finish and dispatches none, pause dispatches nothing",
    ),
    (
        "models",
        "the runner, model and effort a job or a lead runs on, by complexity and role, as \"high=claude:MODEL:high medium=codex:MODEL low=... unrated=... audit=... plan=... lead=...\"",
    ),
    (
        "machines",
        "the machines this project's jobs may run on: local for the machine the lead runs on, or machine names separated by commas as docket machines prints them; unset, any machine",
    ),
    (
        "releases",
        "the releases not yet shipped in the order they ship, the current first, read from the release rows: docket releases add, move, ship, rename, merge and rm change them. An item with no release is in the backlog. next orders by release, then priority",
    ),
    (
        "job_timeout",
        "minutes a job may run before the lead stops it and gives its ticket back",
    ),
    (
        "job_gate_tries",
        "the times a build's session is resumed when its change fails the gate on the newest head after it reports DONE, inside job_timeout; default 2",
    ),
    (
        "stale_claim",
        "minutes with no event on a claimed item before wip and the watch flag the claim",
    ),
    (
        "lead_lapse",
        "minutes a lead claim holds without a renewal before another session may take the lead over",
    ),
    (
        "stall_after",
        "minutes a free slot with a ready item, a build waiting to land with no gate run, or, while the canary fact is set, the newest landed head with no canary verdict, may sit idle before status and next print a Stall line",
    ),
    (
        "dispatch_overlap",
        "allow, the default, dispatches a ready item even while an item that is claimed or queued to land cites a file it cites; hold keeps it back until that item lands, for a project that prefers fewer conflicts to throughput",
    ),
    (
        "owner_limit",
        "the open asks and undecided questions the owner may hold at once; past it an ask is refused",
    ),
    (
        "failure_limit",
        "the failed attempts at one item before it is assigned to the owner",
    ),
    (
        "sendback_limit",
        "the builds of one item the gate sends back before it is assigned to the owner",
    ),
    (
        "sendback_grace",
        "minutes a build the gate failed stays claimed for the lead to fix its branch and docket land it again, uncounted, before it goes back and counts toward sendback_limit; docket land --back sends it back at once",
    ),
    (
        "prices",
        "money per million tokens by model, as \"model=input:output ...\", for the cost of an agent attempt",
    ),
    (
        "flow",
        "the work model the project is on, set by its migration",
    ),
];

/// Facts the old fleet loop read, gone with it: machines and the `models` fact took their place. A
/// stored value stays in the database and is no longer shown.
pub const RETIRED: &[&str] = &[
    "remote",
    "mirror_exclude",
    "remote_prepare",
    "remote_setup",
    "land",
    "slice",
    "pool",
    "pool_max",
    "model_build",
    "model_review",
    "model_plan",
    "file_cap",
    "lanes",
    "packages_live",
    "ram_floor",
    "observe_cap",
    "plan_batch",
    "jobs_per_day",
    "brake_ratio",
    "loop_host",
    "poll",
    "paused_by",
    "last_tick",
];

/// The `models` entry's model name that leaves the choice to the runner: no model flag is passed.
pub const DEFAULT_MODEL: &str = "default";

/// The built-in `models`: the `claude` runner with its default model for every complexity and role.
pub const DEFAULT_MODELS: &str = "high=claude:default medium=claude:default low=claude:default \
                                  unrated=claude:default audit=claude:default plan=claude:default \
                                  lead=claude:default";

/// The facts that describe the owner's runners and pace, not the project: each resolves from the
/// project's value, then the owner-level value held on the server, then the built-in default.
pub const AGENT_SETTINGS: &[&str] = &["models", "job_timeout", "stale_claim", "lead_lapse", "mode"];

/// The value a fact takes when neither the project nor the owner sets one.
pub const DEFAULTS: &[(&str, &str)] = &[
    ("models", DEFAULT_MODELS),
    ("owner", "the owner"),
    ("checkout", "."),
    ("mode", "run"),
    ("job_timeout", "120"),
    ("job_gate_tries", "2"),
    ("stale_claim", "120"),
    ("lead_lapse", "10"),
    ("stall_after", "15"),
    ("dispatch_overlap", "allow"),
    ("owner_limit", "20"),
    ("failure_limit", "2"),
    ("sendback_limit", "2"),
    ("sendback_grace", "30"),
    ("land_batch", "6"),
    ("sweep_every", "24"),
    ("land_log_lines", "80"),
    ("land_bisect", "on"),
];

/// Facts docket writes itself, never set by hand.
pub const WRITTEN: &[&str] = &["flow", "releases"];

/// Facts without which a lead cannot dispatch: the models its jobs run on.
pub const NEEDED: &[&str] = &["models"];

#[must_use]
pub fn meaning(key: &str) -> Option<&'static str> {
    FACTS.iter().find(|(k, _)| *k == key).map(|(_, m)| *m)
}

#[must_use]
pub fn default_of(key: &str) -> Option<&'static str> {
    DEFAULTS.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

/// Where a fact's value comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    Set(String),
    Default(&'static str),
    Unset,
}

/// A fact's value: the project's own, the default, or none.
#[must_use]
pub fn value(skills: &BTreeMap<String, String>, key: &str) -> Value {
    match skills.get(key).filter(|v| !v.is_empty()) {
        Some(v) => Value::Set(v.clone()),
        None => default_of(key).map_or(Value::Unset, Value::Default),
    }
}

/// Which level a fact's value came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layer {
    Project,
    Owner,
    Default,
}

impl Layer {
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Layer::Project => "project",
            Layer::Owner => "owner",
            Layer::Default => "default",
        }
    }
}

/// A fact's value and the level it came from: the project's, for an agent setting the owner-level
/// one, else the built-in default. `None` when no level has one.
#[must_use]
pub fn layered(
    project: &BTreeMap<String, String>,
    owner: &BTreeMap<String, String>,
    key: &str,
) -> Option<(String, Layer)> {
    let set = |m: &BTreeMap<String, String>| m.get(key).filter(|v| !v.is_empty()).cloned();
    if let Some(v) = set(project) {
        return Some((v, Layer::Project));
    }
    if AGENT_SETTINGS.contains(&key)
        && let Some(v) = set(owner)
    {
        return Some((v, Layer::Owner));
    }
    default_of(key).map(|v| (v.to_string(), Layer::Default))
}

/// The project's facts with the owner-level agent settings it does not set itself.
#[must_use]
pub fn merged(
    project: &BTreeMap<String, String>,
    owner: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut out = project.clone();
    for key in AGENT_SETTINGS {
        if let Some((v, Layer::Owner)) = layered(project, owner, key) {
            out.insert(key.to_string(), v);
        }
    }
    out
}

/// Refuses an owner-level value that is not an agent setting or that the setting cannot hold. An
/// empty value unsets it.
///
/// # Errors
/// The key is no agent setting, or the value is outside what the setting holds.
pub fn check_owner(key: &str, value: &str) -> Result<(), Refused> {
    if !AGENT_SETTINGS.contains(&key) {
        return Err(Refused(format!(
            "{key} is a project fact: --all-projects takes one of {}",
            AGENT_SETTINGS.join(", ")
        )));
    }
    check(key, value)
}

/// The value as the loop reads it, set or default.
#[must_use]
pub fn effective(skills: &BTreeMap<String, String>, key: &str) -> Option<String> {
    match value(skills, key) {
        Value::Set(v) => Some(v),
        Value::Default(v) => Some(v.to_string()),
        Value::Unset => None,
    }
}

/// Why a lead dispatches nothing, a phrase per reason; empty when the facts let it run.
#[must_use]
pub fn gaps(project: &BTreeMap<String, String>, owner: &BTreeMap<String, String>) -> Vec<String> {
    let skills = &merged(project, owner);
    let mut out = Vec::new();
    let mode = effective(skills, "mode").unwrap_or_default();
    if mode != "run" {
        out.push(format!("mode is {mode}"));
    }
    for key in NEEDED {
        if value(skills, key) == Value::Unset {
            out.push(format!("no {key}"));
        }
    }
    out
}

/// Why `docket dispatch` starts no job, when the effective `mode` is not `run`. The tool holds the
/// rule rather than the lead, so a lead dispatching from a loop of its own still stops on a drain.
#[must_use]
pub fn dispatch_refused(
    project: &BTreeMap<String, String>,
    owner: &BTreeMap<String, String>,
) -> Option<String> {
    let mode = effective(&merged(project, owner), "mode").unwrap_or_default();
    (mode != "run")
        .then(|| format!("mode is {mode}: docket dispatch starts no job until mode is run"))
}

/// The most builds one gate run takes: the `land_batch` fact, or its default.
#[must_use]
pub fn land_batch(skills: &BTreeMap<String, String>) -> usize {
    effective(skills, "land_batch")
        .and_then(|v| v.parse().ok())
        .filter(|n| *n > 0)
        .unwrap_or(6)
}

/// The minutes a build the gate failed stays claimed before it goes back: the `sendback_grace` fact.
#[must_use]
pub fn sendback_grace(skills: &BTreeMap<String, String>) -> i64 {
    effective(skills, "sendback_grace")
        .and_then(|v| v.parse().ok())
        .filter(|n| *n > 0)
        .unwrap_or(30)
}

/// The log lines a failed build carries without a gate summary: the `land_log_lines` fact.
#[must_use]
pub fn land_log_lines(skills: &BTreeMap<String, String>) -> usize {
    effective(skills, "land_log_lines")
        .and_then(|v| v.parse().ok())
        .filter(|n| *n > 0)
        .unwrap_or(80)
}

/// The times a build's session is resumed after its change fails the gate: the `job_gate_tries`
/// fact, or its default.
#[must_use]
pub fn job_gate_tries(skills: &BTreeMap<String, String>) -> u32 {
    effective(skills, "job_gate_tries")
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(2)
}

/// Whether a failed batch is split and gated again to find its failing build: the `land_bisect`
/// fact, on by default.
#[must_use]
pub fn land_bisect(skills: &BTreeMap<String, String>) -> bool {
    effective(skills, "land_bisect").is_none_or(|v| v != "off")
}

/// The `job_clean` command and its `job_clean_below` watermark in GB free; `None` for either unset.
#[must_use]
pub fn job_clean(skills: &BTreeMap<String, String>) -> (Option<String>, Option<u64>) {
    let cmd = effective(skills, "job_clean").filter(|c| !c.trim().is_empty());
    let below = effective(skills, "job_clean_below").and_then(|v| v.parse().ok());
    (cmd, below)
}

/// The facts docket reads out of a stored set, leaving out retired and unknown keys.
#[must_use]
pub fn known(skills: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    skills
        .iter()
        .filter(|(k, _)| meaning(k).is_some())
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// The values a fact may take, checked when it is set so the loop never reads a typo.
pub const CHOICES: &[(&str, &[&str])] = &[
    ("mode", &["run", "drain", "pause"]),
    ("dispatch_overlap", &["hold", "allow"]),
    ("land_bisect", &["on", "off"]),
];

/// Facts that hold a whole number above 0.
pub const COUNTS: &[&str] = &[
    "stale_claim",
    "job_timeout",
    "job_gate_tries",
    "lead_lapse",
    "stall_after",
    "owner_limit",
    "failure_limit",
    "sendback_limit",
    "sendback_grace",
    "land_batch",
    "sweep_every",
    "suite_budget",
    "land_log_lines",
    "job_clean_below",
];

/// The keys a `models` entry may name: a build's complexity, then the audit, plan and lead roles.
pub const MODEL_KEYS: &[&str] = &["high", "medium", "low", "unrated", "audit", "plan", "lead"];

/// The runners a job can run on.
pub const RUNNERS: &[&str] = crate::machine::RUNNERS;

/// What `docket skills KEY` also answers, worked out rather than set, for scripts.
pub const COMPUTED: &[(&str, &str)] = &[
    ("root", "the project's root on this host"),
    ("slug", "the project's slug"),
    (
        "src",
        "the directory holding the docket command this runs from",
    ),
];

/// Refuses a value the loop or a skill could not use. An empty value unsets the fact.
///
/// # Errors
/// The key is no fact, is written by docket, or the value is outside what the fact holds.
pub fn check(key: &str, value: &str) -> Result<(), Refused> {
    if RETIRED.contains(&key) {
        return Err(Refused(format!(
            "{key} was a fact of the old loop and is no longer read"
        )));
    }
    if meaning(key).is_none() {
        let all: Vec<&str> = FACTS.iter().map(|(k, _)| *k).collect();
        return Err(Refused(format!(
            "{key} is not a skill fact. One of: {}",
            all.join(", ")
        )));
    }
    if value.is_empty() {
        return Ok(());
    }
    if key == "releases" {
        return Err(Refused(
            "releases are rows: docket releases add, move, ship, rename, merge and rm change them"
                .to_string(),
        ));
    }
    if WRITTEN.contains(&key) {
        return Err(Refused(format!(
            "{key} is written by docket, not set by hand"
        )));
    }
    if let Some((_, allowed)) = CHOICES.iter().find(|(k, _)| *k == key)
        && !allowed.contains(&value)
    {
        return Err(Refused(format!(
            "{key} is one of {}, not {}",
            allowed.join(", "),
            quoted(value)
        )));
    }
    check_shape(key, value)
}

/// The numbers and models a fact's value must read as.
fn check_shape(key: &str, value: &str) -> Result<(), Refused> {
    if COUNTS.contains(&key) && !is_count(value) {
        return Err(Refused(format!(
            "{key} is a whole number above 0, not {}",
            quoted(value)
        )));
    }
    if key == "models" {
        models_of(value).map_err(|why| Refused(format!("models: {why}")))?;
    }
    if key == "prices" {
        prices_of(value).map_err(|why| Refused(format!("prices: {why}")))?;
    }
    if key == "work" && !is_ref_name(value) {
        return Err(Refused(format!(
            "work: {} is no ref git takes",
            quoted(value)
        )));
    }
    if key == "publish" {
        publish_of(value).map_err(|why| Refused(format!("publish: {why}")))?;
    }
    Ok(())
}

/// Where a squash's result is pushed: the `publish` fact read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Publish {
    /// The remote ref the work branch is pushed to, as `REMOTE/BRANCH`, such as `origin/main`.
    pub remote: String,
}

impl Publish {
    /// The remote's name, `origin` of `origin/main`.
    #[must_use]
    pub fn name(&self) -> &str {
        self.remote.split_once('/').map_or("", |(n, _)| n)
    }

    /// The branch on the remote, `main` of `origin/main`.
    #[must_use]
    pub fn branch(&self) -> &str {
        self.remote.split_once('/').map_or("", |(_, b)| b)
    }
}

/// The project's `publish` fact read, `None` when it is unset or does not read: the project does
/// not squash.
#[must_use]
pub fn publish(skills: &BTreeMap<String, String>) -> Option<Publish> {
    skills
        .get("publish")
        .filter(|v| !v.trim().is_empty())
        .and_then(|v| publish_of(v).ok())
}

/// The remote ref of a `publish` value, or why it does not read. The old form named a local ref
/// first; its first word is ignored.
///
/// # Errors
/// It is not one `REMOTE/BRANCH` ref, after an optional ignored word, or that is no ref git takes.
pub fn publish_of(value: &str) -> Result<Publish, String> {
    let shape = || format!("{} is not a remote ref, as 'origin/main'", quoted(value));
    let words: Vec<&str> = value.split_whitespace().collect();
    let ([remote] | [_, remote]) = words[..] else {
        return Err(shape());
    };
    if !is_ref_name(remote) {
        return Err(format!("{} is no ref git takes", quoted(remote)));
    }
    if !remote.contains('/') {
        return Err(shape());
    }
    Ok(Publish {
        remote: remote.to_string(),
    })
}

/// A branch name git takes: no part empty or starting with a dot, no `..`, `@{`, control
/// character, space or any of `~^:?*[\`, not starting with `-` or ending with `.`, and no part
/// ending in `.lock`.
fn is_ref_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && !name.ends_with('.')
        && !name.contains("..")
        && !name.contains("@{")
        && name != "@"
        && !name
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || "~^:?*[\\".contains(c))
        && name.split('/').all(|part| {
            !part.is_empty() && !part.starts_with('.') && part.strip_suffix(".lock").is_none()
        })
}

/// Digits only, and not all of them zero.
fn is_count(value: &str) -> bool {
    !value.is_empty()
        && value.bytes().all(|b| b.is_ascii_digit())
        && value.bytes().any(|b| b != b'0')
}

/// Input and output price per million tokens, by model name.
pub type Prices = BTreeMap<String, (f64, f64)>;

/// The entries of a `prices` value, or why one does not read.
///
/// # Errors
/// An entry is not `model=input:output` with two non-negative numbers.
pub fn prices_of(value: &str) -> Result<Prices, String> {
    let mut out = Prices::new();
    for entry in value.split_whitespace() {
        let shape = || format!("{} is not model=input:output", quoted(entry));
        let (model, rest) = entry.split_once('=').ok_or_else(shape)?;
        let (input, output) = rest.split_once(':').ok_or_else(shape)?;
        let price = |n: &str| {
            n.parse::<f64>()
                .ok()
                .filter(|p| p.is_finite() && *p >= 0.0)
                .ok_or_else(shape)
        };
        if model.is_empty() {
            return Err(shape());
        }
        out.insert(model.to_string(), (price(input)?, price(output)?));
    }
    Ok(out)
}

/// What a job runs on: a runner, its model, and the effort when one is named.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    pub runner: String,
    pub model: String,
    pub effort: Option<String>,
}

/// The work a job does, which picks its `models` entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Build,
    Audit,
    Plan,
    /// The session that leads a project and dispatches the rest.
    Lead,
}

/// The entries of a `models` value by key, or why one does not read.
fn models_of(value: &str) -> Result<BTreeMap<String, Model>, String> {
    let mut out = BTreeMap::new();
    for entry in value.split_whitespace() {
        let shape = || format!("{} is not key=runner:model[:effort]", quoted(entry));
        let (key, rest) = entry.split_once('=').ok_or_else(shape)?;
        let parts: Vec<&str> = rest.splitn(3, ':').collect();
        if key.is_empty() || parts.len() < 2 || parts.iter().any(|p| p.is_empty()) {
            return Err(shape());
        }
        if !MODEL_KEYS.contains(&key) {
            return Err(format!(
                "{} names {key}, not one of {}",
                quoted(entry),
                MODEL_KEYS.join(", ")
            ));
        }
        if !RUNNERS.contains(&parts[0]) {
            return Err(format!(
                "{} runs on {}, not one of {}",
                quoted(entry),
                parts[0],
                RUNNERS.join(", ")
            ));
        }
        let model = Model {
            runner: parts[0].to_string(),
            model: parts[1].to_string(),
            effort: parts.get(2).map(|e| (*e).to_string()),
        };
        if out.insert(key.to_string(), model).is_some() {
            return Err(format!("{} sets {key} a second time", quoted(entry)));
        }
    }
    Ok(out)
}

/// What a job runs on, from `models` at the project, owner or built-in level: a build by its ticket's complexity, an unrated
/// one by `unrated` then `medium`; an audit, a plan or a lead by its own entry, then `high`. `None` when no
/// entry applies or `models` does not read.
#[must_use]
pub fn model_for(
    project: &BTreeMap<String, String>,
    owner: &BTreeMap<String, String>,
    role: Role,
    complexity: Option<&str>,
) -> Option<Model> {
    model_without(project, owner, role, complexity, &[])
}

/// `model_for`, never on a runner in `unavailable`: the entry the role and complexity pick when its
/// runner is available, else, when one is picked, the first entry on an available runner, the complexities from high to
/// low and then the audit, plan and lead entries.
#[must_use]
pub fn model_without(
    project: &BTreeMap<String, String>,
    owner: &BTreeMap<String, String>,
    role: Role,
    complexity: Option<&str>,
    unavailable: &[&str],
) -> Option<Model> {
    let (models, _) = layered(project, owner, "models")?;
    let models = models_of(&models).ok()?;
    let order: &[&str] = match (role, complexity) {
        (Role::Audit, _) => &["audit", "high"],
        (Role::Plan, _) => &["plan", "high"],
        (Role::Lead, _) => &["lead", "high"],
        (Role::Build, Some(c @ ("high" | "medium" | "low"))) => &[c][..],
        (Role::Build, _) => &["unrated", "medium"],
    };
    let own = order.iter().find_map(|k| models.get(*k))?;
    if !unavailable.contains(&own.runner.as_str()) {
        return Some(own.clone());
    }
    MODEL_KEYS
        .iter()
        .filter_map(|k| models.get(*k))
        .find(|m| !unavailable.contains(&m.runner.as_str()))
        .cloned()
}

/// What an audit runs on: the `models` entry for audits, unless its runner holds the most
/// assignments under the plan, in which case the first entry on another runner that is available.
/// `runs` counts the plan's assignments by runner. `None` as for `model_without`.
#[must_use]
pub fn audit_model(
    project: &BTreeMap<String, String>,
    owner: &BTreeMap<String, String>,
    runs: &BTreeMap<String, usize>,
    unavailable: &[&str],
) -> Option<Model> {
    let own = model_without(project, owner, Role::Audit, None, unavailable)?;
    let most = runs.values().copied().max().unwrap_or(0);
    if most == 0 || runs.get(&own.runner).copied().unwrap_or(0) < most {
        return Some(own);
    }
    let (models, _) = layered(project, owner, "models")?;
    let models = models_of(&models).ok()?;
    let mut avoid: Vec<&str> = unavailable.to_vec();
    avoid.push(own.runner.as_str());
    let other = MODEL_KEYS
        .iter()
        .filter_map(|k| models.get(*k))
        .find(|m| !avoid.contains(&m.runner.as_str()));
    Some(other.cloned().unwrap_or(own))
}

/// The facts with one set or unset, as stored after the write.
#[must_use]
pub fn with(skills: &BTreeMap<String, String>, key: &str, value: &str) -> BTreeMap<String, String> {
    let mut out = skills.clone();
    if value.is_empty() {
        out.remove(key);
    } else {
        out.insert(key.to_string(), value.to_string());
    }
    out
}

#[cfg(test)]
#[path = "tests/fact.rs"]
mod tests;
