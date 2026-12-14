//! Scenario: an item is anchored at one commit of a checkout, then the checkout moves on, by plain
//! commits or by a squash that drops the anchored commit.
//! Expected behaviour: the diff decides while the checkout holds the commit; once it does not, the
//! stored text does, through the squash map or on its own.

use std::fs;
use std::path::Path;
use std::process::Command;

use docket_core::anchor::rewrite;

use super::*;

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

const KILN: &str = "fn fire() {\n    heat();\n    hold();\n    vent();\n    cool();\n}\n";
const BODY: &str = "**Evidence.** `src/kiln.rs:3` holds the heat.";

fn repo(dir: &Path) {
    fs::create_dir_all(dir.join("src")).unwrap();
    git_in(dir, &["init", "-q", "-b", "main"]);
}

fn commit(dir: &Path, path: &str, text: &str, message: &str) -> String {
    fs::write(dir.join(path), text).unwrap();
    git_in(dir, &["add", "-A"]);
    git_in(dir, &["commit", "-q", "-m", message]);
    git_in(dir, &["rev-parse", "HEAD"])
}

/// A checkout with `src/kiln.rs` at its first commit, and the item anchored there.
fn anchored(dir: &Path) -> Recorded {
    repo(dir);
    commit(dir, "src/kiln.rs", KILN, "first");
    let cites = vec![("src/kiln.rs".to_string(), Some(3), None)];
    record(dir, ".", &cites).unwrap()
}

fn words(r: &Report) -> Vec<Drift> {
    r.checked.iter().map(|c| c.drift.clone()).collect()
}

#[test]
fn test_lines_inserted_above_are_shifted_and_the_fix_rewrites_the_body() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let a = anchored(dir);
    assert_eq!(a.cites[0].lines, vec!["    hold();"]);
    commit(dir, "src/kiln.rs", &format!("// a\n// b\n{KILN}"), "above");
    let r = check(dir, ".", &a.sha, "t", &a.cites, None).unwrap();
    assert_eq!(r.basis, Basis::Diff);
    assert_eq!(words(&r), vec![Drift::Shifted { to: 5 }]);
    let (body, n) = rewrite(BODY, &moves(&a.cites, &r.checked));
    assert_eq!(body, "**Evidence.** `src/kiln.rs:5` holds the heat.");
    assert_eq!(n, 1);
}

#[test]
fn test_the_cited_line_edited_is_changed() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let a = anchored(dir);
    commit(dir, "src/kiln.rs", &KILN.replace("hold", "rest"), "edit");
    let r = check(dir, ".", &a.sha, "t", &a.cites, None).unwrap();
    assert_eq!(words(&r), vec![Drift::Changed]);
}

#[test]
fn test_the_file_renamed_is_gone_naming_the_new_path() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let a = anchored(dir);
    git_in(dir, &["mv", "src/kiln.rs", "src/oven.rs"]);
    git_in(
        dir,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "-m",
            "mv",
        ],
    );
    let r = check(dir, ".", &a.sha, "t", &a.cites, None).unwrap();
    assert_eq!(
        words(&r),
        vec![Drift::Gone {
            renamed: Some("src/oven.rs".into())
        }]
    );
}

/// The anchored history squashed away: a checkout of one commit holding the tree the old one
/// reached, two lines inserted above the cited one.
fn squashed(dir: &Path) -> String {
    repo(dir);
    commit(
        dir,
        "src/kiln.rs",
        &format!("// a\n// b\n{KILN}"),
        "squashed",
    )
}

#[test]
fn test_a_squash_that_dropped_the_commit_is_resolved_through_the_map_by_the_stored_text() {
    let tmp = tempfile::tempdir().unwrap();
    let a = anchored(&tmp.path().join("old"));
    let dir = tmp.path().join("new");
    let into = squashed(&dir);
    let r = check(&dir, ".", &a.sha, "t", &a.cites, Some(&into)).unwrap();
    assert_eq!(r.basis, Basis::Squashed(into));
    assert_eq!(words(&r), vec![Drift::Shifted { to: 5 }]);
    assert_eq!(r.fell_back, None);
}

#[test]
fn test_a_squash_with_no_map_is_decided_by_the_stored_text_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let a = anchored(&tmp.path().join("old"));
    let dir = tmp.path().join("new");
    squashed(&dir);
    let r = check(&dir, ".", &a.sha, "t", &a.cites, None).unwrap();
    assert_eq!(r.basis, Basis::Text);
    assert_eq!(words(&r), vec![Drift::Shifted { to: 5 }]);
    commit(
        &dir,
        "src/kiln.rs",
        "fn other() {\n    hold();\n}\n",
        "rewrite",
    );
    let r = check(&dir, ".", &a.sha, "t", &a.cites, None).unwrap();
    assert_eq!(words(&r), vec![Drift::Relocated { to: 2 }]);
}

#[test]
fn test_a_citation_with_no_stored_text_falls_back_to_the_last_commit_before_the_anchor() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    repo(dir);
    commit(dir, "src/kiln.rs", KILN, "first");
    let first = git_in(dir, &["rev-parse", "HEAD"]);
    let textless = Cited {
        path: "src/kiln.rs".into(),
        line: Some(3),
        blob: Some("b".into()),
        ..Cited::default()
    };
    commit(dir, "src/kiln.rs", &format!("// a\n{KILN}"), "above");
    let gone = "0123456789abcdef0123456789abcdef01234567";
    let cites = std::slice::from_ref(&textless);
    let r = check(dir, ".", gone, "2099-01-01T00:00:00Z", cites, None).unwrap();
    assert_eq!(
        r.fell_back.as_deref(),
        Some(git_in(dir, &["rev-parse", "HEAD"]).as_str())
    );
    assert_eq!(words(&r), vec![Drift::Unchanged]);
    let r = check(dir, ".", gone, "t", cites, Some(&first)).unwrap();
    assert_eq!(r.fell_back.as_deref(), Some(first.as_str()));
    assert_eq!(words(&r), vec![Drift::Shifted { to: 4 }]);
}

#[test]
fn test_recording_names_uncommitted_cited_paths_and_refuses_a_directory_that_is_no_checkout() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("co");
    anchored(&dir);
    fs::write(dir.join("src/kiln.rs"), "changed\n").unwrap();
    let cites = vec![("src/kiln.rs".to_string(), Some(3), None)];
    let again = record(&dir, ".", &cites).unwrap();
    assert_eq!(again.dirty, vec!["src/kiln.rs"]);
    assert_eq!(again.cites[0].lines, vec!["    hold();"]);
    let plain = tmp.path().join("plain");
    fs::create_dir_all(&plain).unwrap();
    assert!(
        record(&plain, ".", &cites)
            .unwrap_err()
            .ends_with("is no git checkout, so nothing can be anchored to it")
    );
}

#[test]
fn test_a_repository_under_the_root_reads_its_citations_without_its_directory() {
    assert_eq!(in_repo("app", "app/src/kiln.rs"), "src/kiln.rs");
    assert_eq!(in_repo(".", "app/src/kiln.rs"), "app/src/kiln.rs");
    assert_eq!(in_repo("app", "src/kiln.rs"), "src/kiln.rs");
}
