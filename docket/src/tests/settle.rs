//! Scenario: a build's session ends DONE with a change in its worktree, and the settle step gates
//! that change on the newest head the machine holds before the report stands.
//! Expected behaviour: a failure goes back to the same session with what failed, a head that moved
//! carries the change onto it, a head that fails alone spends no resume, and tries that run out
//! leave a FAILED report with the change still in the worktree.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::*;
use crate::job::{self, Cap, Clean, Launch, Spec};

/// A checkout with one commit on `main` and the lead's branch off it, and the state root beside it.
struct Machine {
    tmp: tempfile::TempDir,
}

const BRANCH: &str = "lead/t9-1";

fn git_in(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// The stand-in agent. Its first session says its session id, writes `kite.txt` and reports
/// `$FIRST_SAYS`; a resumed one records its arguments in the job directory's `resumed`, runs
/// `$RESUME_DOES` and reports `$RESUME_SAYS`.
const AGENT: &str = r#"#!/bin/sh
case " $* " in
*" --resume "*)
    printf '%s' "$*" | tr '\n' ' ' >> "$JOB_DIR/resumed"; echo >> "$JOB_DIR/resumed"
    eval "$RESUME_DOES"
    printf '{"type":"system","subtype":"init","session_id":"s-1"}\n'
    printf '{"type":"result","result":"%s","usage":{"output_tokens":3}}\n' "$RESUME_SAYS"
    ;;
*)
    printf '{"type":"system","subtype":"init","session_id":"s-1"}\n'
    echo flown > kite.txt
    printf '{"type":"result","result":"%s","usage":{"output_tokens":5}}\n' "$FIRST_SAYS"
    ;;
esac
"#;

const REPORT: &str = "NOTE flew a kite\\nMESSAGE Fly one kite\\nDONE";

impl Machine {
    fn new() -> Self {
        let m = Self {
            tmp: tempfile::tempdir().unwrap(),
        };
        let co = m.checkout();
        fs::create_dir_all(&co).unwrap();
        git_in(&co, &["init", "-q", "-b", "main"]);
        fs::write(co.join("notes.txt"), "calm\n").unwrap();
        git_in(&co, &["add", "notes.txt"]);
        git_in(&co, &["commit", "-q", "-m", "first"]);
        git_in(&co, &["branch", BRANCH]);
        fs::write(m.tmp.path().join("agent"), AGENT).unwrap();
        fs::set_permissions(
            m.tmp.path().join("agent"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        m
    }

    fn checkout(&self) -> PathBuf {
        self.tmp.path().join("p")
    }

    fn agent(&self) -> String {
        self.tmp.path().join("agent").display().to_string()
    }

    /// A commit on `main` past the job's base, shared as the head under `refs/docket/head/main`.
    fn move_head(&self, file: &str, text: &str) -> String {
        let co = self.checkout();
        fs::write(co.join(file), text).unwrap();
        git_in(&co, &["add", file]);
        git_in(&co, &["commit", "-q", "-m", "Move the head"]);
        let head = git_in(&co, &["rev-parse", "HEAD"]);
        git_in(&co, &["update-ref", &head_ref("main"), &head]);
        head
    }

    fn spec() -> Spec {
        Spec {
            project: "o/sample".into(),
            id: "T9".into(),
            branch: BRANCH.into(),
            runner: "claude".into(),
            model: "m1".into(),
            effort: None,
            role: "build".into(),
            provision: None,
            clean: Clean::default(),
            repo: None,
            launch: Launch {
                reporter: None,
                cap: Cap::Rlimit(u32::MAX),
                minutes: 60,
                inherited: |_| None,
            },
        }
    }

    fn job_dir(&self) -> PathBuf {
        job::project_dir(&self.tmp.path().join("state"), "o/sample").join(job::name_of(BRANCH))
    }

    /// The job run to its end, its first session reporting `first`.
    fn job(&self, first: &str) -> PathBuf {
        let dir_s = self.job_dir().display().to_string();
        let mut started = job::run(
            &Self::spec(),
            &self.checkout(),
            &self.tmp.path().join("state"),
            &[("FIRST_SAYS", first), ("JOB_DIR", &dir_s)],
            &self.agent(),
        )
        .unwrap();
        assert!(started.child.wait().unwrap().success());
        started.dir
    }

    /// The job over `repos` run to its end, its first session reporting `first`.
    fn job_in(&self, first: &str, repos: &[(String, PathBuf)]) -> PathBuf {
        let dir_s = self.job_dir().display().to_string();
        let mut started = job::run_in_repos(
            &Self::spec(),
            repos,
            &self.tmp.path().join("state"),
            &[("FIRST_SAYS", first), ("JOB_DIR", &dir_s)],
            &self.agent(),
        )
        .unwrap();
        assert!(started.child.wait().unwrap().success());
        started.dir
    }

    /// A second repository beside the checkout, with the lead's branch off its one commit.
    fn sibling(&self) -> PathBuf {
        let at = self.tmp.path().join("lanterns");
        fs::create_dir_all(&at).unwrap();
        git_in(&at, &["init", "-q", "-b", "main"]);
        fs::write(at.join("wick.txt"), "unlit\n").unwrap();
        git_in(&at, &["add", "wick.txt"]);
        git_in(&at, &["commit", "-q", "-m", "first"]);
        git_in(&at, &["branch", BRANCH]);
        at
    }

    /// A commit on `repo`'s `main` adding `file`, shared as its head under `refs/docket/head/main`.
    fn move_head_of(repo: &Path, file: &str) -> String {
        fs::write(repo.join(file), "lit\n").unwrap();
        git_in(repo, &["add", file]);
        git_in(repo, &["commit", "-q", "-m", "Move the head"]);
        let head = git_in(repo, &["rev-parse", "HEAD"]);
        git_in(repo, &["update-ref", &head_ref("main"), &head]);
        head
    }

    /// The checkout pinning a submodule `lanterns` at its one commit, on `main` and the lead's
    /// branch; returns that commit. The job's slot clones it with [`Machine::clone_sub`].
    fn with_sub(&self) -> String {
        let co = self.checkout();
        let sub = co.join("lanterns");
        fs::create_dir_all(&sub).unwrap();
        git_in(&sub, &["init", "-q", "-b", "main"]);
        fs::write(sub.join("wick.txt"), "unlit\n").unwrap();
        git_in(&sub, &["add", "wick.txt"]);
        git_in(&sub, &["commit", "-q", "-m", "first"]);
        let pin = git_in(&sub, &["rev-parse", "HEAD"]);
        self.pin_sub(&pin);
        git_in(&co, &["branch", "-f", BRANCH, "main"]);
        pin
    }

    /// The checkout's `main` committed to pin `lanterns` at `pin`.
    fn pin_sub(&self, pin: &str) -> String {
        let co = self.checkout();
        git_in(
            &co,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("160000,{pin},lanterns"),
            ],
        );
        git_in(&co, &["commit", "-q", "-m", "Pin lanterns"]);
        git_in(&co, &["rev-parse", "HEAD"])
    }

    /// A commit in the checkout's `lanterns` adding `file`, and `main` pinning it, shared as the
    /// head. Returns the head and the submodule's commit.
    fn move_sub_head(&self, file: &str) -> (String, String) {
        let sub = self.checkout().join("lanterns");
        fs::write(sub.join(file), "glow\n").unwrap();
        git_in(&sub, &["add", file]);
        git_in(&sub, &["commit", "-q", "-m", "Glow"]);
        let pin = git_in(&sub, &["rev-parse", "HEAD"]);
        let head = self.pin_sub(&pin);
        git_in(&self.checkout(), &["update-ref", &head_ref("main"), &head]);
        (head, pin)
    }

    /// The slot's `lanterns` cloned from the checkout's, as a machine's slots keep theirs.
    fn clone_sub(&self) -> PathBuf {
        let at = self.worktree().join("lanterns");
        let _ = fs::remove_dir(&at);
        git_in(
            &self.worktree(),
            &[
                "clone",
                "-q",
                &self.checkout().join("lanterns").display().to_string(),
                "lanterns",
            ],
        );
        at
    }

    fn worktree(&self) -> PathBuf {
        self.tmp.path().join("sample-slot1")
    }
}

/// Settles the job in `dir` with the gate `gate`, two tries, the head read from `main`, and the
/// resumed session doing `does` and saying `says`.
fn settle_with(m: &Machine, dir: &Path, gate: &str, does: &str, says: &str) -> Option<Settled> {
    let plan = Plan {
        gate,
        tries: 2,
        work: Some("main"),
        deadline: job::now() + 600,
        program: &m.agent(),
        env: vec![
            ("JOB_DIR".into(), dir.display().to_string()),
            ("RESUME_DOES".into(), does.into()),
            ("RESUME_SAYS".into(), says.into()),
        ],
    };
    settle(dir, &plan).unwrap()
}

fn resumed(dir: &Path) -> Vec<String> {
    fs::read_to_string(dir.join("resumed"))
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

fn report_of(dir: &Path) -> String {
    job::row(dir, job::now())
        .unwrap()
        .report
        .unwrap_or_default()
}

fn short(sha: &str) -> &str {
    &sha[..10]
}

#[test]
fn test_a_failing_gate_resumes_the_same_session_with_its_failing_block_until_it_passes() {
    let m = Machine::new();
    let dir = m.job(REPORT);
    let base = git_in(&m.checkout(), &["rev-parse", "main"]);
    let gate = "test -e fixed || test ! -e kite.txt || { echo 'FAIL the kite block' > \"$DOCKET_LAND_SUMMARY\"; exit 1; }";

    let settled = settle_with(&m, &dir, gate, "touch fixed", REPORT).unwrap();

    let calls = resumed(&dir);
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(calls[0].starts_with("--resume s-1 -p "), "{}", calls[0]);
    assert!(calls[0].contains("FAIL the kite block"), "{}", calls[0]);
    assert!(calls[0].contains("MESSAGE"), "{}", calls[0]);
    assert_eq!(settled.resumes, 1);
    assert_eq!(settled.gated.as_deref(), Some(base.as_str()));
    assert_eq!(report_of(&dir), format!("DONE gated {}", short(&base)));
    let row = job::row(&dir, job::now()).unwrap();
    assert_eq!(row.tokens, Some(8), "tokens sum across the resume");
    assert_eq!(row.message.as_deref(), Some("Fly one kite"));
}

#[test]
fn test_a_head_that_moved_carries_the_change_onto_it_and_collect_reads_it_from_there() {
    let m = Machine::new();
    let dir = m.job(REPORT);
    let head = m.move_head("hive.txt", "pollen\n");
    let gate = "test -e hive.txt && test -e kite.txt && [ \"$DOCKET_LAND_BASE\" = \"$(git rev-parse HEAD)\" ] && [ \"$DOCKET_JOB_GATE\" = 1 ]";

    let settled = settle_with(&m, &dir, gate, "", REPORT).unwrap();

    assert_eq!(settled.gated.as_deref(), Some(head.as_str()));
    assert_eq!(resumed(&dir), Vec::<String>::new());
    let wt = m.worktree();
    assert_eq!(git_in(&wt, &["rev-parse", "HEAD"]), head);
    assert_eq!(fs::read_to_string(wt.join("kite.txt")).unwrap(), "flown\n");
    let row = job::row(&dir, job::now()).unwrap();
    assert_eq!(row.base.as_deref(), Some(head.as_str()));
    let change = job::change(&wt, &head).unwrap();
    assert!(change.patch.contains("kite.txt"), "{}", change.patch);
    assert!(!change.patch.contains("hive.txt"), "{}", change.patch);
}

#[test]
fn test_a_change_that_conflicts_with_the_head_goes_back_with_its_files() {
    let m = Machine::new();
    let dir = m.job(REPORT);
    let wt = m.worktree();
    fs::write(wt.join("notes.txt"), "stormy\n").unwrap();
    let head = m.move_head("notes.txt", "breezy\n");

    let settled = settle_with(
        &m,
        &dir,
        "! grep -q '<<<<<<<' notes.txt",
        "echo breezy > notes.txt",
        REPORT,
    )
    .unwrap();

    let calls = resumed(&dir);
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(calls[0].contains("notes.txt"), "{}", calls[0]);
    assert_eq!(settled.gated.as_deref(), Some(head.as_str()));
    assert_eq!(git_in(&wt, &["rev-parse", "HEAD"]), head);
}

#[test]
fn test_a_done_with_a_change_and_no_message_is_resumed_once_asking_for_it() {
    let m = Machine::new();
    let dir = m.job("NOTE flew a kite\\nDONE");

    let settled = settle_with(&m, &dir, "true", "", REPORT).unwrap();

    let calls = resumed(&dir);
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(calls[0].contains("MESSAGE"), "{}", calls[0]);
    assert_eq!(settled.resumes, 1);
    let row = job::row(&dir, job::now()).unwrap();
    assert_eq!(row.message.as_deref(), Some("Fly one kite"));
    assert!(row.report.unwrap().starts_with("DONE gated "));
}

#[test]
fn test_a_head_that_fails_the_gate_alone_spends_no_resume_and_the_report_stays_done() {
    let m = Machine::new();
    let dir = m.job(REPORT);
    let base = git_in(&m.checkout(), &["rev-parse", "main"]);
    let gate = "[ -n \"$DOCKET_LAND_PATHS\" ] && echo \"$DOCKET_LAND_PATHS\" >> \"$JOB_DIR/paths\"; exit 1";

    let settled = settle_with(&m, &dir, gate, "", REPORT).unwrap();

    assert_eq!(resumed(&dir), Vec::<String>::new());
    assert_eq!(settled.resumes, 0);
    assert_eq!(settled.gated, None);
    let report = report_of(&dir);
    assert!(report.starts_with("DONE "), "{report}");
    assert!(report.contains(short(&base)), "{report}");
    assert!(report.contains("fails the gate on its own"), "{report}");
    let paths = fs::read_to_string(dir.join("paths")).unwrap();
    assert_eq!(
        paths, "kite.txt\nkite.txt\n",
        "the head is gated on the change's paths"
    );
    assert_eq!(
        fs::read_to_string(m.worktree().join("kite.txt")).unwrap(),
        "flown\n",
        "the change is back in the worktree after the head is gated alone"
    );
}

#[test]
fn test_tries_that_run_out_leave_a_failed_report_and_the_change_in_the_slot() {
    let m = Machine::new();
    let dir = m.job(REPORT);
    let base = git_in(&m.checkout(), &["rev-parse", "main"]);
    let gate = "test -e kite.txt || exit 0; echo 'FAIL kites still fall' > \"$DOCKET_LAND_SUMMARY\"; exit 1";

    let settled = settle_with(&m, &dir, gate, "", REPORT).unwrap();

    assert_eq!(resumed(&dir).len(), 2);
    assert_eq!(settled.resumes, 2);
    assert_eq!(
        report_of(&dir),
        format!(
            "FAILED the gate fails on {}: FAIL kites still fall",
            short(&base)
        )
    );
    assert_eq!(
        fs::read_to_string(m.worktree().join("kite.txt")).unwrap(),
        "flown\n"
    );
}

#[test]
fn test_a_job_that_reports_waiting_or_leaves_no_change_is_not_gated() {
    let m = Machine::new();
    let dir = m.job("NOTE asked\\nWAITING Q3");
    assert_eq!(settle_with(&m, &dir, "exit 1", "", REPORT), None);
    assert_eq!(report_of(&dir), "WAITING Q3");
    assert_eq!(resumed(&dir), Vec::<String>::new());
}

#[test]
fn test_a_resumed_sessions_report_is_the_one_read() {
    let events = [
        r#"{"type":"system","subtype":"init","session_id":"s-7"}"#,
        r#"{"type":"result","result":"a long first report\nDONE","session_id":"s-7"}"#,
        job::RESUMED,
        r#"{"type":"result","result":"DONE","session_id":"s-7"}"#,
    ]
    .join("\n");
    assert_eq!(
        job::read_events("claude", &events).last.as_deref(),
        Some("DONE")
    );
    assert_eq!(job::session_of("claude", &events).as_deref(), Some("s-7"));
    let codex = r#"{"type":"thread.started","thread_id":"t-3"}"#;
    assert_eq!(job::session_of("codex", codex).as_deref(), Some("t-3"));
}

#[test]
fn test_resume_arguments_for_each_runner() {
    let last = Path::new("/j/final");
    assert_eq!(
        job::resume_args("claude", "m1", Some("high"), "s-1", "fix it", last),
        [
            "--resume",
            "s-1",
            "-p",
            "fix it",
            "--model",
            "m1",
            "--effort",
            "high",
            "--dangerously-skip-permissions",
            "--output-format",
            "stream-json",
            "--verbose"
        ]
    );
    assert_eq!(
        job::resume_args("codex", "m2", None, "t-3", "fix it", last),
        [
            "exec",
            "resume",
            "--json",
            "-m",
            "m2",
            "--dangerously-bypass-approvals-and-sandbox",
            "-o",
            "/j/final",
            "t-3",
            "fix it"
        ]
    );
}

#[test]
fn test_a_head_that_moves_a_submodule_pin_checks_the_slots_submodule_out_at_it() {
    let m = Machine::new();
    let first = m.with_sub();
    let dir = m.job(REPORT);
    let sub = m.clone_sub();
    let (head, pin) = m.move_sub_head("glow.txt");
    assert_ne!(first, pin);
    let gate = format!(
        "[ \"$(git -C lanterns rev-parse HEAD)\" = {pin} ] && test -e lanterns/glow.txt && test -e kite.txt"
    );

    let settled = settle_with(&m, &dir, &gate, "", REPORT).unwrap();

    assert_eq!(settled.gated.as_deref(), Some(head.as_str()));
    assert_eq!(git_in(&m.worktree(), &["rev-parse", "HEAD"]), head);
    assert_eq!(git_in(&sub, &["rev-parse", "HEAD"]), pin);
    let row = job::row(&dir, job::now()).unwrap();
    assert_eq!(row.base.as_deref(), Some(head.as_str()));
    let change = job::change(&m.worktree(), &head).unwrap();
    assert!(!change.patch.contains("Subproject"), "{}", change.patch);
}

#[test]
fn test_an_edit_inside_a_submodule_is_gated_on_the_head_with_the_edit_kept() {
    let m = Machine::new();
    m.with_sub();
    let dir = m.job(REPORT);
    let sub = m.clone_sub();
    fs::write(sub.join("wick.txt"), "burning\n").unwrap();
    let (head, pin) = m.move_sub_head("glow.txt");
    let gate = format!(
        "[ \"$(git -C lanterns rev-parse HEAD)\" = {pin} ] && [ \"$(cat lanterns/wick.txt)\" = burning ] && test -e lanterns/glow.txt"
    );

    let settled = settle_with(&m, &dir, &gate, "", REPORT).unwrap();

    assert_eq!(settled.gated.as_deref(), Some(head.as_str()));
    assert_eq!(git_in(&sub, &["rev-parse", "HEAD"]), pin);
    assert_eq!(git_in(&sub, &["status", "--porcelain"]), "M wick.txt");
}

#[test]
fn test_a_commit_inside_a_submodule_is_replayed_onto_the_pin_the_head_holds() {
    let m = Machine::new();
    m.with_sub();
    let dir = m.job(REPORT);
    let sub = m.clone_sub();
    fs::write(sub.join("wick.txt"), "burning\n").unwrap();
    git_in(&sub, &["commit", "-q", "-am", "Burn"]);
    let (head, pin) = m.move_sub_head("glow.txt");
    let gate = "[ \"$(cat lanterns/wick.txt)\" = burning ] && test -e lanterns/glow.txt";

    let settled = settle_with(&m, &dir, gate, "", REPORT).unwrap();

    assert_eq!(settled.gated.as_deref(), Some(head.as_str()));
    let now = git_in(&sub, &["rev-parse", "HEAD"]);
    assert_eq!(git_in(&sub, &["rev-parse", "HEAD^"]), pin);
    assert_eq!(git_in(&sub, &["status", "--porcelain"]), "");
    let diff = git_in(&m.worktree(), &["diff", "HEAD"]);
    assert!(
        diff.contains(&format!("+Subproject commit {now}")),
        "{diff}"
    );
}

#[test]
fn test_a_job_in_two_repositories_is_gated_once_on_both_heads() {
    let m = Machine::new();
    let lanterns = m.sibling();
    let repos = [
        (".".to_string(), m.checkout()),
        ("lanterns".to_string(), lanterns.clone()),
    ];
    let dir = m.job_in(REPORT, &repos);
    let tree = dir.join("tree");
    fs::write(tree.join("lanterns/oil.txt"), "full\n").unwrap();
    let head = m.move_head("hive.txt", "pollen\n");
    let other = Machine::move_head_of(&lanterns, "glow.txt");
    let gate = "test -e hive.txt && test -e kite.txt && test -e lanterns/glow.txt && test -e lanterns/oil.txt";

    let settled = settle_with(&m, &dir, gate, "", REPORT).unwrap();

    assert_eq!(settled.gated.as_deref(), Some(head.as_str()));
    assert_eq!(git_in(&tree, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        git_in(&tree.join("lanterns"), &["rev-parse", "HEAD"]),
        other
    );
    let parts = job::meta(&dir).unwrap().parts;
    let bases: Vec<&str> = parts.iter().map(|p| p.base.as_str()).collect();
    assert_eq!(bases, [head.as_str(), other.as_str()]);
}

fn settled_ref(dir: &Path) -> String {
    let meta = job::meta(dir).unwrap();
    super::kept_ref(&meta.id, &meta.name)
}

#[test]
fn test_the_settled_change_stays_on_a_ref_until_the_job_is_removed() {
    let m = Machine::new();
    let dir = m.job(REPORT);
    m.move_head("hive.txt", "pollen\n");
    settle_with(&m, &dir, "true", "", REPORT).unwrap();

    let kept = settled_ref(&dir);
    assert!(kept.starts_with("kept/t9-"), "{kept}");
    git_in(&m.checkout(), &["worktree", "list"]);
    let files = git_in(&m.checkout(), &["ls-tree", "--name-only", &kept]);
    assert!(files.contains("kite.txt"), "{files}");

    job::remove(&dir, true, &Clean::default()).unwrap();

    let left = git_in(&m.checkout(), &["branch", "--list", &kept]);
    assert!(left.is_empty(), "{left}");
}
