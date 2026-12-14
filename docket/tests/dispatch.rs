//! Scenario: a lead on machine alpha dispatches tickets to itself and to machine beta, each machine a
//! home of its own with its own key, checkout and job state, reached through a stand-in for ssh that
//! runs the command locally under that machine's home. The jobs run a stand-in agent that commits
//! and reports.
//! Expected behaviour: the code reaches the job's machine and comes back by git, a held ticket is
//! not dispatched twice, a failed push gives the claim back, and every machine's jobs are read.

use std::fs;
mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use common::{Server, serve};

const SEED: &str = r#"
INSERT INTO projects (slug, skills, created_at, updated_at) VALUES ('o/p',
  '{"models":"low=claude:small medium=codex:middle high=claude:large:high audit=codex:middle:high"}',
  'c', 'u');
INSERT INTO items (rid, project, key, num, title, state, body, complexity, opened_at, updated_at) VALUES
  (1, 'o/p', 'T', 1, 'Write one', 'open', '', 'low', '2026-01-01T00:00:00Z', 'u'),
  (2, 'o/p', 'T', 2, 'Write two', 'open', '', 'low', '2026-01-01T00:00:00Z', 'u'),
  (3, 'o/p', 'T', 3, 'Write three', 'open', '', 'high', '2026-01-01T00:00:00Z', 'u'),
  (4, 'o/p', 'A', 1, 'A plan', 'open', '', NULL, '2026-01-01T00:00:00Z', 'u'),
  (5, 'o/p', 'T', 4, 'Write four', 'open', '', 'medium', '2026-01-01T00:00:00Z', 'u'),
  (6, 'o/p', 'T', 5, 'Write five', 'open', '', 'medium', '2026-01-01T00:00:00Z', 'u'),
  (7, 'o/p', 'T', 6, 'Write six', 'open', '', 'medium', '2026-01-01T00:00:00Z', 'u'),
  (8, 'o/p', 'A', 2, 'A finished plan', 'open', '', NULL, '2026-01-01T00:00:00Z', 'u'),
  (9, 'o/p', 'T', 7, 'Written', 'open', '', 'low', '2026-01-01T00:00:00Z', 'u');
UPDATE items SET parent_rid = 8, state = 'done', resolution = 'abc1234' WHERE rid = 9;
INSERT INTO labels (id, project, name) VALUES (1, 'o/p', 'group:streams');
INSERT INTO item_labels (rid, label_id) VALUES (1, 1), (2, 1);
UPDATE items SET type = 'plan' WHERE key = 'A';
"#;

/// Three more projects, one with a job running on alpha.
const OTHER_PROJECTS: &str = r"
INSERT INTO projects (slug, skills, created_at, updated_at) VALUES
  ('o/q', '{}', 'c', 'u'), ('o/r', '{}', 'c', 'u'), ('o/s', '{}', 'c', 'u');
INSERT INTO items (rid, project, key, num, title, state, body, opened_at, updated_at) VALUES
  (50, 'o/q', 'T', 1, 'Sew one', 'open', '', '2026-01-01T00:00:00Z', 'u'),
  (51, 'o/r', 'T', 1, 'Sew two', 'open', '', '2026-01-01T00:00:00Z', 'u'),
  (52, 'o/s', 'T', 1, 'Sew three', 'open', '', '2026-01-01T00:00:00Z', 'u');
INSERT INTO assignments (rid, assignee, kind, started_at, branch, host, machine, job) VALUES
  (50, 'agent', 'claim', '2026-01-02T00:00:00Z', 'jobs/sew', 'h', 'alpha', 'sew-job');
";

/// The stand-in for ssh: options skipped, the host's home put in place, the command run here.
const SSH: &str = r#"#!/bin/sh
while [ "${1#-}" != "$1" ]; do shift 2; done
host=$1; shift
echo "$host $*" >> "$MACHINES/ssh.log"
home="$MACHINES/$host"
[ -f "$MACHINES/ssh.sleep" ] && sleep "$(cat "$MACHINES/ssh.sleep")"
[ -d "$home" ] || { echo "ssh: no host $host" >&2; exit 255; }
export HOME="$home" XDG_CONFIG_HOME="$home/.config" XDG_STATE_HOME="$home/.state"
export DOCKET_KEY="$(cat "$home/key")"
exec sh -c "$*"
"#;

/// The stand-in agent: one change left in its worktree, uncommitted, then its report as a Claude
/// Code result. `AGENT_DOES` is shell it runs first, `AGENT_SAYS` replaces the report, for an
/// agent that proposes no message, and `AGENT_EVENT` is one stream line it prints instead, then fails.
const AGENT: &str = r#"#!/bin/sh
eval "$AGENT_DOES"
if [ -n "$AGENT_EVENT" ]; then printf '%s\n' "$AGENT_EVENT"; exit 1; fi
echo "$DOCKET_JOB" > made-by-job
said=${AGENT_SAYS:-'NOTE wrote made-by-job\nMESSAGE Write the job marker\nDONE'}
printf '{"type":"result","result":"%s","usage":{"output_tokens":7}}\n' "$said"
"#;

/// Two machines, each a home with its key and a clone of the project bound as its root.
struct World {
    _tmp: tempfile::TempDir,
    /// What the stand-in agent reports instead of its usual note, message and DONE.
    says: String,
    /// The one stream line the stand-in agent prints, and fails, instead of reporting.
    event: String,
    /// Shell the stand-in agent runs in its worktree before its usual change.
    does: String,
    machines: PathBuf,
    bin: PathBuf,
    server: Server,
}

impl World {
    fn new() -> Self {
        Self::build(false)
    }

    /// A world whose server also holds three projects, one with a job running on alpha.
    fn with_other_projects() -> Self {
        let seed: &'static str = Box::leak(format!("{SEED}{OTHER_PROJECTS}").into_boxed_str());
        Self::build_over(false, seed)
    }

    /// A world whose project pins a submodule at `lib`, checked out in each machine's clone.
    fn with_submodule() -> Self {
        Self::build(true)
    }

    /// A world whose project root holds two sibling repositories, `kites` and `lanterns`, and no
    /// repository of its own: alpha's root is `src/p`, beta's one directory deeper, `src/deep/p`.
    fn with_siblings() -> Self {
        let w = Self::bare();
        for repo in ["kites", "lanterns"] {
            let origin = w.machines.join("origins").join(repo);
            fs::create_dir_all(&origin).unwrap();
            sh(
                &origin,
                &format!(
                    "git init -q -b main && echo {repo} > {repo}.txt && git add {repo}.txt \
                     && git -c user.name=o -c user.email=o@example.org commit -q -m 'Start {repo}'"
                ),
            );
        }
        for (name, root) in [("alpha", "src/p"), ("beta", "src/deep/p")] {
            let root = w.home(name).join(root);
            fs::create_dir_all(&root).unwrap();
            for repo in ["kites", "lanterns"] {
                let origin = w.machines.join("origins").join(repo);
                sh(&root, &format!("git clone -q {} {repo}", origin.display()));
            }
            let out = w.docket(name, &root, &["bind", "o/p"]);
            assert!(out.status.success(), "{}", text(&out));
        }
        w.set_machines();
        w
    }

    /// Two machine homes, each with its key and client file, and nothing cloned.
    fn bare() -> Self {
        Self::bare_over(SEED)
    }

    /// `bare`, the server seeded with `seed`.
    fn bare_over(seed: &'static str) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let machines = tmp.path().join("machines");
        let bin = tmp.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        script(&bin.join("ssh"), SSH);
        script(&bin.join("agent"), AGENT);
        let w = World {
            says: String::new(),
            event: String::new(),
            does: String::new(),
            machines,
            bin,
            server: serve(
                seed,
                "alpha owner key-alpha\nbeta owner key-beta\nalpha agent job-alpha\nbeta agent job-beta",
            ),
            _tmp: tmp,
        };
        for name in ["alpha", "beta"] {
            let home = w.home(name);
            fs::create_dir_all(home.join("src")).unwrap();
            fs::write(home.join("key"), format!("key-{name}")).unwrap();
            w.set_client_config(name, &format!("job_key = job-{name}\n"));
        }
        w
    }

    /// Both machines set on the server, two slots each, either runner.
    fn set_machines(&self) {
        for name in ["alpha", "beta"] {
            let out = self.lead(&[
                "machine",
                "set",
                name,
                "--ssh",
                name,
                "--slots",
                "2",
                "--runners",
                "claude,codex",
            ]);
            assert!(out.status.success(), "{}", text(&out));
        }
    }

    fn build(submodule: bool) -> Self {
        Self::build_over(submodule, SEED)
    }

    fn build_over(submodule: bool, seed: &'static str) -> Self {
        let w = Self::bare_over(seed);
        let origin = w.machines.join("origin");
        fs::create_dir_all(&origin).unwrap();
        sh(
            &origin,
            "git init -q -b main && printf 'first\\n\\n' > notes.txt && git add notes.txt \
             && git -c user.name=o -c user.email=o@example.org commit -q -m start",
        );
        if submodule {
            let lib = w.machines.join("lib");
            fs::create_dir_all(&lib).unwrap();
            sh(
                &lib,
                "git init -q -b main && echo one > lib.txt && git add lib.txt \
                 && git -c user.name=o -c user.email=o@example.org commit -q -m 'Add lib'",
            );
            sh(
                &origin,
                &format!(
                    "git -c protocol.file.allow=always submodule add -q {} lib \
                     && git -c user.name=o -c user.email=o@example.org commit -q -m 'Pin lib'",
                    lib.display()
                ),
            );
        }
        for name in ["alpha", "beta"] {
            let home = w.home(name);
            sh(
                &home.join("src"),
                &format!(
                    "git -c protocol.file.allow=always clone -q --recurse-submodules {} p",
                    origin.display()
                ),
            );
            let out = w.docket(name, &home.join("src/p"), &["bind", "o/p"]);
            assert!(out.status.success(), "{}", text(&out));
        }
        w.set_machines();
        w
    }

    /// The machine's client file, which holds the key its jobs present.
    fn set_client_config(&self, name: &str, text: &str) {
        let dir = self.home(name).join(".config/docket");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("client"), text).unwrap();
    }

    fn home(&self, name: &str) -> PathBuf {
        self.machines.join(name)
    }

    /// `docket ARGS` as a client on the machine, in a directory there.
    fn docket(&self, name: &str, cwd: &Path, args: &[&str]) -> Output {
        let home = self.home(name);
        common::docket_command()
            .args(args)
            .current_dir(cwd)
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("XDG_STATE_HOME", home.join(".state"))
            .env("DOCKET_SERVER", format!("http://{}", self.server.addr))
            .env("DOCKET_KEY", format!("key-{name}"))
            .env("DOCKET_SSH", self.bin.join("ssh"))
            .env("DOCKET_JOB_RUNNER_CLAUDE", self.bin.join("agent"))
            .env("DOCKET_JOB_RUNNER_CODEX", self.bin.join("agent"))
            .env("MACHINES", &self.machines)
            .env("AGENT_SAYS", &self.says)
            .env("AGENT_DOES", &self.does)
            .env("AGENT_EVENT", &self.event)
            .env("GIT_AUTHOR_NAME", "lead")
            .env("GIT_AUTHOR_EMAIL", "lead@example.org")
            .env("GIT_COMMITTER_NAME", "lead")
            .env("GIT_COMMITTER_EMAIL", "lead@example.org")
            .env(
                "PATH",
                format!(
                    "{}:{}",
                    Path::new(env!("CARGO_BIN_EXE_docket"))
                        .parent()
                        .unwrap()
                        .display(),
                    std::env::var("PATH").unwrap_or_default()
                ),
            )
            .env_remove("GIT_SSH_COMMAND")
            .env_remove("BASH_MAX_TIMEOUT_MS")
            .env_remove("BASH_DEFAULT_TIMEOUT_MS")
            .output()
            .unwrap()
    }

    /// `docket ARGS` as the lead, on alpha in its checkout.
    fn lead(&self, args: &[&str]) -> Output {
        self.docket("alpha", &self.home("alpha").join("src/p"), args)
    }

    fn show(&self, id: &str) -> serde_json::Value {
        let out = self.lead(&["--json", "show", id]);
        assert!(out.status.success(), "{}", text(&out));
        serde_json::from_slice(&out.stdout).unwrap()
    }
}

fn script(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn sh(cwd: &Path, line: &str) -> String {
    let out = Command::new("sh")
        .arg("-c")
        .arg(line)
        .current_dir(cwd)
        .output()
        .unwrap();
    assert!(out.status.success(), "{line}: {}", text(&out));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// A collected job leaves its worktree parked on a detached head for the next job to reuse.
fn assert_parked(machine: &Path) {
    let list = sh(machine, "git worktree list");
    assert_eq!(list.lines().count(), 2, "{list}");
    assert!(
        list.lines().nth(1).unwrap().ends_with("(detached HEAD)"),
        "{list}"
    );
}

#[test]
fn test_a_lead_dispatches_to_another_machine_and_collects_the_branch() {
    let mut w = World::new();
    w.does = "echo $BASH_MAX_TIMEOUT_MS $BASH_DEFAULT_TIMEOUT_MS > budget".into();
    let budget = w.lead(&["skills", "set", "job_timeout", "45"]);
    assert!(budget.status.success(), "{}", text(&budget));
    let out = w.lead(&["dispatch", "T1", "--on", "beta"]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(
        text(&out).contains("dispatched T1 to beta"),
        "{}",
        text(&out)
    );
    let t1 = w.show("T1");
    assert_eq!(t1["claim_on"], "beta");
    assert_eq!(t1["claim_runner"], "claude");
    let branch = t1["claim_branch"].as_str().unwrap().to_string();

    let again = w.lead(&["dispatch", "T1"]);
    assert!(!again.status.success());
    assert!(text(&again).contains("is held by"), "{}", text(&again));

    let jobs = w.lead(&["jobs", "--wait", "--every", "1"]);
    assert!(jobs.status.success(), "{}", text(&jobs));
    let listed = text(&jobs);
    assert!(
        listed.contains("beta") && listed.contains("done"),
        "{listed}"
    );

    let collected = w.lead(&["collect", "T1"]);
    assert!(collected.status.success(), "{}", text(&collected));
    assert!(
        text(&collected).contains("committed here as"),
        "{}",
        text(&collected)
    );
    let alpha = w.home("alpha").join("src/p");
    assert_eq!(
        sh(&alpha, &format!("git show {branch}:made-by-job")),
        branch.replace('/', "-")
    );
    assert_eq!(
        sh(&alpha, &format!("git log -1 --format=%s {branch}")),
        "Write the job marker"
    );
    assert_eq!(
        sh(&alpha, &format!("git show {branch}:budget")),
        "2700000 1800000",
        "one command of the job may run as long as the job_timeout fact lets the job"
    );
    let beta = w.home("beta").join("src/p");
    assert_parked(&beta);
    assert_eq!(sh(&beta, &format!("git branch --list {branch}")), "");
    assert_eq!(
        sh(&beta, "git log --all --format=%s"),
        "start",
        "nothing was committed on the job's machine"
    );
}

#[test]
fn test_an_item_runs_in_the_repository_it_names_on_each_machine() {
    let w = World::with_siblings();
    let lead_root = w.home("alpha").join("src/p");
    let kites = lead_root.join("kites");
    let edit = w.docket("alpha", &kites, &["edit", "T1", "--set", "repo=lanterns"]);
    assert!(edit.status.success(), "{}", text(&edit));
    assert_eq!(w.show("T1")["repo"], "lanterns");

    let queue = w.docket("alpha", &kites, &["--json", "next", "--repo", "lanterns"]);
    assert!(queue.status.success(), "{}", text(&queue));
    let ids: Vec<String> = serde_json::from_slice::<serde_json::Value>(&queue.stdout)
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(ids, ["T1"]);

    let out = w.docket("alpha", &kites, &["dispatch", "T1", "--on", "beta"]);
    assert!(out.status.success(), "{}", text(&out));
    let branch = w.show("T1")["claim_branch"].as_str().unwrap().to_string();
    let beta_lanterns = w.home("beta").join("src/deep/p/lanterns");
    let worktrees = sh(&beta_lanterns, "git worktree list");
    assert_eq!(worktrees.lines().count(), 2, "{worktrees}");
    assert_eq!(
        sh(
            &w.home("beta").join("src/deep/p/kites"),
            "git worktree list"
        )
        .lines()
        .count(),
        1
    );

    let _ = w.docket("alpha", &kites, &["jobs", "--wait", "--every", "1"]);
    let collected = w.docket("alpha", &kites, &["collect", "T1"]);
    assert!(collected.status.success(), "{}", text(&collected));
    let lanterns = lead_root.join("lanterns");
    assert_eq!(
        sh(&lanterns, &format!("git show {branch}:made-by-job")),
        branch.replace('/', "-")
    );
    assert_eq!(
        sh(&lanterns, &format!("git log --format=%s main..{branch}")),
        "Write the job marker"
    );
    assert_eq!(sh(&kites, &format!("git branch --list {branch}")), "");
    assert_parked(&beta_lanterns);
}

/// The stand-in agent's change in both sibling repositories of its job directory.
const EDITS_BOTH: &str = "echo flown >> kites/kites.txt && echo lit >> lanterns/lanterns.txt";

/// Give an item both sibling repositories, from the lead's root.
fn name_both(w: &World, id: &str) {
    let root = w.home("alpha").join("src/p");
    for repo in ["repo:kites", "repo:lanterns"] {
        let out = w.docket("alpha", &root, &["label", "add", id, repo]);
        assert!(out.status.success(), "{}", text(&out));
    }
}

#[test]
fn test_an_item_naming_two_repositories_runs_in_one_job_directory_and_lands_in_both() {
    let mut w = World::with_siblings();
    w.does = EDITS_BOTH.into();
    let root = w.home("alpha").join("src/p");
    name_both(&w, "T1");
    assert_eq!(
        w.show("T1")["repos"],
        serde_json::json!(["kites", "lanterns"])
    );

    let out = w.docket("alpha", &root, &["dispatch", "T1", "--on", "beta"]);
    assert!(out.status.success(), "{}", text(&out));
    let branch = w.show("T1")["claim_branch"].as_str().unwrap().to_string();
    let beta = w.home("beta").join("src/deep/p");
    for repo in ["kites", "lanterns"] {
        let listed = sh(&beta.join(repo), "git worktree list --porcelain");
        let tree = listed
            .lines()
            .filter_map(|l| l.strip_prefix("worktree "))
            .nth(1)
            .unwrap_or_else(|| panic!("{repo} has no job worktree: {listed}"))
            .to_string();
        assert!(tree.ends_with(&format!("/tree/{repo}")), "{tree}");
        assert!(
            listed.contains(&format!("branch refs/heads/{branch}")),
            "{listed}"
        );
    }

    let _ = w.docket("alpha", &root, &["jobs", "--wait", "--every", "1"]);
    let collected = w.docket("alpha", &root, &["collect", "T1"]);
    assert!(collected.status.success(), "{}", text(&collected));
    let said = text(&collected);
    for (repo, line) in [("kites", "flown"), ("lanterns", "lit")] {
        let here = root.join(repo);
        assert_eq!(
            sh(&here, &format!("git log --format=%s main..{branch}")),
            "Write the job marker"
        );
        assert_eq!(
            sh(&here, &format!("git show {branch}:{repo}.txt | tail -1")),
            line
        );
        let sha = sh(&here, &format!("git rev-parse --short {branch}"));
        assert!(said.contains(&format!("{repo}@{sha}")), "{said}");
        assert_eq!(
            sh(&beta.join(repo), "git worktree list").lines().count(),
            1,
            "the job's worktree of {repo} is gone"
        );
        assert_eq!(
            sh(&beta.join(repo), &format!("git branch --list {branch}")),
            ""
        );
    }
}

#[test]
fn test_a_collect_that_cannot_commit_in_one_repository_lands_in_neither() {
    let mut w = World::with_siblings();
    w.does = EDITS_BOTH.into();
    let root = w.home("alpha").join("src/p");
    name_both(&w, "T2");
    let out = w.docket("alpha", &root, &["dispatch", "T2", "--on", "beta"]);
    assert!(out.status.success(), "{}", text(&out));
    let branch = w.show("T2")["claim_branch"].as_str().unwrap().to_string();
    let _ = w.docket("alpha", &root, &["jobs", "--wait", "--every", "1"]);
    let kites = root.join("kites");
    let head = sh(&kites, "git rev-parse HEAD");
    let hook = root.join("lanterns/.git/hooks/pre-commit");
    script(&hook, "#!/bin/sh\necho refused here >&2\nexit 1\n");

    let refused = w.docket("alpha", &root, &["collect", "T2"]);
    assert!(!refused.status.success(), "{}", text(&refused));
    assert!(
        text(&refused).contains("refused here"),
        "{}",
        text(&refused)
    );
    assert_eq!(sh(&kites, "git rev-parse HEAD"), head);
    assert_eq!(sh(&kites, &format!("git branch --list {branch}")), "");
    assert_eq!(
        sh(
            &root.join("lanterns"),
            &format!("git branch --list {branch}")
        ),
        ""
    );
    assert_eq!(w.show("T2")["claim_branch"], branch.as_str());
    let beta = w.home("beta").join("src/deep/p");
    assert_eq!(
        sh(&beta.join("kites"), "git worktree list").lines().count(),
        2
    );

    fs::remove_file(&hook).unwrap();
    let again = w.docket("alpha", &root, &["collect", "T2"]);
    assert!(again.status.success(), "{}", text(&again));
    for repo in ["kites", "lanterns"] {
        assert_eq!(
            sh(
                &root.join(repo),
                &format!("git log --format=%s main..{branch}")
            ),
            "Write the job marker"
        );
    }
}

#[test]
fn test_a_dispatch_skips_a_machine_where_a_named_repository_does_not_resolve() {
    let mut w = World::with_siblings();
    w.does = EDITS_BOTH.into();
    let root = w.home("alpha").join("src/p");
    name_both(&w, "T1");
    fs::remove_dir_all(w.home("beta").join("src/deep/p/lanterns")).unwrap();
    let more = w.lead(&[
        "machine",
        "set",
        "beta",
        "--ssh",
        "beta",
        "--slots",
        "4",
        "--runners",
        "claude,codex",
    ]);
    assert!(more.status.success(), "{}", text(&more));

    let on_beta = w.docket("alpha", &root, &["dispatch", "T1", "--on", "beta"]);
    assert!(!on_beta.status.success(), "{}", text(&on_beta));
    assert!(text(&on_beta).contains("lanterns"), "{}", text(&on_beta));
    assert!(w.show("T1")["claim_branch"].is_null());

    let out = w.docket("alpha", &root, &["dispatch", "T1"]);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(w.show("T1")["claim_on"], "alpha");
    let branch = w.show("T1")["claim_branch"].as_str().unwrap().to_string();

    let _ = w.docket("alpha", &root, &["jobs", "--wait", "--every", "1"]);
    let collected = w.docket("alpha", &root, &["collect", "T1"]);
    assert!(collected.status.success(), "{}", text(&collected));
    for repo in ["kites", "lanterns"] {
        let here = root.join(repo);
        assert_eq!(
            sh(&here, &format!("git log --format=%s main..{branch}")),
            "Write the job marker"
        );
        assert_eq!(sh(&here, "git worktree list").lines().count(), 1);
    }
}

/// The commands sent over ssh that read a machine's jobs.
fn status_reads(w: &World) -> usize {
    fs::read_to_string(w.machines.join("ssh.log"))
        .unwrap_or_default()
        .lines()
        .filter(|l| l.contains("job status"))
        .count()
}

#[test]
fn test_jobs_reads_the_machines_at_once_and_lists_them_in_order() {
    let w = World::new();
    let out = w.lead(&["dispatch", "T1", "--on", "beta"]);
    assert!(out.status.success(), "{}", text(&out));
    let more = w.lead(&[
        "machine",
        "set",
        "gamma",
        "--ssh",
        "beta",
        "--slots",
        "2",
        "--runners",
        "claude,codex",
    ]);
    assert!(more.status.success(), "{}", text(&more));
    fs::write(w.machines.join("ssh.sleep"), "1").unwrap();

    let started = std::time::Instant::now();
    let jobs = w.lead(&["jobs"]);
    let took = started.elapsed();
    assert!(jobs.status.success(), "{}", text(&jobs));
    assert!(took.as_millis() < 1800, "two machines read in {took:?}");
    let shown = text(&jobs);
    let beta = shown.find("beta").unwrap_or_else(|| panic!("{shown}"));
    let gamma = shown.find("gamma").unwrap_or_else(|| panic!("{shown}"));
    assert!(beta < gamma, "{shown}");
}

#[test]
fn test_a_job_reports_its_end_and_jobs_wait_follows_it_without_reading_a_machine() {
    let mut w = World::new();
    w.does = "sleep 3".into();
    let out = w.lead(&["dispatch", "T1", "--on", "beta"]);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(status_reads(&w), 0, "dispatch reads no machine");

    let jobs = w.lead(&["jobs", "--wait", "--every", "1"]);
    assert!(jobs.status.success(), "{}", text(&jobs));
    assert!(text(&jobs).contains("done"), "{}", text(&jobs));
    assert_eq!(
        status_reads(&w),
        1,
        "only the table at the end reads a machine over ssh, beta, alpha being this one"
    );

    let log = w.lead(&["--json", "log", "T1"]);
    let log: serde_json::Value = serde_json::from_slice(&log.stdout).unwrap();
    let reported = log
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == "job_reported")
        .unwrap_or_else(|| panic!("{log}"));
    assert_eq!(reported["data"]["exit"], 0);
    assert!(reported["data"]["end"].is_string(), "{reported}");
    assert_eq!(reported["data"]["report"], "DONE");

    let collected = w.lead(&["collect", "T1"]);
    assert!(collected.status.success(), "{}", text(&collected));
    let log = w.lead(&["--json", "log", "T1"]);
    let log: serde_json::Value = serde_json::from_slice(&log.stdout).unwrap();
    let reports = log
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "job_reported")
        .count();
    assert_eq!(reports, 1, "collect does not write the end a second time");
}

#[test]
fn test_a_lead_runs_a_job_on_its_own_machine_by_the_models_fact() {
    let w = World::new();
    let out = w.lead(&["dispatch", "T3", "--on", "alpha"]);
    assert!(out.status.success(), "{}", text(&out));
    let t3 = w.show("T3");
    assert_eq!(t3["claim_on"], "alpha");
    assert_eq!(t3["claim_runner"], "claude");
    let branch = t3["claim_branch"].as_str().unwrap().to_string();
    let jobs = w.lead(&["jobs", "--wait", "--every", "1"]);
    assert!(text(&jobs).contains("large"), "{}", text(&jobs));
    let collected = w.lead(&["collect", "T3"]);
    assert!(collected.status.success(), "{}", text(&collected));
    let alpha = w.home("alpha").join("src/p");
    assert!(sh(&alpha, &format!("git branch --list {branch}")).contains(&branch));
    assert_eq!(
        sh(&alpha, &format!("git log -1 --format=%s {branch}")),
        "Write the job marker"
    );
    assert_parked(&alpha);
}

#[test]
fn test_a_dispatch_counts_the_running_jobs_of_every_project_in_one_request() {
    let w = World::with_other_projects();
    let one = w.lead(&["machine", "set", "alpha", "--slots", "1"]);
    assert!(one.status.success(), "{}", text(&one));
    w.server.forget();
    let out = w.lead(&["dispatch", "T2"]);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(w.show("T2")["claim_on"], "beta");
    let reads = w.server.requests();
    let count = |route: &str| reads.iter().filter(|r| r.as_str() == route).count();
    assert_eq!(count("GET /jobs/claims"), 1, "{reads:?}");
    assert_eq!(
        count("GET /wip"),
        1,
        "only the project's own claims are read: {reads:?}"
    );
    assert_eq!(count("GET /projects"), 0, "{reads:?}");
}

#[test]
fn test_a_project_confined_to_local_dispatches_on_the_leads_machine_though_another_has_more_slots()
{
    let w = World::new();
    let more = w.lead(&["machine", "set", "beta", "--slots", "6"]);
    assert!(more.status.success(), "{}", text(&more));
    let set = w.lead(&["skills", "set", "machines", "local"]);
    assert!(set.status.success(), "{}", text(&set));
    let out = w.lead(&["dispatch", "T3"]);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(w.show("T3")["claim_on"], "alpha");
}

#[test]
fn test_a_dispatch_whose_push_fails_gives_the_claim_back() {
    let w = World::new();
    let beta = w.home("beta").join("src/p");
    script(&beta.join(".git/hooks/pre-receive"), "#!/bin/sh\nexit 1\n");
    let out = w.lead(&["dispatch", "T2", "--on", "beta"]);
    assert!(!out.status.success());
    assert!(text(&out).contains("claim given back"), "{}", text(&out));
    assert!(w.show("T2")["claim_branch"].is_null());
}

#[test]
fn test_a_dispatch_to_a_machine_without_the_runner_is_refused_before_any_claim() {
    let w = World::new();
    let set = w.lead(&["machine", "set", "beta", "--runners", "codex"]);
    assert!(set.status.success(), "{}", text(&set));
    let out = w.lead(&["dispatch", "T1", "--on", "beta"]);
    assert!(!out.status.success());
    assert!(text(&out).contains("beta has no claude"), "{}", text(&out));
    assert!(w.show("T1")["claim_branch"].is_null());
}

#[test]
fn test_a_ticket_a_proposal_holds_is_refused_a_dispatch_before_any_push() {
    let seed: &'static str = Box::leak(
        format!(
            "{SEED}INSERT INTO proposals (rid, proposed_at) VALUES (4, '2026-01-01T00:00:00Z');\n\
             UPDATE items SET parent_rid = 4 WHERE rid = 5;\n"
        )
        .into_boxed_str(),
    );
    let w = World::build_over(false, seed);
    let out = w.lead(&["dispatch", "T4", "--role", "build", "--on", "beta"]);
    assert!(!out.status.success());
    assert!(
        text(&out)
            .contains("T4 is held by proposal A1, which the owner has not lodged: docket lodge A1"),
        "{}",
        text(&out)
    );
    assert!(w.show("T4")["claim_branch"].is_null());
    let beta = w.home("beta").join("src/p");
    assert_eq!(sh(&beta, "git branch --list 'lead/*'"), "");
}

#[test]
fn test_a_plan_with_nothing_under_it_is_dispatched_as_a_plan() {
    let w = World::new();
    let out = w.lead(&["dispatch", "A1", "--on", "beta"]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(text(&out).contains("plan on lead/a1-"), "{}", text(&out));
}

#[test]
fn test_a_plan_with_children_is_dispatched_as_an_audit_on_the_audit_model() {
    let w = World::new();
    let out = w.lead(&["dispatch", "A2", "--on", "beta"]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(text(&out).contains("audit on lead/a2-"), "{}", text(&out));
    let a2 = w.show("A2");
    assert_eq!(a2["claim_runner"], "codex");
    let jobs = w.lead(&["jobs", "--wait", "--every", "1"]);
    assert!(text(&jobs).contains("middle"), "{}", text(&jobs));
}

#[test]
fn test_a_discarded_job_is_cleared_and_nothing_is_committed() {
    let w = World::new();
    assert!(w.lead(&["dispatch", "T2", "--on", "beta"]).status.success());
    let branch = w.show("T2")["claim_branch"].as_str().unwrap().to_string();
    let _ = w.lead(&["jobs", "--wait", "--every", "1"]);
    let out = w.lead(&["collect", "T2", "--discard"]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(text(&out).contains("discarded"), "{}", text(&out));
    let alpha = w.home("alpha").join("src/p");
    assert_eq!(sh(&alpha, &format!("git branch --list {branch}")), "");
    let beta = w.home("beta").join("src/p");
    assert_parked(&beta);
}

#[test]
fn test_a_discarded_jobs_change_is_kept_on_a_branch_and_listed_as_stale() {
    let mut w = World::new();
    w.says = "FAILED a step was refused".into();
    assert!(w.lead(&["dispatch", "T2", "--on", "beta"]).status.success());
    let job = w.show("T2")["claim_job"].as_str().unwrap().to_string();
    let _ = w.lead(&["jobs", "--wait", "--every", "1"]);
    let out = w.lead(&["collect", "T2", "--discard"]);
    assert!(out.status.success(), "{}", text(&out));
    let kept = format!("kept/t2-{job}");
    assert!(text(&out).contains(&kept), "{}", text(&out));
    let alpha = w.home("alpha").join("src/p");
    let files = sh(&alpha, &format!("git diff --name-only HEAD {kept}"));
    assert!(!files.trim().is_empty(), "the kept commit holds the change");
    assert_parked(&w.home("beta").join("src/p"));
    let stale = w.lead(&["stale"]);
    assert!(text(&stale).contains(&kept), "{}", text(&stale));
}

#[test]
fn test_a_change_without_a_message_is_refused_and_the_job_kept() {
    let mut w = World::new();
    w.says = "NOTE wrote it\\nDONE".into();
    assert!(w.lead(&["dispatch", "T2", "--on", "beta"]).status.success());
    let _ = w.lead(&["jobs", "--wait", "--every", "1"]);
    let out = w.lead(&["collect", "T2"]);
    assert!(
        text(&out).contains("committed here as"),
        "the note serves as the message: {}",
        text(&out)
    );
    w.says = "DONE".into();
    assert!(w.lead(&["dispatch", "T1", "--on", "beta"]).status.success());
    let _ = w.lead(&["jobs", "--wait", "--every", "1"]);
    let out = w.lead(&["collect", "T1"]);
    assert!(!out.status.success());
    assert!(text(&out).contains("proposed no MESSAGE"), "{}", text(&out));
    let beta = w.home("beta").join("src/p");
    assert_eq!(
        sh(&beta, "git worktree list").lines().count(),
        2,
        "the job is kept"
    );
}

#[test]
fn test_collect_appends_a_jobs_observations_to_its_item() {
    let mut w = World::new();
    w.says = "OBSERVE the retry sleeps a fixed second\\nOBSERVE the log names no host\\nNOTE wrote it\\nMESSAGE Write the job marker\\nDONE".into();
    assert!(w.lead(&["dispatch", "T2", "--on", "beta"]).status.success());
    let _ = w.lead(&["jobs", "--wait", "--every", "1"]);
    let out = w.lead(&["collect", "T2"]);
    assert!(out.status.success(), "{}", text(&out));
    let body = w.show("T2")["body"].as_str().unwrap().to_string();
    assert!(
        body.contains("- the retry sleeps a fixed second\n- the log names no host"),
        "{body}"
    );
}

/// The stand-in agent checks the submodule out in its worktree from the machine's own clone, commits
/// one change inside it and leaves another there uncommitted.
const EDITS_LIB: &str = r#"
sha=$(git ls-tree HEAD lib | awk '{print $3}')
main=$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")
rmdir lib && git clone -q --no-checkout "$main/lib" lib && git -C lib checkout -q "$sha"
echo committed > lib/committed.txt
git -C lib add committed.txt
git -C lib -c user.name=j -c user.email=j@example.org commit -q -m 'Commit inside the job'
echo two > lib/lib.txt
"#;

#[test]
fn test_collect_commits_a_change_inside_a_submodule_in_the_leads_submodule() {
    let mut w = World::with_submodule();
    w.does = EDITS_LIB.into();
    assert!(w.lead(&["dispatch", "T1", "--on", "beta"]).status.success());
    let branch = w.show("T1")["claim_branch"].as_str().unwrap().to_string();
    let _ = w.lead(&["jobs", "--wait", "--every", "1"]);
    let alpha = w.home("alpha").join("src/p");
    let pinned = sh(&alpha.join("lib"), "git rev-parse HEAD");

    let out = w.lead(&["collect", "T1"]);
    assert!(out.status.success(), "{}", text(&out));
    let lib = alpha.join("lib");
    assert_eq!(sh(&lib, &format!("git show {branch}:lib.txt")), "two");
    assert_eq!(
        sh(&lib, &format!("git show {branch}:committed.txt")),
        "committed"
    );
    assert_eq!(
        sh(&lib, &format!("git log --format=%s {pinned}..{branch}")),
        "Write the job marker",
        "one commit in the submodule, on the commit the project pinned"
    );
    let pointer = sh(&alpha, &format!("git rev-parse {branch}:lib"));
    assert_eq!(pointer, sh(&lib, &format!("git rev-parse {branch}")));
    assert_eq!(
        sh(&alpha, &format!("git show {branch}:made-by-job")),
        branch.replace('/', "-")
    );
    assert_eq!(
        sh(&alpha, &format!("git log --format=%s main..{branch}")),
        "Write the job marker"
    );
    assert_eq!(
        sh(&lib, "git rev-parse HEAD"),
        pinned,
        "the checkout is left"
    );
    assert_eq!(sh(&lib, "git status --porcelain"), "");
    assert_eq!(
        sh(&w.machines.join("lib"), "git log --all --format=%s"),
        "Add lib",
        "nothing was pushed"
    );
    let beta = w.home("beta").join("src/p");
    assert_parked(&beta);
}

#[test]
fn test_a_change_that_cannot_be_committed_here_keeps_the_job() {
    let w = World::new();
    assert!(w.lead(&["dispatch", "T1", "--on", "beta"]).status.success());
    let branch = w.show("T1")["claim_branch"].as_str().unwrap().to_string();
    let _ = w.lead(&["jobs", "--wait", "--every", "1"]);
    let alpha = w.home("alpha").join("src/p");
    let hook = alpha.join(".git/hooks/pre-commit");
    script(&hook, "#!/bin/sh\necho refused here >&2\nexit 1\n");

    let out = w.lead(&["collect", "T1"]);
    assert!(!out.status.success(), "{}", text(&out));
    let beta = w.home("beta").join("src/p");
    assert_eq!(sh(&beta, "git worktree list").lines().count(), 2);
    assert!(text(&out).contains("refused here"), "{}", text(&out));
    assert!(text(&out).contains("kept on beta"), "{}", text(&out));
    let name = branch.replace('/', "-");
    let status = w.docket("beta", &beta, &["-p", "o/p", "job", "status", &name]);
    assert!(text(&status).contains("done"), "{}", text(&status));
    assert_eq!(w.show("T1")["claim_branch"], branch.as_str());
    assert_eq!(sh(&alpha, &format!("git branch --list {branch}")), "");

    fs::remove_file(&hook).unwrap();
    let again = w.lead(&["collect", "T1"]);
    assert!(again.status.success(), "{}", text(&again));
    assert_eq!(sh(&alpha, &format!("git show {branch}:made-by-job")), name);
    assert_parked(&beta);
}

#[test]
fn test_a_patch_ending_in_a_blank_context_line_is_committed_whole() {
    let mut w = World::new();
    w.does = "printf 'second\\n\\n' > notes.txt".into();
    assert!(w.lead(&["dispatch", "T1", "--on", "beta"]).status.success());
    let branch = w.show("T1")["claim_branch"].as_str().unwrap().to_string();
    let _ = w.lead(&["jobs", "--wait", "--every", "1"]);
    let out = w.lead(&["collect", "T1"]);
    assert!(out.status.success(), "{}", text(&out));
    let alpha = w.home("alpha").join("src/p");
    assert_eq!(
        sh(
            &alpha,
            &format!("git show {branch}:notes.txt | od -c | head -1")
        ),
        sh(&alpha, "printf 'second\\n\\n' | od -c | head -1")
    );
}

#[test]
fn test_a_second_member_of_a_group_is_refused_while_one_runs() {
    let mut w = World::new();
    w.does = "sleep 30".into();
    let first = w.lead(&["dispatch", "T1", "--on", "beta"]);
    assert!(first.status.success(), "{}", text(&first));
    let name = w.show("T1")["claim_job"].as_str().unwrap().to_string();

    let out = w.lead(&["dispatch", "T2", "--on", "beta"]);
    assert!(!out.status.success(), "{}", text(&out));
    assert!(
        text(&out).contains("streams") && text(&out).contains(&name),
        "{}",
        text(&out)
    );
    assert!(w.show("T2")["claim_branch"].is_null());

    let other = w.lead(&["dispatch", "T3", "--on", "alpha"]);
    assert!(other.status.success(), "{}", text(&other));
    let forced = w.lead(&["dispatch", "T2", "--on", "alpha", "--force"]);
    assert!(forced.status.success(), "{}", text(&forced));
    for (id, on) in [("T1", "beta"), ("T2", "alpha"), ("T3", "alpha")] {
        let job = w.show(id)["claim_job"].as_str().unwrap().to_string();
        let _ = w.docket(
            on,
            &w.home(on).join("src/p"),
            &["-p", "o/p", "job", "kill", &job],
        );
    }
}

#[test]
fn test_a_dispatch_to_a_machine_that_cannot_be_reached_says_why_and_holds_no_claim() {
    let w = World::new();
    let add = w.lead(&[
        "machine",
        "set",
        "gamma",
        "--ssh",
        "gamma",
        "--slots",
        "2",
        "--runners",
        "claude,codex",
    ]);
    assert!(add.status.success(), "{}", text(&add));
    let out = w.lead(&["dispatch", "T1", "--on", "gamma"]);
    assert!(!out.status.success());
    let said = text(&out);
    assert!(said.contains("no host gamma"), "{said}");
    assert!(w.show("T1")["claim_branch"].is_null());
}

#[test]
fn test_a_runner_that_reports_a_usage_limit_is_skipped_on_every_machine_until_its_reset() {
    let mut w = World::new();
    w.event = r#"{"type":"error","message":"weekly usage limit reached, resets 2999-10-07 18:29"}"#
        .into();
    for (id, on) in [("T4", "alpha"), ("T5", "beta")] {
        let out = w.lead(&["dispatch", id, "--on", on]);
        assert!(out.status.success(), "{}", text(&out));
        assert_eq!(w.show(id)["claim_runner"], "codex");
    }
    let jobs = w.lead(&["jobs", "--wait", "--every", "1"]);
    assert!(jobs.status.success(), "{}", text(&jobs));

    let machines = w.lead(&["machines"]);
    let listed = text(&machines);
    assert_eq!(
        listed
            .matches("codex limited until 2999-10-07T18:29:00Z")
            .count(),
        2,
        "{listed}"
    );

    let collected = w.lead(&["collect", "T4", "--discard"]);
    assert!(
        text(&collected).contains("usage limit: codex on alpha until 2999-10-07T18:29:00Z"),
        "{}",
        text(&collected)
    );

    let audit = w.lead(&["dispatch", "A1"]);
    assert!(audit.status.success(), "{}", text(&audit));
    let a1 = w.show("A1");
    assert_eq!(a1["claim_runner"], "claude");
    assert!(text(&audit).contains("claude large"), "{}", text(&audit));

    let on_alpha = w.lead(&[
        "dispatch", "T6", "--on", "alpha", "--runner", "codex", "--model", "m",
    ]);
    assert!(!on_alpha.status.success());
    assert!(
        text(&on_alpha)
            .contains("codex on alpha reported a usage limit until 2999-10-07T18:29:00Z"),
        "{}",
        text(&on_alpha)
    );
    assert!(w.show("T6")["claim_branch"].is_null());
}

#[test]
fn test_a_dispatch_with_no_runner_free_of_a_limit_is_refused_naming_the_reset() {
    let mut w = World::new();
    w.event = r#"{"type":"error","message":"usage limit reached, resets 2999-10-07 18:29"}"#.into();
    let set = w.lead(&[
        "skills",
        "set",
        "models",
        "medium=codex:middle low=codex:small",
    ]);
    assert!(set.status.success(), "{}", text(&set));
    for (id, on) in [("T4", "alpha"), ("T5", "beta")] {
        let out = w.lead(&["dispatch", id, "--on", on]);
        assert!(out.status.success(), "{}", text(&out));
    }
    w.lead(&["jobs", "--wait", "--every", "1"]);
    let out = w.lead(&["dispatch", "T6"]);
    assert!(!out.status.success());
    assert!(text(&out).contains("usage limit"), "{}", text(&out));
}

#[test]
fn test_a_final_message_that_reports_a_limit_limits_the_runner_but_a_finished_job_quoting_one_does_not()
 {
    let mut w = World::new();
    w.says = "usage limit reached, resets 2999-10-07 18:29".into();
    assert!(
        w.lead(&["dispatch", "T3", "--on", "alpha"])
            .status
            .success()
    );
    w.lead(&["jobs", "--wait", "--every", "1"]);
    let listed = text(&w.lead(&["machines"]));
    assert!(
        listed.contains("claude limited until 2999-10-07T18:29:00Z"),
        "{listed}"
    );
    assert!(w.lead(&["collect", "T3", "--discard"]).status.success());

    let w = {
        let mut w = World::new();
        w.says =
            r"NOTE the usage limit reset line was resets 2999-10-07 18:29\nMESSAGE Write it\nDONE"
                .into();
        w
    };
    assert!(
        w.lead(&["dispatch", "T3", "--on", "alpha"])
            .status
            .success()
    );
    w.lead(&["jobs", "--wait", "--every", "1"]);
    assert!(!text(&w.lead(&["machines"])).contains("limited"));
}

#[test]
fn test_a_job_is_refused_unless_its_machine_names_an_agent_key() {
    let w = World::new();
    let beta = w.home("beta").join("src/p");
    let run = |w: &World| {
        w.docket(
            "beta",
            &beta,
            &[
                "-p",
                "o/p",
                "--branch",
                "lead/t1-1",
                "job",
                "run",
                "--id",
                "T1",
                "--runner",
                "claude",
                "--model",
                "small",
                "--role",
                "build",
            ],
        )
    };
    for (config, says) in [
        ("", "job_key"),
        ("job_key = key-beta\n", "owner key"),
        ("job_key = no-such-key\n", "is refused"),
    ] {
        w.set_client_config("beta", config);
        let out = run(&w);
        assert!(!out.status.success(), "{config}: {}", text(&out));
        assert!(text(&out).contains(says), "{config}: {}", text(&out));
        assert!(
            !text(&out).contains("no branch"),
            "refused before the branch is read: {}",
            text(&out)
        );
        assert!(
            !w.home("beta").join(".state").exists()
                || fs::read_dir(w.home("beta").join(".state"))
                    .unwrap()
                    .next()
                    .is_none(),
            "nothing started"
        );
    }
}

/// The stand-in agent's change when several of its jobs land together: a file named after the job,
/// so no two conflict.
const WRITES_ITS_OWN_FILE: &str = r#"echo "$DOCKET_JOB" > "$DOCKET_JOB.txt"
printf '{"type":"result","result":"NOTE wrote its file\\nMESSAGE Write its own file\\nDONE"}\n'
exit 0"#;

/// A claim of `id` made by hand on `branch`, which holds one commit adding `file` to the lead's
/// checkout, the checkout left on main.
fn hand_branch(w: &World, id: &str, branch: &str, file: &str, line: &str) {
    let alpha = w.home("alpha").join("src/p");
    sh(
        &alpha,
        &format!(
            "git checkout -q -b {branch} main && printf '{line}\\n' > {file} && git add {file} \
             && git -c user.name=o -c user.email=o@example.org commit -q -m 'Hand {line}' \
             && git checkout -q main"
        ),
    );
    let out = w.lead(&["--branch", branch, "start", id]);
    assert!(out.status.success(), "{}", text(&out));
}

/// Polls until `done` holds for the shown item, or fails after a minute.
fn until(w: &World, id: &str, what: &str, done: impl Fn(&serde_json::Value) -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        let shown = w.show(id);
        if done(&shown) {
            return;
        }
        if std::time::Instant::now() > deadline {
            let runs = sh(
                &w.home("alpha"),
                "cat .state/docket/jobs/*/.land-*/stderr 2>/dev/null || true",
            );
            panic!("{id} never {what}: {shown}\ngate run: {runs}");
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

fn stage(shown: &serde_json::Value) -> &str {
    shown["claim_land"]["stage"].as_str().unwrap_or_default()
}

fn set_fact(w: &World, key: &str, value: &str) {
    let out = w.lead(&["skills", "set", key, value]);
    assert!(out.status.success(), "{}", text(&out));
}

#[test]
fn test_land_is_refused_until_the_gate_fact_is_set() {
    let w = World::new();
    hand_branch(&w, "T4", "hand/t4", "four.txt", "four");
    let out = w.lead(&["land", "T4"]);
    assert!(!out.status.success(), "{}", text(&out));
    assert!(
        text(&out).contains("docket skills set gate"),
        "{}",
        text(&out)
    );
    assert!(w.show("T4")["claim_land"].is_null());
}

#[test]
fn test_two_jobs_and_a_hand_branch_land_as_one_batch_of_single_commits_and_close_with_their_shas() {
    let mut w = World::new();
    w.does = WRITES_ITS_OWN_FILE.into();
    for id in ["T1", "T3"] {
        let out = w.lead(&["dispatch", id, "--on", "beta"]);
        assert!(out.status.success(), "{}", text(&out));
    }
    for id in ["T1", "T3"] {
        until(&w, id, "ended", |s| s["claim_report"] == "DONE");
    }
    hand_branch(&w, "T4", "hand/t4", "four.txt", "four");
    let branches: Vec<String> = ["T1", "T3", "T4"]
        .iter()
        .map(|id| w.show(id)["claim_branch"].as_str().unwrap().to_string())
        .collect();
    set_fact(&w, "gate", "echo gated here");
    let out = w.lead(&["land", "T1", "T3", "T4"]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(text(&out).contains("queued"), "{}", text(&out));
    for id in ["T1", "T3", "T4"] {
        until(&w, id, "closed", |s| s["state"] == "done");
    }

    let alpha = w.home("alpha").join("src/p");
    let landed = sh(&alpha, "git log --format='%H %P|%s' main");
    let lines: Vec<&str> = landed.lines().collect();
    assert_eq!(
        lines.len(),
        4,
        "three commits on start, fast-forwarded: {landed}"
    );
    for (line, below) in lines[..3].iter().zip(&lines[1..]) {
        let (shas, _) = line.split_once('|').unwrap();
        let parents: Vec<&str> = shas.split(' ').skip(1).collect();
        let parent = below.split(' ').next().unwrap();
        assert_eq!(parents, [parent], "one parent, the head: {landed}");
    }
    for ((id, branch), subject) in ["T1", "T3", "T4"].iter().zip(&branches).zip([
        "Write its own file",
        "Write its own file",
        "Hand four",
    ]) {
        let shown = w.show(id);
        let resolution = shown["resolution"].as_str().unwrap();
        let line = lines[..3]
            .iter()
            .find(|l| l.starts_with(resolution))
            .unwrap_or_else(|| panic!("{id} closed as {resolution}, no commit: {landed}"));
        let said = line.split_once('|').unwrap().1;
        assert!(said.starts_with(subject), "{id}: {said}");
        assert_eq!(sh(&alpha, &format!("git branch --list {branch}")), "");
    }
    assert_eq!(sh(&alpha, "git log --merges --format=%s main"), "");
    let trees = sh(&alpha, "git worktree list --porcelain");
    let kept = trees
        .lines()
        .filter_map(|l| l.strip_prefix("worktree "))
        .find(|t| t.ends_with("/tree"))
        .unwrap_or_else(|| panic!("the gate tree is kept for the next batch: {trees}"));
    assert_eq!(
        sh(Path::new(kept), "git status --porcelain"),
        "",
        "the kept gate tree holds nothing the batch left"
    );
    let log = w.lead(&["land", "--log"]);
    assert!(text(&log).contains("gated here"), "{}", text(&log));
}

#[test]
fn test_a_build_with_the_work_branch_merged_in_is_refused_until_rebase_carries_it_onto_the_head() {
    let mut w = World::new();
    w.does = WRITES_ITS_OWN_FILE.into();
    let out = w.lead(&["dispatch", "T1", "--on", "beta"]);
    assert!(out.status.success(), "{}", text(&out));
    until(&w, "T1", "ended", |s| s["claim_report"] == "DONE");
    let collected = w.lead(&["collect", "T1"]);
    assert!(collected.status.success(), "{}", text(&collected));
    let branch = w.show("T1")["claim_branch"].as_str().unwrap().to_string();
    let alpha = w.home("alpha").join("src/p");
    sh(
        &alpha,
        "printf 'pollen\\n' > hive.txt && git add hive.txt \
         && git -c user.name=o -c user.email=o@example.org commit -q -m 'Count the hives'",
    );
    let head = sh(&alpha, "git rev-parse main");
    sh(
        &alpha,
        &format!(
            "git checkout -q {branch} && git -c user.name=o -c user.email=o@example.org \
             merge -q --no-ff -m 'Catch up' main && git checkout -q main"
        ),
    );
    set_fact(&w, "gate", "true");

    let refused = w.lead(&["land", "T1"]);

    assert!(!refused.status.success(), "{}", text(&refused));
    assert!(
        text(&refused).contains("docket rebase T1"),
        "{}",
        text(&refused)
    );
    assert!(w.show("T1")["claim_land"].is_null());

    let rebased = w.lead(&["rebase", "T1"]);

    assert!(rebased.status.success(), "{}", text(&rebased));
    assert_eq!(
        sh(&alpha, &format!("git log -1 --format=%P {branch}")),
        head
    );
    let out = w.lead(&["land", "T1"]);
    assert!(out.status.success(), "{}", text(&out));
    until(&w, "T1", "closed", |s| s["state"] == "done");
    assert_eq!(sh(&alpha, "git rev-parse main^"), head);
    assert_eq!(sh(&alpha, "git log --merges --format=%s main"), "");
    assert_eq!(sh(&alpha, "git show main:hive.txt"), "pollen");
}

#[test]
fn test_a_build_claimed_before_a_squash_lands_as_one_commit_on_the_squashed_head() {
    let w = World::new();
    hand_branch(&w, "T4", "hand/t4", "four.txt", "four");
    hand_branch(&w, "T5", "hand/t5", "five.txt", "five");
    hand_branch(&w, "T6", "hand/t6", "six.txt", "six");
    set_fact(&w, "gate", "true");
    set_fact(&w, "work", "main");
    set_fact(&w, "publish", "origin/main");
    let out = w.lead(&["land", "T5", "T6"]);
    assert!(out.status.success(), "{}", text(&out));
    for id in ["T5", "T6"] {
        until(&w, id, "closed", |s| s["state"] == "done");
    }
    let alpha = w.home("alpha").join("src/p");
    let landed = sh(&alpha, "git rev-parse main");

    let proposed = w.lead(&["squash"]);
    assert!(proposed.status.success(), "{}", text(&proposed));
    let said = text(&proposed);
    let count: usize = said
        .lines()
        .last()
        .and_then(|l| l.split_whitespace().next())
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("{said}"));
    let file = w.home("alpha").join("messages.txt");
    fs::write(&file, "Write the numbered notes\n".repeat(count)).unwrap();
    let out = w.lead(&["squash", "--messages", &file.display().to_string()]);
    assert!(out.status.success(), "{}", text(&out));
    let squashed = sh(&alpha, "git rev-parse main");
    assert_ne!(squashed, landed);
    let beta = w.home("beta").join("src/p");
    assert_eq!(
        sh(&beta, "git rev-parse refs/docket/head/main"),
        squashed,
        "the squashed head is shared with the other machine"
    );
    assert_eq!(
        sh(&alpha, &format!("git rev-parse {squashed}^{{tree}}")),
        sh(&alpha, &format!("git rev-parse {landed}^{{tree}}"))
    );
    assert_eq!(
        sh(&alpha, "git rev-list --count origin/main..main"),
        count.to_string()
    );
    let closed_on = w.show("T5")["resolution"].as_str().unwrap().to_string();
    assert!(
        sh(&alpha, "git rev-list origin/main..main")
            .lines()
            .any(|c| c.starts_with(&closed_on)),
        "T5 close sha is on a squashed commit: {closed_on}"
    );

    let out = w.lead(&["land", "T4"]);
    assert!(out.status.success(), "{}", text(&out));
    until(&w, "T4", "closed", |s| s["state"] == "done");
    assert_eq!(sh(&alpha, "git rev-parse main^"), squashed);
    assert_eq!(sh(&alpha, "git log --merges --format=%s main"), "");
    assert_eq!(sh(&alpha, "git show main:four.txt"), "four");
}

#[test]
fn test_land_run_from_a_builds_own_worktree_lands_on_the_work_branch() {
    let w = World::new();
    hand_branch(&w, "T4", "hand/t4", "four.txt", "four");
    set_fact(&w, "gate", "true");
    set_fact(&w, "work", "main");
    let alpha = w.home("alpha").join("src/p");
    let tree = w.home("alpha").join("built");
    sh(
        &alpha,
        &format!("git worktree add -q {} hand/t4", tree.display()),
    );
    let before = sh(&alpha, "git rev-parse main");

    let out = w.docket("alpha", &tree, &["land", "T4"]);
    let landed = out.status.success();
    if landed {
        until(&w, "T4", "closed", |s| s["state"] == "done");
    }
    let after = sh(&alpha, "git rev-parse main");
    let held = sh(&alpha, "git show main:four.txt 2>/dev/null || true");
    assert!(
        (landed && after != before && held == "four")
            || (!landed && w.show("T4")["state"] != "done"),
        "landed {landed}: main {before} -> {after}\n{}",
        text(&out)
    );
    assert!(
        landed || text(&out).contains("project checkout"),
        "{}",
        text(&out)
    );
}

#[test]
fn test_a_failed_gate_keeps_its_batch_out_and_a_later_build_lands_in_the_next() {
    let w = World::new();
    hand_branch(&w, "T4", "hand/t4", "four.txt", "four");
    hand_branch(&w, "T5", "hand/t5", "five.txt", "five");
    set_fact(&w, "land_bisect", "off");
    set_fact(
        &w,
        "gate",
        "if [ -e four.txt ]; then echo broken here; exit 1; fi",
    );
    let out = w.lead(&["land", "T4", "T5"]);
    assert!(out.status.success(), "{}", text(&out));
    for id in ["T4", "T5"] {
        until(&w, id, "failed its gate", |s| stage(s) == "gate_failed");
    }
    let alpha = w.home("alpha").join("src/p");
    assert_eq!(sh(&alpha, "git log --format=%s main"), "start");
    let t4 = w.show("T4");
    assert_eq!(t4["state"], "open");
    assert!(
        t4["claim_land"]["note"]
            .as_str()
            .unwrap_or_default()
            .contains("broken here"),
        "{t4}"
    );
    assert_eq!(
        t4["claim_land"]["batch"],
        w.show("T5")["claim_land"]["batch"]
    );

    set_fact(&w, "gate", "true");
    hand_branch(&w, "T6", "hand/t6", "six.txt", "six");
    let out = w.lead(&["land", "T6"]);
    assert!(out.status.success(), "{}", text(&out));
    until(&w, "T6", "closed", |s| s["state"] == "done");
    for id in ["T4", "T5"] {
        assert_eq!(stage(&w.show(id)), "gate_failed");
    }

    let back = w.lead(&["land", "--back", "T4", "breaks the build"]);
    assert!(back.status.success(), "{}", text(&back));
    until(&w, "T5", "closed", |s| s["state"] == "done");
    let t4 = w.show("T4");
    assert_eq!(t4["state"], "open");
    assert!(t4["claim_branch"].is_null(), "{t4}");
    let subjects = sh(&alpha, "git log --format=%s main");
    assert!(!subjects.contains("Hand four"), "{subjects}");
    assert!(subjects.contains("Hand five"), "{subjects}");
}

#[test]
fn test_a_build_finished_while_a_gate_run_is_going_is_gated_in_the_same_run() {
    let mut w = World::new();
    w.does = WRITES_ITS_OWN_FILE.into();
    hand_branch(&w, "T4", "hand/t4", "four.txt", "four");
    set_fact(&w, "gate", "if [ -e four.txt ]; then sleep 6; fi");
    let out = w.lead(&["land", "T4"]);
    assert!(out.status.success(), "{}", text(&out));
    until(&w, "T4", "gating", |s| stage(s) == "gating");
    let out = w.lead(&["dispatch", "T1", "--on", "beta"]);
    assert!(out.status.success(), "{}", text(&out));
    until(&w, "T1", "ended", |s| s["claim_report"] == "DONE");
    until(&w, "T4", "closed", |s| s["state"] == "done");
    until(&w, "T1", "closed", |s| s["state"] == "done");
}

#[test]
fn test_a_failed_gate_keeps_every_runs_whole_log_and_sends_back_its_summary() {
    let w = World::new();
    hand_branch(&w, "T4", "hand/t4", "four.txt", "four");
    hand_branch(&w, "T5", "hand/t5", "five.txt", "five");
    set_fact(&w, "land_bisect", "off");
    set_fact(
        &w,
        "gate",
        "[ \"$(git rev-parse HEAD)\" = \"$DOCKET_LAND_BASE\" ] && exit 0; \
         echo run $$; i=1; while [ $i -le 500 ]; do echo \"out $i\"; i=$((i+1)); done; \
         echo 'FAIL the widget block' > \"$DOCKET_LAND_SUMMARY\"; false",
    );
    let out = w.lead(&["land", "T4"]);
    assert!(out.status.success(), "{}", text(&out));
    until(&w, "T4", "failed its gate", |s| stage(s) == "gate_failed");
    let note = w.show("T4")["claim_land"]["note"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(note.contains("FAIL the widget block"), "{note}");
    assert!(note.contains("/logs/") && note.contains(".log"), "{note}");
    assert!(!note.contains("out 500"), "{note}");

    let out = w.lead(&["land", "T5"]);
    assert!(out.status.success(), "{}", text(&out));
    until(&w, "T5", "failed its gate", |s| stage(s) == "gate_failed");
    let first = w.lead(&["land", "--log", "T4"]);
    let second = w.lead(&["land", "--log", "T5"]);
    assert!(text(&first).contains("out 1\n"), "{}", text(&first));
    assert_eq!(text(&first).lines().count(), 501, "{}", text(&first));
    assert_ne!(text(&first), text(&second));
}

#[test]
fn test_a_branch_that_conflicts_with_its_batch_is_left_out_naming_its_files() {
    let w = World::new();
    hand_branch(&w, "T4", "hand/t4", "notes.txt", "four");
    hand_branch(&w, "T5", "hand/t5", "notes.txt", "five");
    set_fact(&w, "gate", "true");
    let out = w.lead(&["land", "T4", "T5"]);
    assert!(out.status.success(), "{}", text(&out));
    until(&w, "T4", "closed", |s| s["state"] == "done");
    until(&w, "T5", "conflicted", |s| stage(s) == "conflict");
    let t5 = w.show("T5");
    assert_eq!(t5["claim_land"]["note"], "notes.txt", "{t5}");
    assert_eq!(t5["claim_branch"], "hand/t5");
    let alpha = w.home("alpha").join("src/p");
    assert_eq!(sh(&alpha, "git show main:notes.txt"), "four");
    assert_eq!(
        sh(&alpha, "git branch --list hand/t5"),
        "hand/t5",
        "the lead keeps the conflicting branch"
    );
}

#[test]
fn test_a_failed_batch_is_split_until_the_failing_build_goes_back_and_the_rest_land() {
    let w = World::new();
    let counter = w.machines.join("gate-runs");
    hand_branch(&w, "T1", "hand/t1", "one.txt", "one");
    hand_branch(&w, "T3", "hand/t3", "three.txt", "three");
    hand_branch(&w, "T4", "hand/t4", "marker", "four");
    hand_branch(&w, "T5", "hand/t5", "five.txt", "five");
    set_fact(
        &w,
        "gate",
        &format!(
            "if [ \"$(git rev-parse HEAD)\" = \"$DOCKET_LAND_BASE\" ]; then echo head; else echo run; fi >> {} \
             && test ! -e marker",
            counter.display()
        ),
    );
    let out = w.lead(&["land", "T1", "T3", "T4", "T5"]);
    assert!(out.status.success(), "{}", text(&out));
    for id in ["T1", "T3", "T5"] {
        until(&w, id, "closed", |s| s["state"] == "done");
    }
    until(&w, "T4", "failed its gate", |s| stage(s) == "gate_failed");
    let t4 = w.show("T4");
    assert_eq!(t4["state"], "open");
    assert_eq!(t4["claim_branch"], "hand/t4", "the claim stays: {t4}");
    let alpha = w.home("alpha").join("src/p");
    let subjects = sh(&alpha, "git log --format=%s main");
    assert!(!subjects.contains("Hand four"), "{subjects}");
    for kept in ["Hand one", "Hand three", "Hand five"] {
        assert!(subjects.contains(kept), "{subjects}");
    }
    let gated = fs::read_to_string(&counter).unwrap();
    let runs = gated.lines().filter(|l| *l == "run").count();
    assert!(
        runs <= 4,
        "the batch's gate run and at most three more: {gated}"
    );
    assert_eq!(
        gated.lines().filter(|l| *l == "head").count(),
        2,
        "the head gated alone on the batch's paths, then on the lone build's: {gated}"
    );
    let events = text(&w.lead(&["log", "T4"]));
    assert!(events.contains("gating"), "{events}");
}

#[test]
fn test_a_build_failing_the_gate_is_fixed_on_its_branch_and_queued_again_uncounted() {
    let w = World::new();
    hand_branch(&w, "T4", "hand/t4", "marker", "four");
    set_fact(&w, "gate", "test ! -e marker");
    let out = w.lead(&["land", "T4"]);
    assert!(out.status.success(), "{}", text(&out));
    until(&w, "T4", "failed its gate", |s| stage(s) == "gate_failed");
    assert_eq!(w.show("T4")["claim_branch"], "hand/t4");

    let alpha = w.home("alpha").join("src/p");
    sh(
        &alpha,
        "git checkout -q hand/t4 && git rm -q marker && echo kept > kept.txt && git add kept.txt \
         && git -c user.name=o -c user.email=o@example.org commit -q -m 'Drop marker' \
         && git checkout -q main",
    );
    let out = w.lead(&["land", "T4"]);
    assert!(out.status.success(), "{}", text(&out));
    until(&w, "T4", "closed", |s| s["state"] == "done");
    let events = text(&w.lead(&["log", "T4"]));
    assert!(!events.contains("released"), "{events}");
}

#[test]
fn test_a_gate_run_whose_close_is_refused_leaves_no_build_gating() {
    let w = World::new();
    let alpha = w.home("alpha").join("src/p");
    hand_branch(&w, "T4", "hand/t4", "four.txt", "four");
    hand_branch(&w, "T5", "hand/t5", "five.txt", "five");
    set_fact(
        &w,
        "gate",
        &format!(
            "cd {} && docket --branch hand/t4 close T4 elsewhere; true",
            alpha.display()
        ),
    );
    let out = w.lead(&["land", "T4", "T5"]);
    assert!(out.status.success(), "{}", text(&out));
    until(&w, "T4", "closed", |s| s["state"] == "done");
    let exit = || {
        sh(
            &w.home("alpha"),
            "cat .state/docket/jobs/*/.land-*/exit 2>/dev/null || true",
        )
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while exit().is_empty() {
        assert!(
            std::time::Instant::now() < deadline,
            "the gate run never ended"
        );
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    assert_eq!(stage(&w.show("T5")), "queued");
}

#[test]
fn test_a_commit_the_gate_makes_lands_with_its_batch_and_the_gate_reads_its_base() {
    let w = World::new();
    let alpha = w.home("alpha").join("src/p");
    let start = sh(&alpha, "git rev-parse main");
    let seen = w.machines.join("base");
    hand_branch(&w, "T4", "hand/t4", "four.txt", "four");
    set_fact(
        &w,
        "gate",
        &format!(
            "printf %s \"$DOCKET_LAND_BASE\" > {} && echo fixed > generated.txt && git add generated.txt \
             && git -c user.name=g -c user.email=g@example.org commit -q -m 'Regenerate over the batch'",
            seen.display()
        ),
    );
    let out = w.lead(&["land", "T4"]);
    assert!(out.status.success(), "{}", text(&out));
    until(&w, "T4", "closed", |s| s["state"] == "done");
    assert_eq!(fs::read_to_string(&seen).unwrap(), start);
    assert_eq!(
        sh(&alpha, "git log -1 --format=%s main"),
        "Regenerate over the batch"
    );
    assert_eq!(sh(&alpha, "git show main:generated.txt"), "fixed");
    let landed = sh(&alpha, "git rev-parse --short main^");
    assert_eq!(w.show("T4")["resolution"], landed.as_str());
}

#[test]
fn test_the_gate_tree_keeps_its_ignored_files_from_one_batch_to_the_next_and_nothing_else() {
    let w = World::new();
    let alpha = w.home("alpha").join("src/p");
    sh(
        &alpha,
        "printf '.warm\\n' > .gitignore && git add .gitignore \
         && git -c user.name=o -c user.email=o@example.org commit -q -m 'Ignore the cache'",
    );
    let runs = w.machines.join("gate-runs");
    hand_branch(&w, "T4", "hand/t4", "four.txt", "four");
    hand_branch(&w, "T5", "hand/t5", "five.txt", "five");
    set_fact(
        &w,
        "gate",
        &format!(
            "test ! -e stray.txt && {{ if [ -e .warm ]; then echo warm; else echo cold; fi >> {}; }} \
             && touch .warm stray.txt",
            runs.display()
        ),
    );
    let out = w.lead(&["land", "T4"]);
    assert!(out.status.success(), "{}", text(&out));
    until(&w, "T4", "closed", |s| s["state"] == "done");
    let out = w.lead(&["land", "T5"]);
    assert!(out.status.success(), "{}", text(&out));
    until(&w, "T5", "closed", |s| s["state"] == "done");
    assert_eq!(fs::read_to_string(&runs).unwrap(), "cold\nwarm\n");
}

#[test]
fn test_a_conflict_the_resolve_command_settles_lands_in_the_batch() {
    let w = World::new();
    let files = w.machines.join("files");
    hand_branch(&w, "T4", "hand/t4", "notes.txt", "four");
    hand_branch(&w, "T5", "hand/t5", "notes.txt", "five");
    set_fact(&w, "gate", "true");
    set_fact(
        &w,
        "land_resolve",
        &format!(
            "printf %s \"$DOCKET_LAND_FILES\" > {} && printf 'both\\n' > notes.txt && git add notes.txt",
            files.display()
        ),
    );
    let out = w.lead(&["land", "T4", "T5"]);
    assert!(out.status.success(), "{}", text(&out));
    for id in ["T4", "T5"] {
        until(&w, id, "closed", |s| s["state"] == "done");
    }
    let alpha = w.home("alpha").join("src/p");
    assert_eq!(sh(&alpha, "git show main:notes.txt"), "both");
    assert_eq!(fs::read_to_string(&files).unwrap(), "notes.txt");
    assert_eq!(sh(&alpha, "git log --merges --format=%s main"), "");
    let subjects = sh(&alpha, "git log --format=%s main");
    assert!(subjects.lines().any(|s| s == "Hand four"), "{subjects}");
    assert!(subjects.lines().any(|s| s == "Hand five"), "{subjects}");
}

#[test]
fn test_a_conflict_the_resolve_command_leaves_unmerged_is_left_out_and_the_tree_reset() {
    let w = World::new();
    let tried = w.machines.join("tried");
    hand_branch(&w, "T4", "hand/t4", "notes.txt", "four");
    hand_branch(&w, "T5", "hand/t5", "notes.txt", "five");
    set_fact(&w, "gate", "true");
    set_fact(
        &w,
        "land_resolve",
        &format!("echo tried >> {}", tried.display()),
    );
    let out = w.lead(&["land", "T4", "T5"]);
    assert!(out.status.success(), "{}", text(&out));
    until(&w, "T4", "closed", |s| s["state"] == "done");
    until(&w, "T5", "conflicted", |s| stage(s) == "conflict");
    assert_eq!(fs::read_to_string(&tried).unwrap(), "tried\n");
    let alpha = w.home("alpha").join("src/p");
    assert_eq!(sh(&alpha, "git show main:notes.txt"), "four");
    assert_eq!(w.show("T5")["claim_land"]["note"], "notes.txt");
}

#[test]
fn test_two_builds_appending_whole_items_to_one_file_both_land_with_no_resolve_fact() {
    let w = World::new();
    let alpha = w.home("alpha").join("src/p");
    sh(
        &alpha,
        "printf 'fn a() {}\\n' > lib.rs && git add lib.rs \
         && git -c user.name=o -c user.email=o@example.org commit -q -m 'Add lib'",
    );
    for (id, name) in [("T4", "b"), ("T5", "c")] {
        sh(
            &alpha,
            &format!(
                "git checkout -q -b hand/{name} main && printf 'fn {name}() {{}}\\n' >> lib.rs \
                 && git -c user.name=o -c user.email=o@example.org commit -qam 'Hand {name}' \
                 && git checkout -q main"
            ),
        );
        let out = w.lead(&["--branch", &format!("hand/{name}"), "start", id]);
        assert!(out.status.success(), "{}", text(&out));
    }
    set_fact(&w, "gate", "true");
    let out = w.lead(&["land", "T4", "T5"]);
    assert!(out.status.success(), "{}", text(&out));
    for id in ["T4", "T5"] {
        until(&w, id, "closed", |s| s["state"] == "done");
    }
    assert_eq!(
        sh(&alpha, "git show main:lib.rs"),
        "fn a() {}\nfn b() {}\nfn c() {}"
    );
}

#[test]
fn test_a_merge_hook_in_the_repository_does_not_run_on_the_gate_trees_merges() {
    let w = World::new();
    let alpha = w.home("alpha").join("src/p");
    sh(
        &alpha,
        "mkdir -p .git/hooks && printf '#!/bin/sh\\nexit 1\\n' > .git/hooks/pre-merge-commit \
         && chmod +x .git/hooks/pre-merge-commit",
    );
    hand_branch(&w, "T4", "hand/t4", "four.txt", "four");
    set_fact(&w, "gate", "true");
    let out = w.lead(&["land", "T4"]);
    assert!(out.status.success(), "{}", text(&out));
    until(&w, "T4", "closed", |s| s["state"] == "done");
}

fn cite(w: &World, id: &str, file: &str) {
    let out = w.lead(&["edit", id, "--append", &format!("Touches `{file}`.")]);
    assert!(out.status.success(), "{}", text(&out));
}

fn kill_job_of(w: &World, id: &str, on: &str) {
    let job = w.show(id)["claim_job"].as_str().unwrap().to_string();
    let _ = w.docket(
        on,
        &w.home(on).join("src/p"),
        &["-p", "o/p", "job", "kill", &job],
    );
}

#[test]
fn test_an_item_citing_a_file_a_claimed_item_cites_is_held_until_forced() {
    let mut w = World::new();
    w.does = "sleep 30".into();
    cite(&w, "T4", "lib/shared.rs");
    cite(&w, "T5", "lib/shared.rs");
    cite(&w, "T6", "lib/other.rs");
    set_fact(&w, "dispatch_overlap", "hold");
    let first = w.lead(&["dispatch", "T4", "--on", "beta"]);
    assert!(first.status.success(), "{}", text(&first));

    let next = text(&w.lead(&["next", "--role", "work"]));
    assert!(
        next.contains("is waiting on T4") && next.contains("lib/shared.rs"),
        "{next}"
    );
    let refused = w.lead(&["dispatch", "T5", "--on", "beta"]);
    assert!(!refused.status.success(), "{}", text(&refused));
    assert!(
        text(&refused).contains("is waiting on T4") && text(&refused).contains("lib/shared.rs"),
        "{}",
        text(&refused)
    );
    assert!(w.show("T5")["claim_branch"].is_null());

    let disjoint = w.lead(&["dispatch", "T6", "--on", "alpha"]);
    assert!(disjoint.status.success(), "{}", text(&disjoint));
    let forced = w.lead(&["dispatch", "T5", "--on", "alpha", "--force"]);
    assert!(forced.status.success(), "{}", text(&forced));
    kill_job_of(&w, "T4", "beta");
    kill_job_of(&w, "T5", "alpha");
    kill_job_of(&w, "T6", "alpha");
}

#[test]
fn test_an_overlapping_item_dispatches_with_the_dispatch_overlap_fact_unset() {
    let mut w = World::new();
    w.does = "sleep 30".into();
    cite(&w, "T4", "lib/shared.rs");
    cite(&w, "T5", "lib/shared.rs");
    let first = w.lead(&["dispatch", "T4", "--on", "beta"]);
    assert!(first.status.success(), "{}", text(&first));
    let second = w.lead(&["dispatch", "T5", "--on", "alpha"]);
    assert!(second.status.success(), "{}", text(&second));
    kill_job_of(&w, "T4", "beta");
    kill_job_of(&w, "T5", "alpha");
}

/// Waits for the checkout's gate run to end, or fails after a minute.
fn gate_run_ended(w: &World) {
    let exit = || {
        sh(
            &w.home("alpha"),
            "cat .state/docket/jobs/*/.land-*/exit 2>/dev/null || true",
        )
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while exit().is_empty() {
        assert!(
            std::time::Instant::now() < deadline,
            "the gate run never ended"
        );
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

/// The item a `Red:` line names as the fix for the head.
fn red_item(listed: &str) -> Option<String> {
    let line = listed.lines().find(|l| l.starts_with("Red: "))?;
    let after = line.split("--first ").nth(1)?;
    Some(after.split_whitespace().next()?.to_string())
}

/// Scenario: the head holds `area/broken`, which a gate scoped to the paths a landing changes only
/// sees when a landing touches `area/`. A build touching `area/x` fails, then one deleting the
/// broken file is queued.
/// Expected behaviour: the head is gated alone, found red, and the first build is queued again
/// with no send-back and one critical item filed; the deleting build lands, the red state clears
/// and the first build lands after it.
#[test]
fn test_a_build_failing_on_a_red_head_stays_queued_uncounted_until_a_fix_lands() {
    let w = World::new();
    let alpha = w.home("alpha").join("src/p");
    sh(
        &alpha,
        "mkdir -p area && echo broken > area/broken && git add area \
         && git -c user.name=o -c user.email=o@example.org commit -q -m 'Break the area'",
    );
    let heads = w.machines.join("head-checks");
    hand_branch(&w, "T4", "hand/t4", "area/x", "four");
    set_fact(
        &w,
        "gate",
        &format!(
            "paths=\"${{DOCKET_LAND_PATHS-$(git diff --name-only \"$DOCKET_LAND_BASE\" HEAD)}}\"; \
             [ \"$(git rev-parse HEAD)\" = \"$DOCKET_LAND_BASE\" ] && echo \"$paths\" >> {}; \
             if [ -e area/broken ] && printf '%s\\n' \"$paths\" | grep -q '^area/'; then echo red here; exit 1; fi",
            heads.display()
        ),
    );
    let out = w.lead(&["land", "T4"]);
    assert!(out.status.success(), "{}", text(&out));
    gate_run_ended(&w);

    let t4 = w.show("T4");
    assert_eq!(stage(&t4), "queued", "{t4}");
    assert_eq!(t4["claim_branch"], "hand/t4", "{t4}");
    let events = text(&w.lead(&["log", "T4"]));
    assert!(!events.contains("released"), "{events}");
    assert_eq!(
        fs::read_to_string(&heads).unwrap_or_default(),
        "area/x\n",
        "the head gated once, scoped to the build's paths"
    );
    let head_log = sh(
        &w.home("alpha"),
        "cat .state/docket/jobs/*/.land-*/logs/*-head-*.log 2>/dev/null || true",
    );
    assert!(
        head_log.contains("red here"),
        "the head's own run keeps its log: {head_log}"
    );
    let next = text(&w.lead(&["next"]));
    let item = red_item(&next).unwrap_or_else(|| panic!("no Red: line: {next}"));
    let jobs = text(&w.lead(&["jobs"]));
    assert_eq!(red_item(&jobs).as_deref(), Some(item.as_str()), "{jobs}");
    let filed = w.show(&item);
    assert_eq!(filed["priority"], "critical", "{filed}");
    assert!(
        filed["body"]
            .as_str()
            .unwrap_or_default()
            .contains("area/x")
            && filed["body"]
                .as_str()
                .unwrap_or_default()
                .contains("red here"),
        "{filed}"
    );
    let related = text(&w.lead(&["show", "T4"]));
    assert!(related.contains(&item), "{related}");

    sh(
        &alpha,
        "git checkout -q -b hand/t5 main && git rm -q area/broken \
         && git -c user.name=o -c user.email=o@example.org commit -q -m 'Mend the area' \
         && git checkout -q main",
    );
    let out = w.lead(&["--branch", "hand/t5", "start", "T5"]);
    assert!(out.status.success(), "{}", text(&out));
    let out = w.lead(&["land", "--first", "T5"]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(text(&out).contains("T5 is first"), "{}", text(&out));
    for id in ["T5", "T4"] {
        until(&w, id, "closed", |s| s["state"] == "done");
    }
    let subjects = sh(&alpha, "git log --first-parent --format=%s main");
    let order: Vec<&str> = subjects
        .lines()
        .filter(|s| s.starts_with("Hand four") || s.starts_with("Mend the area"))
        .collect();
    assert_eq!(order, ["Hand four", "Mend the area"], "{subjects}");
    let next = text(&w.lead(&["next"]));
    assert!(red_item(&next).is_none(), "{next}");
    assert_eq!(w.show(&item)["state"], "dropped", "nobody took it up");
    let events = text(&w.lead(&["log", "T4"]));
    assert!(!events.contains("released"), "{events}");
}

/// The stand-in agent's session id, then on its first session a wait for `$MACHINES/go`, and on a
/// resumed one the fix its gate asks for.
const WAITS_THEN_MENDS: &str = r#"printf '{"type":"system","subtype":"init","session_id":"s-9"}\n'
case " $* " in
*" --resume "*) touch mended ;;
*) while [ ! -e "$MACHINES/go" ]; do sleep 0.2; done ;;
esac"#;

#[test]
fn test_a_jobs_done_is_gated_on_the_head_landed_meanwhile_and_a_failure_resumes_its_session() {
    let mut w = World::new();
    w.does = WAITS_THEN_MENDS.into();
    let out = w.lead(&["dispatch", "T1", "--on", "beta"]);
    assert!(out.status.success(), "{}", text(&out));
    set_fact(
        &w,
        "gate",
        "test ! -e made-by-job || test -e mended || \
         { echo 'FAIL the marker block' > \"$DOCKET_LAND_SUMMARY\"; exit 1; }",
    );
    hand_branch(&w, "T4", "hand/t4", "four.txt", "four");
    let out = w.lead(&["land", "T4"]);
    assert!(out.status.success(), "{}", text(&out));
    until(&w, "T4", "closed", |s| s["state"] == "done");
    let alpha = w.home("alpha").join("src/p");
    let beta = w.home("beta").join("src/p");
    let head = sh(&alpha, "git rev-parse main");
    assert_eq!(sh(&beta, "git rev-parse refs/docket/head/main"), head);

    fs::write(w.machines.join("go"), "").unwrap();
    until(&w, "T1", "ended", |s| s["claim_report"] == "DONE");
    let jobs = w.lead(&["jobs"]);
    assert!(
        text(&jobs).contains(&format!("DONE gated {}", &head[..10])),
        "{}",
        text(&jobs)
    );

    let collected = w.lead(&["collect", "T1"]);
    assert!(collected.status.success(), "{}", text(&collected));
    let branch = w.show("T1")["claim_branch"].as_str().unwrap().to_string();
    assert_eq!(
        sh(&alpha, &format!("git log -1 --format=%P {branch}")),
        head,
        "collect commits onto the head the change was gated on"
    );
    let files = sh(&alpha, &format!("git show --name-only --format= {branch}"));
    assert_eq!(files, "made-by-job\nmended", "{files}");
}

#[test]
fn test_a_build_gated_by_its_job_on_the_tree_it_lands_as_lands_without_another_gate_run() {
    let mut w = World::new();
    w.does = WAITS_THEN_MENDS.into();
    let out = w.lead(&["dispatch", "T1", "--on", "beta"]);
    assert!(out.status.success(), "{}", text(&out));
    let counter = w.machines.join("gate-runs");
    set_fact(
        &w,
        "gate",
        &format!(
            "test -n \"$DOCKET_JOB_GATE\" || echo run >> {}; test ! -e made-by-job || test -e mended",
            counter.display()
        ),
    );
    fs::write(w.machines.join("go"), "").unwrap();
    until(&w, "T1", "ended", |s| s["claim_report"] == "DONE");
    let collected = w.lead(&["collect", "T1"]);
    assert!(collected.status.success(), "{}", text(&collected));

    let out = w.lead(&["land", "T1"]);
    assert!(out.status.success(), "{}", text(&out));
    until(&w, "T1", "closed", |s| s["state"] == "done");
    let runs = fs::read_to_string(&counter).unwrap_or_default();
    assert_eq!(runs, "", "the landing took the job's verdict: {runs}");
}
