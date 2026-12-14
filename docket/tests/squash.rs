//! Scenario: a work branch where two plans landed as interleaved merges above the remote ref it is
//! pushed to, and a project that names that remote ref.
//! Expected behaviour: `docket squash` proposes one commit per cut point and rewrites the work
//! branch in place into them, only from messages that pass the private guard, with the same final
//! tree, the old tip kept under a hidden ref and every close sha moved onto its group's commit. It
//! records what it wrote and never pushes.

mod common;

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use common::{Server, serve};

struct Repo {
    _tmp: tempfile::TempDir,
    dir: std::path::PathBuf,
    config: std::path::PathBuf,
    server: Server,
    /// The work branch's tip before any squash.
    tip: String,
    /// The remote ref the first published commit sits on.
    base: String,
    /// The first-parent merges of the work branch, oldest first.
    merges: Vec<String>,
}

fn sh(cwd: &Path, line: &str) -> String {
    let out = Command::new("sh")
        .arg("-c")
        .arg(line)
        .current_dir(cwd)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{line}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// One job branch off `main` with a file, merged back at `at` with a merge commit.
fn land(dir: &Path, name: &str, at: &str) -> String {
    sh(dir, &format!("git checkout -q -b {name} main"));
    fs::write(dir.join(format!("{name}.txt")), name).unwrap();
    sh(
        dir,
        &format!("git add -A && git commit -q -m 'add {name}' && git checkout -q main"),
    );
    sh(
        dir,
        &format!(
            "GIT_COMMITTER_DATE={at} GIT_AUTHOR_DATE={at} git merge -q --no-ff -m 'merge {name}' {name}"
        ),
    );
    sh(dir, &format!("git rev-parse {name}"))
}

impl Repo {
    fn new() -> Self {
        Self::publishing("origin/main")
    }

    fn publishing(publish: &str) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("kiln");
        let config = tmp.path().join("config");
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir_all(config.join("docket")).unwrap();
        sh(&dir, "git init -q -b main");
        sh(&dir, "git config user.name 'Kiln Keeper'");
        sh(&dir, "git config user.email keeper@example.com");
        fs::write(dir.join("README"), "kiln").unwrap();
        sh(&dir, "git add -A && git commit -q -m start");
        let base = sh(&dir, "git rev-parse HEAD");
        sh(
            &dir,
            &format!("git update-ref refs/remotes/origin/main {base}"),
        );
        let closes: Vec<String> = [
            ("t1", "2026-02-01T10:00:00+00:00"),
            ("t2", "2026-02-02T10:00:00+00:00"),
            ("t3", "2026-02-03T10:00:00+00:00"),
            ("t4", "2026-02-04T10:00:00+00:00"),
        ]
        .iter()
        .map(|(n, at)| land(&dir, n, at))
        .collect();
        let merges = sh(
            &dir,
            "git rev-list --first-parent --reverse origin/main..main",
        )
        .lines()
        .map(str::to_string)
        .collect();
        let seed = format!(
            r#"
INSERT INTO projects (slug, skills, integration_ref, created_at, updated_at) VALUES
  ('acme/kiln',
   '{{"owner":"Ada Lovelace","publish":"{publish}"}}', 'main', 'c', 'u');
INSERT INTO areas (id, project, name, description, position, priority) VALUES (1, 'acme/kiln', 'firing', '', 1, NULL);
INSERT INTO items (rid, project, key, num, title, state, body, type, opened_at, updated_at, resolution, parent_rid, area_id) VALUES
  (1, 'acme/kiln', 'A', 1, 'Fire the first bowls', 'done', '', 'plan', 'o', 'u', 'fired', NULL, 1),
  (2, 'acme/kiln', 'A', 2, 'Glaze the platters', 'done', '', 'plan', 'o', 'u', 'glazed', NULL, 1),
  (3, 'acme/kiln', 'T', 1, 'Stack the firewood', 'done', '', 'task', 'o', 'u', '{} stacked', 1, 1),
  (4, 'acme/kiln', 'T', 2, 'Mix the slip', 'done', '', 'task', 'o', 'u', 'mixed at {}', 2, 1),
  (5, 'acme/kiln', 'T', 3, 'Light the burner', 'done', '', 'task', 'o', 'u', '{} lit', 1, 1),
  (6, 'acme/kiln', 'T', 4, 'Dip the platters', 'done', '', 'task', 'o', 'u', '{} dipped', 2, 1),
  (7, 'acme/kiln', 'T', 5, 'Sweep the floor', 'open', '', 'task', 'o', 'u', NULL, NULL, 1);
INSERT INTO items (rid, project, key, num, title, state, body, type, opened_at, updated_at, resolution, parent_rid, area_id)
  SELECT 100 + n, 'acme/kiln', 'T', 100 + n, 'Fire batch ' || n, 'done', '', 'task', 'o', 'u', 'fired', NULL, 1
  FROM generate_series(1, 1200) AS n;
"#,
            &closes[0][..10],
            &closes[1][..10],
            &closes[2][..10],
            &closes[3][..10]
        );
        let server = serve(
            Box::leak(seed.into_boxed_str()),
            "alpha owner key-owner\nbeta agent key-agent",
        );
        let tip = sh(&dir, "git rev-parse main");
        Repo {
            _tmp: tmp,
            dir,
            config,
            server,
            tip,
            base,
            merges,
        }
    }

    fn squash(&self, args: &[&str]) -> Output {
        squash(&self.dir, &self.config, &self.server, args)
    }

    fn messages(&self, lines: &str) -> String {
        messages(&self.dir, lines)
    }

    /// The work branch, unchanged since the repository was made.
    fn untouched(&self) -> bool {
        sh(&self.dir, "git rev-parse main") == self.tip
            && sh(&self.dir, "git for-each-ref refs/docket/squashed").is_empty()
    }

    /// The squashed commits above the remote ref, oldest first.
    fn chain(&self) -> Vec<String> {
        chain(&self.dir, "main")
    }
}

fn chain(dir: &Path, branch: &str) -> Vec<String> {
    sh(
        dir,
        &format!("git rev-list --first-parent --reverse origin/main..{branch}"),
    )
    .lines()
    .map(str::to_string)
    .collect()
}

/// The gate-run lock file of the checkout at `dir`, under the job state `state`.
fn lock_file(dir: &Path, state: &Path) -> std::path::PathBuf {
    let common = sh(dir, "git rev-parse --path-format=absolute --git-common-dir");
    let checkout = Path::new(&common).parent().unwrap().display().to_string();
    let name: String = checkout
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect();
    state
        .join("acme-kiln")
        .join(format!(".land-{}", name.trim_matches('-')))
}

fn squash(dir: &Path, config: &Path, server: &Server, args: &[&str]) -> Output {
    common::docket_command()
        .args(["-p", "acme/kiln", "squash"])
        .args(args)
        .current_dir(dir)
        .env("XDG_CONFIG_HOME", config)
        .env("DOCKET_SERVER", format!("http://{}", server.addr))
        .env("DOCKET_KEY", "key-owner")
        .env("USER", "nobody-in-particular")
        .env("HOME", config.parent().unwrap())
        .env("DOCKET_PROJECT", "acme/kiln")
        .env("DOCKET_JOB_STATE", config.join("state"))
        .output()
        .unwrap()
}

fn messages(dir: &Path, lines: &str) -> String {
    let path = dir.join("../messages.txt");
    fs::write(&path, lines).unwrap();
    path.to_string_lossy().into_owned()
}

fn resolution(r: &Repo, id: &str) -> String {
    let shown = docket(r, &["--json", "show", id]);
    let shown: serde_json::Value = serde_json::from_str(&shown).unwrap();
    shown["resolution"].as_str().unwrap_or_default().to_string()
}

#[test]
fn test_without_messages_each_proposed_commit_is_printed_and_nothing_is_written() {
    let r = Repo::new();
    let out = r.squash(&[]);
    assert!(out.status.success(), "{}", text(&out));
    let said = text(&out);
    // The plans finish at the third and fourth merges.
    assert!(said.contains(&r.merges[2]), "{said}");
    assert!(said.contains(&r.merges[3]), "{said}");
    assert!(!said.contains(&r.merges[1]), "{said}");
    for want in ["A1", "A2", "Stack the firewood", "Dip the platters"] {
        assert!(said.contains(want), "{want}: {said}");
    }
    assert!(r.untouched());
}

#[test]
fn test_two_messages_rewrite_the_work_branch_in_place_while_an_item_is_claimed() {
    let r = Repo::new();
    docket(&r, &["--branch", "hand/t5", "start", "T5"]);
    let file = r.messages("Fire the first bowls\nGlaze the platters\n");
    let out = r.squash(&["--messages", &file]);
    assert!(out.status.success(), "{}", text(&out));

    let chain = r.chain();
    assert_eq!(chain.len(), 2, "{chain:?}");
    assert_eq!(sh(&r.dir, &format!("git rev-parse {}^", chain[0])), r.base);
    assert_eq!(
        sh(&r.dir, &format!("git rev-parse {}^", chain[1])),
        chain[0]
    );
    for (commit, snapshot) in chain.iter().zip([&r.merges[2], &r.merges[3]]) {
        assert_eq!(
            sh(&r.dir, &format!("git rev-parse {commit}^{{tree}}")),
            sh(&r.dir, &format!("git rev-parse {snapshot}^{{tree}}"))
        );
        for field in ["%cI", "%aI"] {
            assert_eq!(
                sh(&r.dir, &format!("git log -1 --format={field} {commit}")),
                sh(&r.dir, &format!("git log -1 --format=%cI {snapshot}"))
            );
        }
        assert_eq!(
            sh(&r.dir, &format!("git log -1 --format='%an <%ae>' {commit}")),
            "Kiln Keeper <keeper@example.com>"
        );
    }
    assert_eq!(
        sh(&r.dir, &format!("git log -1 --format=%s {}", chain[0])),
        "Fire the first bowls"
    );
    assert_eq!(
        sh(
            &r.dir,
            "git for-each-ref --format='%(objectname)' refs/docket/squashed/"
        ),
        r.tip,
        "the old tip is kept under a hidden ref"
    );
    assert_eq!(sh(&r.dir, "git branch --list shelf"), "", "no second ref");
    assert_eq!(
        sh(&r.dir, "git status --porcelain"),
        "",
        "the checkout on the work branch is left clean"
    );
    for (id, commit) in [("T1", &chain[0]), ("T3", &chain[0]), ("T4", &chain[1])] {
        let shown = resolution(&r, id);
        assert!(
            shown.starts_with(&commit[..10]),
            "{id} is moved onto its group's commit: {shown}"
        );
    }
    let said = text(&out);
    assert!(said.contains("git push origin main:main"), "{said}");

    // The publications are recorded: the next squash starts after them.
    let again = r.squash(&[]);
    assert!(again.status.success(), "{}", text(&again));
    assert!(
        text(&again).contains("nothing to publish"),
        "{}",
        text(&again)
    );
}

#[test]
fn test_the_old_two_word_publish_fact_squashes_onto_its_second_word() {
    let r = Repo::publishing("shelf origin/main");
    let file = r.messages("Fire the first bowls\nGlaze the platters\n");
    let out = r.squash(&["--messages", &file]);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(r.chain().len(), 2);
    assert_eq!(sh(&r.dir, "git branch --list shelf"), "");
}

#[test]
fn test_a_message_citing_an_item_or_a_job_branch_is_refused_and_nothing_is_written() {
    let r = Repo::new();
    for cited in ["Close T1 for good", "Merge lead/t1-123 in"] {
        let file = r.messages(&format!("{cited}\nGlaze the platters\n"));
        let out = r.squash(&["--messages", &file]);
        assert!(!out.status.success(), "{}", text(&out));
        assert!(text(&out).contains("message 1"), "{}", text(&out));
        assert!(r.untouched());
    }
}

#[test]
fn test_a_message_naming_an_agent_tool_is_refused_and_nothing_is_written() {
    let r = Repo::new();
    let file = r.messages("Fire the first bowls, generated with Claude\nGlaze the platters\n");
    let out = r.squash(&["--messages", &file]);
    assert!(!out.status.success(), "{}", text(&out));
    assert!(text(&out).contains("message 1"), "{}", text(&out));
    assert!(r.untouched());
}

#[test]
fn test_a_published_diff_adding_an_agent_instructions_file_is_refused_and_nothing_is_written() {
    let mut r = Repo::new();
    sh(&r.dir, "git checkout -q -b t5 main");
    fs::write(r.dir.join("AGENTS.md"), "rules\n").unwrap();
    sh(
        &r.dir,
        "git add -A && git commit -q -m notes && git checkout -q main",
    );
    sh(&r.dir, "git merge -q --no-ff -m 'merge t5' t5");
    r.tip = sh(&r.dir, "git rev-parse main");
    let file = r.messages("Fire the first bowls\nGlaze the platters\nAdd the notes\n");
    let out = r.squash(&["--messages", &file]);
    assert!(!out.status.success(), "{}", text(&out));
    assert!(text(&out).contains("AGENTS.md"), "{}", text(&out));
    assert!(r.untouched());
}

#[test]
fn test_a_message_count_that_differs_from_the_commit_count_is_refused() {
    let r = Repo::new();
    let file = r.messages("Fire the first bowls\n");
    let out = r.squash(&["--messages", &file]);
    assert!(!out.status.success(), "{}", text(&out));
    assert!(r.untouched());
}

#[test]
fn test_a_published_diff_carrying_a_private_name_is_refused_and_nothing_is_written() {
    let mut r = Repo::new();
    // The owner's name is private; a file the job branch added carries it.
    sh(&r.dir, "git checkout -q -b t5 main");
    fs::write(r.dir.join("notes.txt"), "kept by Ada Lovelace\n").unwrap();
    sh(
        &r.dir,
        "git add -A && git commit -q -m notes && git checkout -q main",
    );
    sh(&r.dir, "git merge -q --no-ff -m 'merge t5' t5");
    r.tip = sh(&r.dir, "git rev-parse main");
    let file = r.messages("Fire the first bowls\nGlaze the platters\nAdd the notes\n");
    let out = r.squash(&["--messages", &file]);
    assert!(!out.status.success(), "{}", text(&out));
    assert!(text(&out).contains("Ada"), "{}", text(&out));
    assert!(r.untouched());
}

#[test]
fn test_a_squash_waits_for_a_gate_run_holding_the_lock_and_then_rewrites() {
    use std::os::fd::AsRawFd;
    let r = Repo::new();
    let dir = lock_file(&r.dir, &r.config.join("state"));
    fs::create_dir_all(&dir).unwrap();
    let held = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("lock"))
        .unwrap();
    // SAFETY: flock on a descriptor this test owns.
    assert_eq!(
        unsafe { libc::flock(held.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
    let file = r.messages("Fire the first bowls\nGlaze the platters\n");
    let mut squash = common::docket_command();
    squash
        .args(["-p", "acme/kiln", "squash", "--messages", &file])
        .current_dir(&r.dir)
        .env("XDG_CONFIG_HOME", &r.config)
        .env("DOCKET_SERVER", format!("http://{}", r.server.addr))
        .env("DOCKET_KEY", "key-owner")
        .env("USER", "nobody-in-particular")
        .env("HOME", r.config.parent().unwrap())
        .env("DOCKET_PROJECT", "acme/kiln")
        .env("DOCKET_JOB_STATE", r.config.join("state"))
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = squash.spawn().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !dir.join("squash").exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "the squash never asked for the lock"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(child.try_wait().unwrap().is_none(), "the squash waits");
    assert!(r.untouched());
    drop(held);
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(r.chain().len(), 2);
    assert!(!dir.join("squash").exists());
}

#[test]
fn test_the_pre_push_check_refuses_an_unsquashed_landing_on_the_work_branch_until_the_squash() {
    let r = Repo::new();
    let check =
        |reference: &str| r.squash(&["--pushed", reference, "--range", "origin/main..main"]);
    let refused = check("refs/heads/main");
    assert!(!refused.status.success(), "{}", text(&refused));
    assert!(
        text(&refused).contains("docket squash"),
        "{}",
        text(&refused)
    );
    assert!(check("refs/heads/elsewhere").status.success());
    let file = r.messages("Fire the first bowls\nGlaze the platters\n");
    assert!(r.squash(&["--messages", &file]).status.success());
    let allowed = check("refs/heads/main");
    assert!(allowed.status.success(), "{}", text(&allowed));
}

#[test]
fn test_a_work_branch_apart_from_the_remote_is_squashed_onto_it_and_the_remote_branch_follows() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("kiln");
    let config = tmp.path().join("config");
    fs::create_dir_all(&dir).unwrap();
    fs::create_dir_all(config.join("docket")).unwrap();
    sh(&dir, "git init -q -b main");
    sh(&dir, "git config user.name 'Kiln Keeper'");
    sh(&dir, "git config user.email keeper@example.com");
    fs::write(dir.join("README"), "kiln").unwrap();
    sh(&dir, "git add -A && git commit -q -m start");
    sh(&dir, "git checkout -q -b land");
    let mut snapshots = Vec::new();
    for (n, at) in [
        ("t1", "2026-02-01T10:00:00+00:00"),
        ("t2", "2026-02-02T10:00:00+00:00"),
        ("t3", "2026-02-03T10:00:00+00:00"),
    ] {
        fs::write(dir.join(format!("{n}.txt")), n).unwrap();
        sh(
            &dir,
            &format!("git add -A && GIT_COMMITTER_DATE={at} git commit -q -m 'land {n}'"),
        );
        snapshots.push(sh(&dir, "git rev-parse HEAD"));
    }
    // The old setup's publication: main carries the first landing's tree as a commit of its own.
    let published = sh(
        &dir,
        &format!(
            "git commit-tree {}^{{tree}} -p main -m 'Stack the firewood'",
            snapshots[0]
        ),
    );
    sh(&dir, &format!("git update-ref refs/heads/main {published}"));
    sh(
        &dir,
        &format!("git update-ref refs/remotes/origin/main {published}"),
    );
    let seed = format!(
        r#"
INSERT INTO projects (slug, skills, integration_ref, created_at, updated_at) VALUES
  ('acme/kiln', '{{"owner":"Ada Lovelace","publish":"main origin/main"}}', 'land', 'c', 'u');
INSERT INTO areas (id, project, name, description, position, priority) VALUES (1, 'acme/kiln', 'firing', '', 1, NULL);
INSERT INTO items (rid, project, key, num, title, state, body, type, opened_at, updated_at, resolution, parent_rid, area_id) VALUES
  (1, 'acme/kiln', 'A', 1, 'Fire the first bowls', 'done', '', 'plan', 'o', 'u', 'fired', NULL, 1),
  (2, 'acme/kiln', 'T', 1, 'Stack the firewood', 'done', '', 'task', 'o', 'u', '{} stacked', 1, 1),
  (3, 'acme/kiln', 'T', 2, 'Mix the slip', 'done', '', 'task', 'o', 'u', '{} mixed', 1, 1),
  (4, 'acme/kiln', 'T', 3, 'Light the burner', 'done', '', 'task', 'o', 'u', '{} lit', 1, 1);
INSERT INTO publications (project, published_sha, work_sha, created_at) VALUES
  ('acme/kiln', '{published}', '{}', '2026-02-01T11:00:00Z');
"#,
        &snapshots[0][..10],
        &snapshots[1][..10],
        &snapshots[2][..10],
        snapshots[0],
    );
    let server = serve(
        Box::leak(seed.into_boxed_str()),
        "alpha owner key-owner\nbeta agent key-agent",
    );
    let file = messages(&dir, "Fire the first bowls\n");
    let out = squash(&dir, &config, &server, &["--messages", &file]);
    assert!(out.status.success(), "{}", text(&out));
    let landed = chain(&dir, "land");
    assert_eq!(landed.len(), 1, "{landed:?}");
    assert_eq!(
        sh(&dir, &format!("git rev-parse {}^", landed[0])),
        published
    );
    assert_eq!(
        sh(&dir, &format!("git rev-parse {}^{{tree}}", landed[0])),
        sh(&dir, &format!("git rev-parse {}^{{tree}}", snapshots[2]))
    );
    assert_eq!(sh(&dir, "git rev-parse main"), landed[0], "main follows");
    assert!(
        text(&out).contains("docket skills set work main"),
        "{}",
        text(&out)
    );
    assert!(
        text(&out).contains("git push origin land:main"),
        "{}",
        text(&out)
    );
}

/// A work branch whose two landings each move a submodule, named in the project's repos, to a
/// commit of its own work history.
struct Nested {
    _tmp: tempfile::TempDir,
    dir: std::path::PathBuf,
    glaze: std::path::PathBuf,
    config: std::path::PathBuf,
    server: Server,
    /// The submodule commits the two landings pin, oldest first.
    pins: Vec<String>,
}

const GLAZE: &str = "vendor/glaze";

/// One job branch off `main` that commits `file` in the submodule and pins it, merged back at `at`.
fn land_inside(dir: &Path, name: &str, at: &str) -> String {
    let glaze = dir.join(GLAZE);
    fs::write(glaze.join(format!("{name}.txt")), name).unwrap();
    sh(
        &glaze,
        &format!("git add -A && git commit -q -m 'add {name}'"),
    );
    let pin = sh(&glaze, "git rev-parse HEAD");
    sh(dir, &format!("git checkout -q -b {name} main"));
    sh(
        dir,
        &format!("git add {GLAZE} && git commit -q -m 'pin {name}' && git checkout -q main"),
    );
    sh(
        dir,
        &format!(
            "GIT_COMMITTER_DATE={at} GIT_AUTHOR_DATE={at} git merge -q --no-ff -m 'merge {name}' {name}"
        ),
    );
    pin
}

impl Nested {
    fn new(fake: bool) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("kiln");
        let glaze = dir.join(GLAZE);
        let config = tmp.path().join("config");
        fs::create_dir_all(&glaze).unwrap();
        fs::create_dir_all(config.join("docket")).unwrap();
        for d in [&dir, &glaze] {
            sh(d, "git init -q -b main");
            sh(d, "git config user.name 'Kiln Keeper'");
            sh(d, "git config user.email keeper@example.com");
        }
        fs::write(glaze.join("README"), "glaze").unwrap();
        sh(&glaze, "git add -A && git commit -q -m start");
        sh(&glaze, "git update-ref refs/remotes/origin/main HEAD");
        fs::write(dir.join("README"), "kiln").unwrap();
        sh(&dir, "git add -A && git commit -q -m start");
        sh(&dir, "git update-ref refs/remotes/origin/main HEAD");
        let mut closes = Vec::new();
        let mut pins = Vec::new();
        for (n, at) in [
            ("t1", "2026-02-01T10:00:00+00:00"),
            ("t2", "2026-02-02T10:00:00+00:00"),
        ] {
            pins.push(land_inside(&dir, n, at));
            closes.push(sh(&dir, &format!("git rev-parse {n}")));
        }
        if fake {
            sh(&dir, "git checkout -q -b t3 main");
            sh(
                &dir,
                &format!(
                    "git update-index --cacheinfo 160000,{},{GLAZE} && git commit -q -m 'pin t3' && git checkout -q main",
                    "0123456789abcdef0123456789abcdef01234567"
                ),
            );
            sh(&dir, "git merge -q --no-ff -m 'merge t3' t3");
            closes.push(sh(&dir, "git rev-parse t3"));
        }
        let cooled = closes.get(2).map_or(String::new(), |close| {
            format!(
                "INSERT INTO items (rid, project, key, num, title, state, body, type, opened_at, updated_at, resolution, parent_rid, area_id) VALUES
  (5, 'acme/kiln', 'A', 3, 'Cool the oven', 'done', '', 'plan', 'o', 'u', 'cooled', NULL, 1),
  (6, 'acme/kiln', 'T', 3, 'Open the vents', 'done', '', 'task', 'o', 'u', '{close} opened', 5, 1);"
            )
        });
        let seed = format!(
            r#"
INSERT INTO projects (slug, skills, integration_ref, repos, created_at, updated_at) VALUES
  ('acme/kiln',
   '{{"owner":"Ada Lovelace","publish":"origin/main"}}', 'main', '[".", "{GLAZE}"]', 'c', 'u');
INSERT INTO areas (id, project, name, description, position, priority) VALUES (1, 'acme/kiln', 'firing', '', 1, NULL);
INSERT INTO items (rid, project, key, num, title, state, body, type, opened_at, updated_at, resolution, parent_rid, area_id) VALUES
  (1, 'acme/kiln', 'A', 1, 'Fire the first bowls', 'done', '', 'plan', 'o', 'u', 'fired', NULL, 1),
  (2, 'acme/kiln', 'A', 2, 'Glaze the platters', 'done', '', 'plan', 'o', 'u', 'glazed', NULL, 1),
  (3, 'acme/kiln', 'T', 1, 'Stack the firewood', 'done', '', 'task', 'o', 'u', '{} stacked', 1, 1),
  (4, 'acme/kiln', 'T', 2, 'Mix the slip', 'done', '', 'task', 'o', 'u', '{} mixed', 2, 1);
{cooled}
"#,
            closes[0], closes[1]
        );
        let server = serve(
            Box::leak(seed.into_boxed_str()),
            "alpha owner key-owner\nbeta agent key-agent",
        );
        Nested {
            _tmp: tmp,
            dir,
            glaze,
            config,
            server,
            pins,
        }
    }

    fn squash(&self, args: &[&str]) -> Output {
        squash(&self.dir, &self.config, &self.server, args)
    }
}

#[test]
fn test_each_squashed_commit_pins_the_submodules_squashed_commit_and_its_push_goes_first() {
    let r = Nested::new(false);
    let file = messages(&r.dir, "Fire the first bowls\nGlaze the platters\n");
    let out = r.squash(&["--messages", &file]);
    assert!(out.status.success(), "{}", text(&out));

    let inner_chain = chain(&r.glaze, "main");
    assert_eq!(
        inner_chain.len(),
        2,
        "the submodule's branch is squashed in place"
    );
    for (commit, pin) in inner_chain.iter().zip(&r.pins) {
        assert_eq!(
            sh(&r.glaze, &format!("git rev-parse {commit}^{{tree}}")),
            sh(&r.glaze, &format!("git rev-parse {pin}^{{tree}}"))
        );
    }
    assert_eq!(
        sh(
            &r.glaze,
            &format!("git log -1 --format=%s {}", inner_chain[1])
        ),
        "Glaze the platters"
    );

    let outer = chain(&r.dir, "main");
    assert_eq!(outer.len(), 2);
    for (commit, want) in outer.iter().zip(&inner_chain) {
        assert_eq!(
            &sh(&r.dir, &format!("git rev-parse {commit}:{GLAZE}")),
            want
        );
    }
    assert_eq!(
        sh(&r.dir, "git status --porcelain"),
        "",
        "the checkout is left clean"
    );
    let said = text(&out);
    let inner = said
        .find(&format!("git -C {GLAZE} push origin main:main"))
        .unwrap_or_else(|| panic!("{said}"));
    let parent = said
        .find("git push origin main:main")
        .unwrap_or_else(|| panic!("{said}"));
    assert!(inner < parent, "{said}");

    // A later landing that leaves the submodule alone pins its already squashed commit.
    sh(&r.dir, "git checkout -q -b t9 main");
    fs::write(r.dir.join("README"), "fired twice").unwrap();
    sh(
        &r.dir,
        "git add README && git commit -q -m readme && git checkout -q main",
    );
    sh(&r.dir, "git merge -q --no-ff -m 'merge t9' t9");
    let file = messages(&r.dir, "Note the firing\n");
    let out = r.squash(&["--messages", &file]);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(chain(&r.glaze, "main"), inner_chain);
    assert_eq!(
        sh(&r.dir, &format!("git rev-parse main:{GLAZE}")),
        inner_chain[1]
    );
}

#[test]
fn test_a_submodule_section_gives_its_grouped_commits_their_own_lines() {
    let r = Nested::new(false);
    let file = messages(
        &r.dir,
        &format!(
            "Fire the first bowls\nGlaze the platters\n[{GLAZE}]\nMix the glaze base\nAdd the matte finish\n"
        ),
    );
    let out = r.squash(&["--messages", &file]);
    assert!(out.status.success(), "{}", text(&out));
    let inner: Vec<String> = chain(&r.glaze, "main")
        .iter()
        .map(|c| sh(&r.glaze, &format!("git log -1 --format=%s {c}")))
        .collect();
    assert_eq!(inner, ["Mix the glaze base", "Add the matte finish"]);
    let outer: Vec<String> = chain(&r.dir, "main")
        .iter()
        .map(|c| sh(&r.dir, &format!("git log -1 --format=%s {c}")))
        .collect();
    assert_eq!(outer, ["Fire the first bowls", "Glaze the platters"]);
}

#[test]
fn test_a_submodule_section_with_the_wrong_count_is_refused_before_anything_is_written() {
    let r = Nested::new(false);
    let tip = sh(&r.dir, "git rev-parse main");
    let inner_tip = sh(&r.glaze, "git rev-parse main");
    let file = messages(
        &r.dir,
        &format!("Fire the first bowls\nGlaze the platters\n[{GLAZE}]\nMix the glaze base\n"),
    );
    let out = r.squash(&["--messages", &file]);
    assert!(!out.status.success());
    assert!(text(&out).contains(GLAZE), "{}", text(&out));
    assert_eq!(sh(&r.dir, "git rev-parse main"), tip);
    assert_eq!(sh(&r.glaze, "git rev-parse main"), inner_tip);
}

#[test]
fn test_the_proposals_list_each_submodules_groups() {
    let r = Nested::new(false);
    let out = text(&r.squash(&[]));
    assert!(out.contains(&format!("[{GLAZE}]")), "{out}");
    assert!(out.contains(&r.pins[0]), "{out}");
    assert!(out.contains(&r.pins[1]), "{out}");
}

#[test]
fn test_a_snapshot_pinning_a_submodule_commit_this_checkout_lacks_is_refused() {
    let r = Nested::new(true);
    let tip = sh(&r.dir, "git rev-parse main");
    let inner_tip = sh(&r.glaze, "git rev-parse main");
    let file = messages(
        &r.dir,
        "Fire the first bowls\nGlaze the platters\nCool the oven\n",
    );
    let out = r.squash(&["--messages", &file]);
    assert!(!out.status.success(), "{}", text(&out));
    assert!(
        text(&out).contains("0123456789abcdef0123456789abcdef01234567"),
        "{}",
        text(&out)
    );
    assert_eq!(sh(&r.dir, "git rev-parse main"), tip);
    assert_eq!(sh(&r.glaze, "git rev-parse main"), inner_tip);
}

/// Runs any `docket` verb in the checkout against the test server.
fn docket(r: &Repo, args: &[&str]) -> String {
    docket_in(&r.dir, &r.config, &r.server, args)
}

fn docket_in(dir: &Path, config: &Path, server: &Server, args: &[&str]) -> String {
    let out = common::docket_command()
        .args(["-p", "acme/kiln"])
        .args(args)
        .current_dir(dir)
        .env("XDG_CONFIG_HOME", config)
        .env("DOCKET_SERVER", format!("http://{}", server.addr))
        .env("DOCKET_KEY", "key-owner")
        .env("USER", "nobody-in-particular")
        .env("HOME", config.parent().unwrap())
        .env("DOCKET_PROJECT", "acme/kiln")
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}: {}", text(&out));
    text(&out)
}

#[test]
fn test_next_offers_a_squash_while_a_closed_plan_is_unpublished_and_stops_after_it() {
    let r = Repo::new();
    assert!(docket(&r, &["next"]).contains("Squash: A1, A2 closed after the last publication"));
    let file = r.messages("Fire the first bowls\nGlaze the platters\n");
    let out = r.squash(&["--messages", &file]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(!docket(&r, &["next"]).contains("Squash:"));
}

#[test]
fn test_next_offers_the_squash_without_reading_the_items_of_the_project() {
    let r = Repo::new();
    r.server.forget();
    let next = docket(&r, &["next"]);
    assert!(
        next.contains("Squash: A1, A2 closed after the last publication"),
        "{next}"
    );
    let requests = r.server.requests();
    assert!(
        !requests.contains(&"GET /items".to_string()),
        "{requests:?}"
    );
}

#[test]
fn test_next_offers_no_squash_once_the_squashed_branch_is_pushed() {
    let r = Repo::new();
    let file = r.messages("Fire the first bowls\nGlaze the platters\n");
    assert!(r.squash(&["--messages", &file]).status.success());
    sh(&r.dir, "git update-ref refs/remotes/origin/main main");
    let next = docket(&r, &["next"]);
    assert!(!next.contains("Squash:"), "{next}");
}

#[test]
fn test_show_names_the_publication_holding_the_moved_close_sha() {
    let r = Repo::new();
    let file = r.messages("Fire the first bowls\nGlaze the platters\n");
    assert!(r.squash(&["--messages", &file]).status.success());
    let commits = r.chain();
    assert!(docket(&r, &["show", "T1"]).contains(&format!("published: {}", commits[0])));
    assert!(docket(&r, &["show", "T4"]).contains(&format!("published: {}", commits[1])));
}

#[test]
fn test_an_unpushed_squash_is_an_act_ask_until_the_remote_ref_holds_it() {
    let r = Repo::new();
    let file = r.messages("Fire the first bowls\nGlaze the platters\n");
    assert!(r.squash(&["--messages", &file]).status.success());
    let todo = docket(&r, &["todo"]);
    assert!(todo.contains("An action from your machine:"), "{todo}");
    assert!(
        todo.contains(&format!("Push {} to {}", "main", "origin/main")),
        "{todo}"
    );
    sh(&r.dir, "git update-ref refs/remotes/origin/main main");
    assert!(docket(&r, &["todo"]).contains("Nothing waiting on you."));
}

#[test]
fn test_the_push_ask_names_each_submodule_push_first_and_stays_open_until_all_are_pushed() {
    let r = Nested::new(false);
    let file = messages(&r.dir, "Fire the first bowls\nGlaze the platters\n");
    let out = r.squash(&["--messages", &file]);
    assert!(out.status.success(), "{}", text(&out));
    let todo = docket_in(&r.dir, &r.config, &r.server, &["todo"]);
    assert!(
        todo.contains(&format!("Push {} to {}", "main", "origin/main")),
        "{todo}"
    );
    let todo = docket_in(&r.dir, &r.config, &r.server, &["show", "T3"]);
    let inner = todo
        .find(&format!("git -C {GLAZE} push origin main:main"))
        .unwrap_or_else(|| panic!("{todo}"));
    let parent = todo
        .find("git push origin main:main")
        .unwrap_or_else(|| panic!("{todo}"));
    assert!(inner < parent, "{todo}");

    sh(&r.dir, "git update-ref refs/remotes/origin/main main");
    let todo = docket_in(&r.dir, &r.config, &r.server, &["todo"]);
    assert!(
        todo.contains(&format!("Push {} to {}", "main", "origin/main")),
        "{todo}"
    );

    sh(&r.glaze, "git update-ref refs/remotes/origin/main main");
    let todo = docket_in(&r.dir, &r.config, &r.server, &["todo"]);
    assert!(todo.contains("Nothing waiting on you."), "{todo}");
}

fn reads(r: &Repo, path: &str) -> usize {
    r.server
        .requests()
        .iter()
        .filter(|q| *q == &format!("GET {path}"))
        .count()
}

#[test]
fn test_status_reads_the_facts_the_project_row_and_the_publications_once() {
    let r = Repo::new();
    r.server.forget();
    docket(&r, &["status"]);
    assert_eq!(reads(&r, "/facts"), 1);
    assert_eq!(reads(&r, "/projects"), 1);
    assert_eq!(reads(&r, "/publications"), 1);
}

#[test]
fn test_show_of_an_open_item_reads_no_facts_row_or_publications() {
    let r = Repo::new();
    r.server.forget();
    docket(&r, &["show", "T5"]);
    assert_eq!(reads(&r, "/facts"), 0);
    assert_eq!(reads(&r, "/publications"), 0);
    assert_eq!(reads(&r, "/projects"), 0);
}

fn requests_of(r: &Repo, args: &[&str]) -> (String, Vec<String>) {
    r.server.forget();
    let out = docket(r, args);
    (out, r.server.requests())
}

#[test]
fn test_each_read_command_makes_one_request_for_its_answer() {
    let r = Repo::new();
    for (args, route) in [
        (vec!["status"], "GET /status"),
        (vec!["next"], "GET /next"),
        (vec!["show", "T1"], "GET /show/T1"),
        (vec!["todo"], "GET /todo"),
    ] {
        let (_, seen) = requests_of(&r, &args);
        eprintln!("{args:?}: {seen:?}");
        let own: Vec<&String> = seen
            .iter()
            .filter(|q| {
                let path = q.split('?').next().unwrap_or_default();
                [
                    "/status",
                    "/summary",
                    "/metrics",
                    "/todo",
                    "/todo/waiting",
                    "/next",
                    "/next/halt",
                    "/next/stalls",
                    "/context/T1",
                    "/log/T1",
                    "/show/T1",
                ]
                .iter()
                .any(|p| path == format!("GET {p}"))
            })
            .collect();
        assert_eq!(own.len(), 1, "{args:?}: {seen:?}");
        assert_eq!(own[0].split('?').next().unwrap(), route, "{args:?}");
    }
}

/// Every commit the four landings brought in, each with the group commit it went into and how
/// many commits before its group's end it sat, oldest first.
fn old_commits(r: &Repo, chain: &[String]) -> Vec<(String, String, usize)> {
    let mut out = Vec::new();
    for (n, merge) in r.merges.iter().enumerate() {
        let (group, end) = if n <= 2 {
            (&chain[0], 2)
        } else {
            (&chain[1], 3)
        };
        out.push((merge.clone(), group.clone(), end - n));
        let job = sh(&r.dir, &format!("git rev-parse {merge}^2"));
        out.push((job, group.clone(), end - n + 1));
    }
    out
}

/// The body line naming each old commit by its first twelve digits, and what `show` should print
/// for each.
fn named(old: &[(String, String, usize)]) -> (String, Vec<String>) {
    let line = old
        .iter()
        .map(|(sha, _, _)| sha[..12].to_string())
        .collect::<Vec<_>>()
        .join(" ");
    let want = old
        .iter()
        .map(|(sha, into, behind)| match behind {
            0 => format!("{} (squashed into {})", &sha[..12], &into[..10]),
            1 => format!(
                "{} (squashed into {}, 1 commit later)",
                &sha[..12],
                &into[..10]
            ),
            n => format!(
                "{} (squashed into {}, {n} commits later)",
                &sha[..12],
                &into[..10]
            ),
        })
        .collect();
    (line, want)
}

#[test]
fn test_a_fresh_clone_of_the_squashed_branch_resolves_every_replaced_commit_through_the_map() {
    let r = Repo::new();
    let file = r.messages("Fire the first bowls\nGlaze the platters\n");
    assert!(r.squash(&["--messages", &file]).status.success());
    let chain = r.chain();
    let old = old_commits(&r, &chain);
    let clone = r.dir.parent().unwrap().join("fresh");
    sh(
        r.dir.parent().unwrap(),
        &format!(
            "git clone -q --single-branch --branch main file://{} fresh",
            r.dir.display()
        ),
    );
    for (sha, _, _) in &old {
        let held = Command::new("git")
            .args(["cat-file", "-e", &format!("{sha}^{{commit}}")])
            .current_dir(&clone)
            .output()
            .unwrap();
        assert!(
            !held.status.success(),
            "the clone holds no old commit: {sha}"
        );
    }
    let (line, want) = named(&old);
    docket(&r, &["edit", "T5", "--append", &line]);
    let shown = docket_in(&clone, &r.config, &r.server, &["show", "T5"]);
    for w in &want {
        assert!(shown.contains(w), "{w}: {shown}");
    }
    let shown = docket_in(&clone, &r.config, &r.server, &["show", "T2"]);
    assert!(
        shown.contains(&format!("published: {}", chain[0])),
        "a close sha the squash did not move is found through the map: {shown}"
    );
    assert!(
        shown.contains(&format!(
            "mixed at {} (squashed into {}",
            &old[3].0[..10],
            &chain[0][..10]
        )),
        "{shown}"
    );
}

#[test]
fn test_the_index_places_every_commit_of_a_kept_squash_once_and_records_it_once() {
    let r = Repo::new();
    let tree = |c: &str| sh(&r.dir, &format!("git rev-parse {c}^{{tree}}"));
    let first = sh(
        &r.dir,
        &format!(
            "git commit-tree {} -p {} -m 'Fire the first bowls'",
            tree(&r.merges[2]),
            r.base
        ),
    );
    let second = sh(
        &r.dir,
        &format!(
            "git commit-tree {} -p {first} -m 'Glaze the platters'",
            tree(&r.merges[3])
        ),
    );
    sh(
        &r.dir,
        &format!("git update-ref refs/docket/squashed/kept {}", r.tip),
    );
    sh(&r.dir, &format!("git reset -q --hard {second}"));
    let chain = r.chain();
    assert_eq!(chain, [first, second]);

    let out = r.squash(&["--index"]);
    assert!(out.status.success(), "{}", text(&out));
    let said = text(&out);
    assert!(
        said.contains(
            "refs/docket/squashed/kept: placed 8 of 8 commits, recorded 8 the map lacked"
        ),
        "{said}"
    );
    assert!(!said.contains("could not be placed"), "{said}");
    let again = text(&r.squash(&["--index"]));
    assert!(
        again.contains("placed 8 of 8 commits, recorded 0"),
        "{again}"
    );

    let (line, want) = named(&old_commits(&r, &chain));
    docket(&r, &["edit", "T5", "--append", &line]);
    let shown = docket(&r, &["show", "T5"]);
    for w in &want {
        assert!(shown.contains(w), "{w}: {shown}");
    }
}
