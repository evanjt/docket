use docket_core::assignment::{Land, Stage};

use docket_core::pace::epoch;

use super::*;

fn claim(id: &str, word: &str, land: Option<(Stage, &str, Option<&str>)>) -> Row {
    Row {
        id: id.into(),
        word: word.into(),
        state: "open".into(),
        claim_branch: Some(format!("lead/{}", id.to_lowercase())),
        claim_land: land.map(|(stage, at, batch)| Land {
            stage,
            at: at.into(),
            note: None,
            batch: batch.map(str::to_string),
        }),
        ..Row::default()
    }
}

fn ids(rows: &[Row]) -> Vec<&str> {
    rows.iter().map(|r| r.id.as_str()).collect()
}

#[test]
fn test_with_none_named_only_a_build_to_land_and_not_yet_queued_is_queued() {
    let rows = [
        claim("T1", "to land", None),
        claim(
            "T2",
            "to land",
            Some((Stage::Queued, "2026-01-01T00:00:00Z", None)),
        ),
        claim("T3", "in progress", None),
        claim(
            "T4",
            "to land",
            Some((Stage::GateFailed, "2026-01-01T00:00:00Z", Some("b"))),
        ),
        claim("T5", "job failed", None),
        claim("T6", "to land", None),
    ];
    assert_eq!(unqueued(&rows), ["T1", "T6"]);
}

#[test]
fn test_a_round_queues_a_build_to_land_whose_branch_is_here_or_job_ended_and_not_one_already_in_the_queue()
 {
    let rows = [
        claim("T1", "to land", None),
        claim(
            "T2",
            "to land",
            Some((Stage::Queued, "2026-01-01T00:00:00Z", None)),
        ),
        claim(
            "T3",
            "to land",
            Some((Stage::Gating, "2026-01-01T00:00:00Z", Some("b"))),
        ),
        claim(
            "T4",
            "to land",
            Some((Stage::GateFailed, "2026-01-01T00:00:00Z", Some("b"))),
        ),
        claim("T5", "in progress", None),
        claim("T6", "to land", None),
    ];
    let ready = |r: &Row| r.id != "T6";
    assert_eq!(round_queues(&rows, ready), ["T1"]);
    assert_eq!(round_queues(&rows, |r| r.id == "T5"), Vec::<&str>::new());
}

#[test]
fn test_a_batch_takes_the_oldest_queued_builds_up_to_the_cap_whose_branch_is_here() {
    let rows = [
        claim(
            "T1",
            "to land",
            Some((Stage::Queued, "2026-01-01T00:00:03Z", None)),
        ),
        claim(
            "T2",
            "to land",
            Some((Stage::Queued, "2026-01-01T00:00:01Z", None)),
        ),
        claim(
            "T3",
            "to land",
            Some((Stage::Gating, "2026-01-01T00:00:00Z", Some("b"))),
        ),
        claim(
            "T4",
            "to land",
            Some((Stage::Queued, "2026-01-01T00:00:02Z", None)),
        ),
        claim(
            "T5",
            "to land",
            Some((Stage::Queued, "2026-01-01T00:00:00Z", None)),
        ),
        claim(
            "T6",
            "to land",
            Some((Stage::Queued, "2026-01-01T00:00:01Z", None)),
        ),
    ];
    let here = |branch: &str| branch != "lead/t5";
    assert_eq!(ids(&batch(&rows, 3, here, &[])), ["T2", "T6", "T4"]);
    assert_eq!(ids(&batch(&rows, 9, here, &[])), ["T2", "T6", "T4", "T1"]);
    assert_eq!(ids(&batch(&rows, 3, |_| false, &[])), Vec::<&str>::new());
}

#[test]
fn test_a_build_sent_back_leaves_the_rest_of_its_failed_batch_to_requeue() {
    let failed = |id, batch| claim(id, "to land", Some((Stage::GateFailed, "t", Some(batch))));
    let rows = [
        failed("T1", "b1"),
        failed("T2", "b1"),
        failed("T3", "b2"),
        claim("T4", "to land", Some((Stage::Queued, "t", None))),
        failed("T5", "b1"),
    ];
    assert_eq!(rest_of_batch(&rows, "T1", "b1"), ["T2", "T5"]);
    assert_eq!(rest_of_batch(&rows, "T3", "b2"), Vec::<&str>::new());
}

#[test]
fn test_a_failed_build_goes_back_only_past_the_grace_period_with_no_new_commit() {
    let failed = |id, at| claim(id, "to land", Some((Stage::GateFailed, at, Some("b1"))));
    let rows = [
        failed("T1", "2026-01-01T00:00:00Z"),
        failed("T2", "2026-01-01T00:20:00Z"),
        failed("T3", "2026-01-01T00:00:00Z"),
        claim(
            "T4",
            "to land",
            Some((Stage::Queued, "2026-01-01T00:00:00Z", None)),
        ),
    ];
    let now = epoch("2026-01-01T00:40:00Z").unwrap();
    let before = epoch("2025-12-31T23:00:00Z");
    let after = epoch("2026-01-01T00:30:00Z");
    let committed = |b: &str| if b == "lead/t3" { after } else { before };
    assert_eq!(expired(&rows, now, 30, |_| true, committed), ["T1"]);
    assert_eq!(
        expired(&rows, now, 30, |b| b != "lead/t1", committed),
        Vec::<&str>::new()
    );
    assert_eq!(expired(&rows, now, 10, |_| true, committed), ["T1", "T2"]);
}

#[test]
fn test_each_checkout_has_its_own_gate_run_directory() {
    let a = run_dir(Path::new("/s"), "o/p", Path::new("/home/x/src/p"));
    let b = run_dir(Path::new("/s"), "o/p", Path::new("/home/x/src/q"));
    assert_ne!(a, b);
    assert!(a.starts_with("/s/o-p"), "{}", a.display());
    assert!(
        a.file_name().unwrap().to_string_lossy().starts_with('.'),
        "no job is named like it: {}",
        a.display()
    );
}

#[test]
fn test_the_failed_gate_note_is_the_logs_last_lines() {
    let log = (1..=30)
        .map(|n| format!("line {n}"))
        .collect::<Vec<_>>()
        .join("\n");
    let got = log_tail(&log, 3);
    assert_eq!(got, "line 28\nline 29\nline 30");
}

fn numbered(n: usize) -> String {
    (1..=n)
        .map(|n| format!("line {n}"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn test_a_failed_gate_note_carries_the_summary_capped_and_names_the_whole_log() {
    let whole = numbered(500);
    let block = "FAIL widget\n  expected 3, got 4";
    let note = gate_note(
        "exit status: 1",
        &whole,
        Some(block),
        80,
        "box:/r/logs/b.log",
    );
    assert!(note.contains("box:/r/logs/b.log"), "{note}");
    assert!(note.contains(block), "{note}");
    assert!(!note.contains("line 500"), "{note}");
    let long = gate_note("s", &whole, Some(&numbered(400)), 80, "m:p");
    assert!(
        long.contains("line 300") && !long.contains("line 301"),
        "{long}"
    );
}

#[test]
fn test_a_failed_gate_note_without_a_summary_carries_the_last_lines_fact() {
    let whole = numbered(500);
    let note = gate_note("s", &whole, None, 80, "m:p");
    assert!(
        note.contains("line 421") && note.contains("line 500"),
        "{note}"
    );
    assert!(!note.contains("line 420"), "{note}");
    assert_eq!(
        gate_note("s", &whole, Some("  \n"), 3, "m:p"),
        gate_note("s", &whole, None, 3, "m:p")
    );
}

#[test]
fn test_a_run_log_is_pruned_only_past_both_the_count_and_the_age() {
    let day = 86_400;
    let logs: Vec<(String, u64)> = (0..60)
        .map(|i| (format!("b{i}"), if i < 55 { 100 } else { 20 * day }))
        .collect();
    let pruned = prunable(&logs, 50, 14 * day);
    assert_eq!(pruned, ["b55", "b56", "b57", "b58", "b59"]);
    let young: Vec<(String, u64)> = (0..60).map(|i| (format!("b{i}"), day)).collect();
    assert_eq!(prunable(&young, 50, 14 * day).len(), 0);
}

#[test]
fn test_gating_builds_here_are_queued_again_only_while_the_checkout_lock_is_free() {
    let rows = [
        claim(
            "T1",
            "to land",
            Some((Stage::Gating, "2026-01-01T00:00:00Z", Some("b"))),
        ),
        claim(
            "T2",
            "to land",
            Some((Stage::Queued, "2026-01-01T00:00:00Z", None)),
        ),
        claim(
            "T3",
            "to land",
            Some((Stage::Gating, "2026-01-01T00:00:00Z", Some("b"))),
        ),
    ];
    let here = |b: &str| b != "lead/t3";
    assert_eq!(stranded(&rows, true, here), ["T1"]);
    assert_eq!(stranded(&rows, false, here), Vec::<&str>::new());
}

#[test]
fn test_a_run_starts_when_the_queue_holds_builds_even_if_none_was_queued_now() {
    let queued = claim(
        "T2",
        "to land",
        Some((Stage::Queued, "2026-01-01T00:00:00Z", None)),
    );
    assert!(run_wanted(&[], &[queued]));
    assert!(run_wanted(&["T1".to_string()], &[]));
    assert!(!run_wanted(&[], &[]));
}

#[test]
fn test_the_builds_of_a_dead_batch_still_gating_are_those_picked() {
    let rows = [
        claim(
            "T1",
            "to land",
            Some((Stage::Gating, "2026-01-01T00:00:00Z", Some("b"))),
        ),
        claim(
            "T2",
            "to land",
            Some((Stage::Gating, "2026-01-01T00:00:00Z", Some("b"))),
        ),
        claim(
            "T3",
            "to land",
            Some((Stage::Queued, "2026-01-01T00:00:00Z", None)),
        ),
    ];
    let picked = ["T2".to_string(), "T3".to_string()];
    assert_eq!(still_gating(&rows, &picked), ["T2"]);
}

#[test]
fn test_a_build_in_two_repositories_closes_only_when_the_last_has_landed() {
    let first = settle(None, "app@abc1234", &["lib".to_string()]);
    assert_eq!(first, Settled::Wait("app@abc1234".to_string()));
    let last = settle(Some("app@abc1234"), "lib@def5678", &[]);
    assert_eq!(last, Settled::Close("app@abc1234 lib@def5678".to_string()));
}

#[test]
fn test_a_build_in_one_repository_closes_with_its_sha_alone() {
    assert_eq!(
        settle(None, "abc1234", &[]),
        Settled::Close("abc1234".to_string())
    );
}

#[test]
fn test_the_repositories_landed_so_far_are_kept_across_each_requeue() {
    let mid = settle(Some("a@1"), "b@2", &["c".to_string()]);
    assert_eq!(mid, Settled::Wait("a@1 b@2".to_string()));
}

/// `git ARGS` in `dir` under a test identity, its trimmed output; panics when git fails.
fn git_in(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.org"])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "protocol.file.allow=always",
        ])
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// A repository on `main` with its own identity, so the code under test can commit in it.
fn repo_at(dir: &Path) -> PathBuf {
    fs::create_dir_all(dir).unwrap();
    git_in(dir, &["init", "-q", "-b", "main"]);
    for (key, value) in [
        ("user.name", "t"),
        ("user.email", "t@example.org"),
        ("commit.gpgsign", "false"),
        ("protocol.file.allow", "always"),
    ] {
        git_in(dir, &["config", key, value]);
    }
    dir.to_path_buf()
}

/// `file` written with `text` in `dir` and committed under `message`; the new commit.
fn commit_file(dir: &Path, file: &str, text: &str, message: &str) -> String {
    fs::write(dir.join(file), text).unwrap();
    git_in(dir, &["add", "-A"]);
    git_in(dir, &["commit", "-qm", message]);
    git_in(dir, &["rev-parse", "HEAD"])
}

/// A build branch `build` cut from `main`'s head with its base recorded, given one commit
/// writing `file`; the base.
fn build_on(repo: &Path, file: &str, text: &str) -> String {
    let base = git_in(repo, &["rev-parse", "main"]);
    git_in(repo, &["checkout", "-q", "-b", "build"]);
    commit_file(repo, file, text, "Grow the orchard");
    git_in(repo, &["checkout", "-q", "main"]);
    crate::replay::record(repo, "build", &base).unwrap();
    base
}

/// The batch's worktree of `repo`, detached at the head of `main`.
fn batch_tree(repo: &Path, at: &Path) -> PathBuf {
    let shown = at.display().to_string();
    git_in(repo, &["worktree", "add", "-q", "--detach", &shown, "main"]);
    at.to_path_buf()
}

fn reachable(repo: &Path, from: &str) -> Vec<String> {
    git_in(repo, &["rev-list", from])
        .lines()
        .map(str::to_string)
        .collect()
}

#[test]
fn test_a_build_cut_from_a_rewritten_head_lands_as_one_commit_on_the_head() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = repo_at(&tmp.path().join("orchard"));
    let first = commit_file(&repo, "apples.txt", "red\n", "Plant apples");
    commit_file(&repo, "pears.txt", "green\n", "Plant pears");
    let base = build_on(&repo, "plums.txt", "blue\n");
    let tree = git_in(&repo, &["rev-parse", "main^{tree}"]);
    let squashed = git_in(&repo, &["commit-tree", &tree, "-m", "Plant the orchard"]);
    git_in(&repo, &["update-ref", "refs/heads/main", &squashed]);
    let batch = batch_tree(&repo, &tmp.path().join("batch"));

    let got = crate::replay::replay(&batch, &repo, "build", &base, "Grow the orchard").unwrap();

    let crate::replay::Replayed::Clean { sha, pins } = got else {
        panic!("a conflict: {got:?}");
    };
    assert!(pins.is_empty());
    assert_eq!(git_in(&batch, &["rev-parse", "HEAD"]), sha);
    assert_eq!(git_in(&repo, &["log", "-1", "--format=%P", &sha]), squashed);
    assert_eq!(
        git_in(&repo, &["log", "-1", "--format=%s", &sha]),
        "Grow the orchard"
    );
    assert_eq!(
        git_in(&repo, &["show", &format!("{sha}:plums.txt")]),
        "blue"
    );
    assert_eq!(
        git_in(&repo, &["show", &format!("{sha}:apples.txt")]),
        "red"
    );
    let tip = git_in(&repo, &["rev-parse", "build"]);
    let seen = reachable(&repo, &sha);
    for gone in [&first, &base, &tip] {
        assert!(!seen.contains(gone), "{gone} is reachable from the landing");
    }
}

#[test]
fn test_a_build_whose_file_changed_on_the_head_gets_the_three_way_result() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = repo_at(&tmp.path().join("orchard"));
    commit_file(&repo, "rows.txt", "one\ntwo\nthree\nfour\n", "Lay out rows");
    let base = build_on(&repo, "rows.txt", "one\ntwo\nthree\nFOUR\n");
    commit_file(
        &repo,
        "rows.txt",
        "ONE\ntwo\nthree\nfour\n",
        "Rename the first row",
    );
    let batch = batch_tree(&repo, &tmp.path().join("batch"));

    let got = crate::replay::replay(&batch, &repo, "build", &base, "Grow the orchard").unwrap();

    let crate::replay::Replayed::Clean { sha, .. } = got else {
        panic!("a conflict: {got:?}");
    };
    assert_eq!(
        git_in(&repo, &["show", &format!("{sha}:rows.txt")]),
        "ONE\ntwo\nthree\nFOUR"
    );
    let head = git_in(&repo, &["rev-parse", "main"]);
    assert_eq!(git_in(&repo, &["log", "-1", "--format=%P", &sha]), head);
}

#[test]
fn test_a_conflicting_replay_names_its_files_and_leaves_the_markers_in_the_worktree() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = repo_at(&tmp.path().join("orchard"));
    commit_file(&repo, "rows.txt", "one\n", "Lay out rows");
    let base = build_on(&repo, "rows.txt", "job\n");
    commit_file(&repo, "rows.txt", "head\n", "Rename the row");
    let batch = batch_tree(&repo, &tmp.path().join("batch"));

    let got = crate::replay::replay(&batch, &repo, "build", &base, "Grow the orchard").unwrap();

    let crate::replay::Replayed::Conflict { files, .. } = got else {
        panic!("no conflict: {got:?}");
    };
    assert_eq!(files, ["rows.txt"]);
    let text = fs::read_to_string(batch.join("rows.txt")).unwrap();
    assert!(text.contains("<<<<<<<"), "{text}");
}

#[test]
fn test_a_build_changing_a_submodule_pins_a_commit_on_the_submodule_branch_head() {
    let tmp = tempfile::tempdir().unwrap();
    let hive = repo_at(&tmp.path().join("hive"));
    commit_file(&hive, "combs.txt", "six\n", "Build combs");
    let repo = repo_at(&tmp.path().join("orchard"));
    commit_file(&repo, "apples.txt", "red\n", "Plant apples");
    let from = hive.display().to_string();
    git_in(&repo, &["submodule", "add", "-q", &from, "hive"]);
    git_in(&repo, &["commit", "-qm", "Keep bees"]);
    let sub = repo.join("hive");
    for (key, value) in [
        ("user.name", "t"),
        ("user.email", "t@example.org"),
        ("commit.gpgsign", "false"),
    ] {
        git_in(&sub, &["config", key, value]);
    }
    let base = git_in(&repo, &["rev-parse", "main"]);
    git_in(&sub, &["checkout", "-q", "-b", "build"]);
    let job_pin = commit_file(&sub, "honey.txt", "gold\n", "Grow the orchard");
    git_in(&sub, &["checkout", "-q", "main"]);
    git_in(&repo, &["checkout", "-q", "-b", "build"]);
    git_in(
        &repo,
        &[
            "update-index",
            "--cacheinfo",
            &format!("160000,{job_pin},hive"),
        ],
    );
    git_in(&repo, &["commit", "-qm", "Grow the orchard"]);
    git_in(&repo, &["checkout", "-q", "main"]);
    git_in(&sub, &["checkout", "-q", "main"]);
    crate::replay::record(&repo, "build", &base).unwrap();
    let head_pin = commit_file(&sub, "wax.txt", "yellow\n", "Gather wax");
    git_in(&repo, &["add", "hive"]);
    git_in(&repo, &["commit", "-qm", "Move the bees"]);
    let batch = batch_tree(&repo, &tmp.path().join("batch"));

    let got = crate::replay::replay(&batch, &repo, "build", &base, "Grow the orchard").unwrap();

    let crate::replay::Replayed::Clean { sha, pins } = got else {
        panic!("a conflict: {got:?}");
    };
    let pinned = git_in(&repo, &["rev-parse", &format!("{sha}:hive")]);
    assert_eq!(
        git_in(&sub, &["log", "-1", "--format=%P", &pinned]),
        head_pin
    );
    assert_eq!(
        git_in(&sub, &["show", &format!("{pinned}:honey.txt")]),
        "gold"
    );
    assert_eq!(
        git_in(&sub, &["show", &format!("{pinned}:wax.txt")]),
        "yellow"
    );
    assert_eq!(pins.len(), 1);
    assert_eq!(pins[0].sha, pinned);

    let kept = crate::replay::advance(&pins, "main");

    assert!(kept.is_empty(), "{kept:?}");
    assert_eq!(git_in(&sub, &["rev-parse", "main"]), pinned);
}

#[test]
fn test_rebase_carries_a_build_onto_the_head_as_one_commit_and_records_the_head_as_its_base() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = repo_at(&tmp.path().join("orchard"));
    commit_file(&repo, "apples.txt", "red\n", "Plant apples");
    build_on(&repo, "plums.txt", "blue\n");
    let head = commit_file(&repo, "pears.txt", "green\n", "Plant pears");

    let conflicts = crate::replay::carry(&repo, "build", "main").unwrap();

    assert!(conflicts.is_empty(), "{conflicts:?}");
    assert_eq!(git_in(&repo, &["log", "-1", "--format=%P", "build"]), head);
    assert_eq!(
        git_in(&repo, &["log", "-1", "--format=%s", "build"]),
        "Grow the orchard"
    );
    assert_eq!(git_in(&repo, &["show", "build:plums.txt"]), "blue");
    let base = crate::replay::base_of(&repo, "build", &head).unwrap();
    assert_eq!((base.sha.as_str(), base.recorded), (head.as_str(), true));
    assert!(!crate::replay::holds_head(&repo, "build", &head));
    assert_eq!(git_in(&repo, &["worktree", "list"]).lines().count(), 1);
}

#[test]
fn test_a_conflicting_rebase_names_its_files_and_leaves_the_build_as_it_was() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = repo_at(&tmp.path().join("orchard"));
    commit_file(&repo, "rows.txt", "one\n", "Lay out rows");
    let base = build_on(&repo, "rows.txt", "job\n");
    let tip = git_in(&repo, &["rev-parse", "build"]);
    let head = commit_file(&repo, "rows.txt", "head\n", "Rename the row");

    let conflicts = crate::replay::carry(&repo, "build", "main").unwrap();

    assert_eq!(conflicts, ["rows.txt"]);
    assert_eq!(git_in(&repo, &["rev-parse", "build"]), tip);
    assert_eq!(
        crate::replay::base_of(&repo, "build", &head).unwrap().sha,
        base
    );
    assert_eq!(git_in(&repo, &["worktree", "list"]).lines().count(), 1);
}

#[test]
fn test_a_build_branch_with_the_work_branch_merged_in_holds_the_head() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = repo_at(&tmp.path().join("orchard"));
    commit_file(&repo, "apples.txt", "red\n", "Plant apples");
    build_on(&repo, "plums.txt", "blue\n");
    let head = commit_file(&repo, "pears.txt", "green\n", "Plant pears");
    assert!(!crate::replay::holds_head(&repo, "build", &head));

    git_in(&repo, &["checkout", "-q", "build"]);
    git_in(&repo, &["merge", "-q", "--no-ff", "-m", "Catch up", "main"]);
    git_in(&repo, &["checkout", "-q", "main"]);

    assert!(crate::replay::holds_head(&repo, "build", &head));
}

#[test]
fn test_a_build_with_no_recorded_base_replays_from_where_it_left_the_head() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = repo_at(&tmp.path().join("orchard"));
    let fork = commit_file(&repo, "apples.txt", "red\n", "Plant apples");
    build_on(&repo, "plums.txt", "blue\n");
    crate::replay::forget(&repo, "build");
    let head = commit_file(&repo, "pears.txt", "green\n", "Plant pears");

    let base = crate::replay::base_of(&repo, "build", &head).unwrap();

    assert_eq!((base.sha.as_str(), base.recorded), (fork.as_str(), false));
    assert!(!crate::replay::holds_head(&repo, "build", &head));
}

#[test]
fn test_a_rebase_in_a_named_worktree_leaves_its_conflict_there_on_the_head() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = repo_at(&tmp.path().join("orchard"));
    commit_file(&repo, "rows.txt", "one\n", "Lay out rows");
    build_on(&repo, "rows.txt", "job\n");
    let tip = git_in(&repo, &["rev-parse", "build"]);
    let head = commit_file(&repo, "rows.txt", "head\n", "Rename the row");
    let fix = tmp.path().join("fix");
    git_in(
        &repo,
        &["worktree", "add", "-q", &fix.display().to_string(), "build"],
    );

    let (files, old) = crate::replay::carry_in(&fix, &repo, "build", "main").unwrap();

    assert_eq!(files, ["rows.txt"]);
    assert_eq!(old, tip);
    assert_eq!(git_in(&repo, &["rev-parse", "build"]), head);
    let base = crate::replay::base_of(&repo, "build", &head).unwrap();
    assert_eq!((base.sha.as_str(), base.recorded), (head.as_str(), true));
    fs::write(fix.join("rows.txt"), "both\n").unwrap();
    git_in(&fix, &["add", "rows.txt"]);
    git_in(
        &fix,
        &["-c", "core.editor=true", "cherry-pick", "--continue"],
    );
    assert_eq!(git_in(&repo, &["log", "-1", "--format=%P", "build"]), head);
    assert_eq!(
        git_in(&repo, &["log", "-1", "--format=%s", "build"]),
        "Grow the orchard"
    );
    assert!(!crate::replay::holds_head(&repo, "build", &head));
}

fn queued(id: &str, priority: &str, at: &str) -> Row {
    Row {
        priority: priority.into(),
        ..claim(id, "to land", Some((Stage::Queued, at, None)))
    }
}

#[test]
fn test_a_batch_takes_builds_by_item_priority_then_by_when_they_were_queued() {
    let rows = [
        queued("T1", "normal", "2026-01-01T00:00:00Z"),
        queued("T2", "normal", "2026-01-01T00:00:01Z"),
        queued("T3", "critical", "2026-01-01T00:00:02Z"),
        queued("T4", "low", "2026-01-01T00:00:00Z"),
        queued("T5", "high", "2026-01-01T00:00:03Z"),
    ];
    assert_eq!(
        ids(&batch(&rows, 9, |_| true, &[])),
        ["T3", "T5", "T1", "T2", "T4"]
    );
    assert_eq!(ids(&batch(&rows, 1, |_| true, &[])), ["T3"]);
}

#[test]
fn test_a_build_put_first_goes_ahead_of_a_critical_one() {
    let rows = [
        queued("T1", "critical", "2026-01-01T00:00:00Z"),
        queued("T2", "normal", "2026-01-01T00:00:01Z"),
        queued("T3", "normal", "2026-01-01T00:00:00Z"),
    ];
    let first = ["T2".to_string(), "T9".to_string()];
    assert_eq!(ids(&batch(&rows, 9, |_| true, &first)), ["T2", "T1", "T3"]);
}

#[test]
fn test_while_the_head_is_red_one_build_is_gated_at_a_time_and_none_twice_on_one_head() {
    let rows = [
        queued("T1", "normal", "2026-01-01T00:00:00Z"),
        queued("T2", "high", "2026-01-01T00:00:01Z"),
        queued("T3", "normal", "2026-01-01T00:00:02Z"),
    ];
    let mut red = Red {
        head: "abc".into(),
        paths: vec!["area/x".into()],
        item: "B7".into(),
        tried: vec!["T2".into()],
    };
    assert_eq!(ids(&pick(&rows, 6, |_| true, &[], Some(&red))), ["T1"]);
    red.tried.push("T1".into());
    assert_eq!(ids(&pick(&rows, 6, |_| true, &[], Some(&red))), ["T3"]);
    red.tried.push("T3".into());
    assert_eq!(
        ids(&pick(&rows, 6, |_| true, &[], Some(&red))),
        Vec::<&str>::new()
    );
    assert_eq!(
        ids(&pick(&rows, 6, |_| true, &[], None)),
        ["T2", "T1", "T3"]
    );
}

#[test]
fn test_a_head_verdict_is_cached_by_head_and_path_set_whatever_the_order() {
    let a = verdict_name("abc", &["b".to_string(), "a".to_string()]);
    let b = verdict_name("abc", &["a".to_string(), "b".to_string(), "a".to_string()]);
    assert_eq!(a, b);
    assert_ne!(a, verdict_name("abd", &["a".to_string(), "b".to_string()]));
    assert_ne!(a, verdict_name("abc", &["a".to_string()]));
    assert!(a.starts_with("abc-"), "{a}");
}

#[test]
fn test_a_kept_pass_covers_a_subset_of_its_paths_and_a_canary_pass_covers_any() {
    let p = |v: &[&str]| v.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
    let kept = vec![
        (
            verdict_name("abc", &p(&["a", "b"])),
            pass_record(&p(&["a", "b"])),
        ),
        (verdict_name("abd", &p(&["a"])), "fail\nlog".to_string()),
    ];
    assert_eq!(kept_verdict("abc", &p(&["a"]), &kept), Kept::Pass);
    assert_eq!(kept_verdict("abc", &p(&["b", "a"]), &kept), Kept::Pass);
    assert_eq!(kept_verdict("abc", &p(&["a", "c"]), &kept), Kept::Nothing);
    assert_eq!(kept_verdict("abe", &p(&["a"]), &kept), Kept::Nothing);
    assert_eq!(
        kept_verdict("abd", &p(&["a"]), &kept),
        Kept::Fail("log".to_string())
    );
    assert_eq!(kept_verdict("abd", &p(&["a", "b"]), &kept), Kept::Nothing);
    let kept = vec![(canary_verdict_name("abc"), CANARY_PASS.to_string())];
    assert_eq!(kept_verdict("abc", &p(&["z"]), &kept), Kept::Pass);
    assert_eq!(kept_verdict("abd", &p(&["z"]), &kept), Kept::Nothing);
}

#[test]
fn test_the_red_line_names_the_head_the_paths_and_the_item_that_fixes_it() {
    let red = Red {
        head: "abc1234".into(),
        paths: vec!["area/x".into(), "area/y".into()],
        item: "B7".into(),
        tried: Vec::new(),
    };
    let line = red_line(&red);
    for word in ["abc1234", "area/x", "B7", "docket land --first B7"] {
        assert!(line.contains(word), "{line}");
    }
}

#[test]
fn test_the_red_lines_are_read_from_each_gate_run_directory_of_the_project() {
    let root = tempfile::tempdir().unwrap();
    let dir = run_dir(root.path(), "o/p", Path::new("/src/p"));
    std::fs::create_dir_all(&dir).unwrap();
    assert_eq!(red_lines(root.path(), "o/p"), Vec::<String>::new());
    let red = Red {
        head: "abc1234".into(),
        paths: vec!["area/x".into()],
        item: "B7".into(),
        tried: Vec::new(),
    };
    save_red(&dir, Some(&red));
    assert_eq!(red_lines(root.path(), "o/p"), [red_line(&red)]);
    save_red(&dir, None);
    assert_eq!(red_lines(root.path(), "o/p"), Vec::<String>::new());
}

#[test]
fn test_a_canary_run_has_its_own_directory_beside_the_gate_runs() {
    let gate = run_dir(Path::new("/s"), "o/p", Path::new("/home/x/src/p"));
    let canary = sibling_of(&gate, ".canary-");
    assert_ne!(gate, canary);
    assert_eq!(gate.parent(), canary.parent());
    assert!(
        canary
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with(".canary-")
    );
}

#[test]
fn test_two_heads_landing_during_one_canary_leave_one_more_queued_on_the_newest() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("canary");
    assert_eq!(take_canary(&dir), None);
    assert_eq!(queue_canary(&dir, "aaa").unwrap(), None);
    assert_eq!(queue_canary(&dir, "bbb").unwrap().as_deref(), Some("aaa"));
    assert_eq!(queue_canary(&dir, "ccc").unwrap().as_deref(), Some("bbb"));
    assert_eq!(
        take_canary(&dir),
        Some(Queued {
            head: "ccc".to_string(),
            replaced: Some("bbb".to_string())
        })
    );
    assert_eq!(take_canary(&dir), None);
    queue_canary(&dir, "ddd").unwrap();
    assert_eq!(queue_canary(&dir, "ddd").unwrap(), None);
    assert_eq!(take_canary(&dir).unwrap().replaced, None);
}

#[test]
fn test_a_canary_runs_the_fact_in_the_worktree_and_keeps_its_whole_log() {
    let tmp = tempfile::tempdir().unwrap();
    let tree = tmp.path().join("tree");
    fs::create_dir_all(&tree).unwrap();
    let log = tmp.path().join("logs").join("canary.log");
    let command = "echo \"head $DOCKET_LAND_BASE\"; test ! -e broken || { echo 'broken is here' >&2; exit 3; }";
    assert_eq!(
        run_canary(command, &tree, "abc", &log, &tree.join("lanes")),
        Ok(())
    );
    fs::write(tree.join("broken"), "").unwrap();
    let why = run_canary(command, &tree, "def", &log, &tree.join("lanes")).unwrap_err();
    assert!(why.contains("broken is here"), "{why}");
    assert!(why.contains(&log.display().to_string()), "{why}");
    assert!(fs::read_to_string(&log).unwrap().contains("head def"));
}

fn open_item(item: &str, blocks: &[&str]) -> CanaryItem {
    CanaryItem {
        item: item.into(),
        blocks: blocks.iter().map(|b| (*b).to_string()).collect(),
    }
}

fn blocks(of: &[&str]) -> Vec<String> {
    of.iter().map(|b| (*b).to_string()).collect()
}

#[test]
fn test_a_failing_canary_with_no_open_item_files_one_and_a_pass_drops_what_is_open() {
    let none = CanaryRecord::default();
    assert_eq!(
        canary_step(&none, Some(blocks(&["error: x"]))),
        CanaryStep::File(blocks(&["error: x"]))
    );
    assert_eq!(canary_step(&none, None), CanaryStep::Pass);
    let mut record = CanaryRecord::default();
    assert_eq!(record_pass(&mut record, "bbb"), Vec::new());
    assert_eq!(record.passed.as_deref(), Some("bbb"));
    let open = CanaryRecord {
        passed: Some("aaa".into()),
        items: vec![open_item("B7", &["error: x"])],
    };
    assert_eq!(canary_step(&open, None), CanaryStep::Pass);
}

#[test]
fn test_a_failure_whose_blocks_differ_from_every_open_item_files_another() {
    let open = CanaryRecord {
        passed: None,
        items: vec![open_item("B7", &["error: x"])],
    };
    assert_eq!(
        canary_step(&open, Some(blocks(&["error: x"]))),
        CanaryStep::Nothing
    );
    assert_eq!(
        canary_step(&open, Some(blocks(&["error: y"]))),
        CanaryStep::File(blocks(&["error: y"]))
    );
}

#[test]
fn test_a_canary_failure_leaves_the_gate_red_state_alone_and_builds_keep_batching() {
    let rows = [
        queued("T1", "normal", "2026-01-01T00:00:00Z"),
        queued("T2", "normal", "2026-01-01T00:00:01Z"),
        queued("T3", "normal", "2026-01-01T00:00:02Z"),
    ];
    let tmp = tempfile::tempdir().unwrap();
    assert_eq!(load_red(tmp.path()), None);
    let record = CanaryRecord::default();
    assert!(matches!(
        canary_step(&record, Some(blocks(&["error: x"]))),
        CanaryStep::File(_)
    ));
    assert_eq!(ids(&pick(&rows, 6, |_| true, &[], None)).len(), 3);
}

#[test]
fn test_the_failing_blocks_of_a_log_are_its_failure_lines_sorted_and_once_each() {
    let log = "running\n  error[E1]: b\ntest a ... FAILED\nerror[E1]: b\nok\n";
    assert_eq!(
        failing_blocks(log),
        blocks(&["error[E1]: b", "test a ... FAILED"])
    );
    assert_eq!(failing_blocks("one\ntwo\n\n"), blocks(&["two"]));
}

#[test]
fn test_a_failure_that_differs_only_in_the_summary_figures_files_nothing_more() {
    let first = "test a ... FAILED\ntest result: FAILED. 35 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 11.75s\n";
    let second = "test a ... FAILED\ntest result: FAILED. 36 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 9.68s\n";
    assert_eq!(failing_blocks(first), failing_blocks(second));
    let open = CanaryRecord {
        passed: None,
        items: vec![CanaryItem {
            item: "B7".into(),
            blocks: failing_blocks(first),
        }],
    };
    assert_eq!(
        canary_step(&open, Some(failing_blocks(second))),
        CanaryStep::Nothing
    );
}

#[test]
fn test_the_items_closed_with_the_commits_between_two_heads_are_named() {
    let ledger = "T1 abc1234\nT2 def5678 extra\nT3 9999999\n";
    let commits = "abc1234 Add a thing\n9999999 Other\n";
    assert_eq!(closed_with(ledger, commits), ["T1", "T3"]);
}

#[test]
fn test_the_canary_body_names_the_commits_since_the_last_pass_and_not_one_at_a_time() {
    let body = canary_body(
        "bbbbbbbbb",
        Some("aaaaaaaaa"),
        "main",
        "error: x",
        "ccc1111 Add thing",
        &["T9".to_string()],
    );
    for word in ["aaaaaaa", "bbbbbbb", "ccc1111 Add thing", "T9", "error: x"] {
        assert!(body.contains(word), "{body}");
    }
    assert!(!body.contains("one at a time"), "{body}");
}

#[test]
fn test_one_build_whose_replayed_tree_is_the_gated_tree_takes_the_jobs_verdict() {
    assert!(takes_jobs_verdict(1, "aaa", Some("aaa")));
    assert!(!takes_jobs_verdict(1, "aaa", Some("bbb")));
    assert!(!takes_jobs_verdict(1, "aaa", None));
    assert!(!takes_jobs_verdict(2, "aaa", Some("aaa")));
}

fn diff3(ours: &str, base: &str, theirs: &str) -> String {
    format!("<<<<<<< ours\n{ours}||||||| base\n{base}=======\n{theirs}>>>>>>> theirs\n")
}

#[test]
fn test_two_whole_items_appended_at_one_point_are_kept_ours_then_theirs() {
    let text = format!(
        "fn a() {{}}\n\n{}",
        diff3("fn b() {\n    1;\n}\n", "", "fn c() {\n    2;\n}\n")
    );
    assert_eq!(
        settle_appended(&text).as_deref(),
        Some("fn a() {}\n\nfn b() {\n    1;\n}\nfn c() {\n    2;\n}\n")
    );
}

#[test]
fn test_a_conflict_with_a_base_or_a_partial_item_is_not_settled() {
    assert_eq!(settle_appended(&diff3("x\n", "old\n", "y\n")), None);
    assert_eq!(
        settle_appended(&diff3("fn b() {\n", "", "fn c() {}\n")),
        None
    );
    assert_eq!(settle_appended(&diff3("", "", "fn c() {}\n")), None);
}

#[test]
fn test_every_hunk_of_a_file_must_qualify() {
    let text = format!(
        "{}mid\n{}",
        diff3("fn b() {}\n", "", "fn c() {}\n"),
        diff3("fn d() {}\n", "edit\n", "fn e() {}\n")
    );
    assert_eq!(settle_appended(&text), None);
}

#[test]
fn test_a_build_whose_replay_changes_no_file_is_unchanged_and_leaves_the_head_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = repo_at(&tmp.path().join("orchard"));
    commit_file(&repo, "rows.txt", "one\n", "Lay out rows");
    build_on(&repo, "plums.txt", "blue\n");
    let tip = git_in(&repo, &["rev-parse", "build"]);
    git_in(&repo, &["merge", "-q", "--ff-only", &tip]);
    crate::replay::record(&repo, "build", &tip).unwrap();
    let batch = batch_tree(&repo, &tmp.path().join("batch"));

    let got = crate::replay::replay(&batch, &repo, "build", &tip, "Grow the orchard").unwrap();

    assert!(matches!(got, crate::replay::Replayed::Unchanged), "{got:?}");
    assert_eq!(git_in(&batch, &["rev-parse", "HEAD"]), tip);
}

#[test]
fn test_a_second_rebase_after_an_unfinished_one_replays_the_recorded_old_tip() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = repo_at(&tmp.path().join("orchard"));
    commit_file(&repo, "rows.txt", "one\n", "Lay out rows");
    build_on(&repo, "rows.txt", "job\n");
    let tip = git_in(&repo, &["rev-parse", "build"]);
    let head = commit_file(&repo, "rows.txt", "head\n", "Rename the row");
    let first = tmp.path().join("first");
    git_in(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            &first.display().to_string(),
            "build",
        ],
    );
    let (files, _) = crate::replay::carry_in(&first, &repo, "build", "main").unwrap();
    assert_eq!(files, ["rows.txt"]);
    git_in(
        &repo,
        &[
            "worktree",
            "remove",
            "--force",
            &first.display().to_string(),
        ],
    );
    assert_eq!(git_in(&repo, &["rev-parse", "build"]), head);
    let second = tmp.path().join("second");
    git_in(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            &second.display().to_string(),
            "build",
        ],
    );

    let (files, old) = crate::replay::carry_in(&second, &repo, "build", "main").unwrap();

    assert_eq!(files, ["rows.txt"]);
    assert_eq!(old, tip);
}

#[test]
fn test_only_a_build_in_the_conflict_stage_gets_a_conflict_line() {
    let mut conflicted = claim(
        "T4",
        "to land",
        Some((Stage::Conflict, "2026-10-29T11:00:00Z", None)),
    );
    conflicted.claim_land.as_mut().unwrap().note = Some("a.rs, b.rs".into());
    let rows = [
        claim(
            "T3",
            "to land",
            Some((Stage::GateFailed, "2026-10-29T11:00:00Z", None)),
        ),
        conflicted,
        claim("T5", "to land", None),
    ];
    assert_eq!(
        conflict_lines(&rows),
        ["T4 conflicts in a.rs, b.rs: docket rebase T4"]
    );
}

#[test]
fn test_a_build_branch_still_at_its_base_holds_no_change() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = repo_at(&tmp.path().join("orchard"));
    commit_file(&repo, "apples.txt", "red\n", "Plant apples");
    git_in(&repo, &["branch", "bare"]);
    crate::replay::record(&repo, "bare", &git_in(&repo, &["rev-parse", "main"])).unwrap();
    build_on(&repo, "plums.txt", "blue\n");

    assert!(!crate::replay::holds_change(&repo, "bare", "main"));
    assert!(crate::replay::holds_change(&repo, "build", "main"));
}
