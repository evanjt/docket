//! Scenario: a proposal and a ticket under it are filed from a checkout, citing a file there, and the
//! checkout moves on: lines inserted above the cited one, then the cited line rewritten.
//! Expected behaviour: each is anchored when it is filed; `show` names its anchor; `anchors check`
//! reports the shift, records it and with `--fix` rewrites the body and anchors it again; `lodge`
//! refuses while a cited line changed, unless `--drifted-ok`.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use common::{Server, serve};

const SEED: &str = r"
INSERT INTO projects (slug, skills, created_at, updated_at) VALUES ('acme/lamp', '{}', 'c', 'u');
INSERT INTO areas (id, project, name, description, position, priority) VALUES (1, 'acme/lamp', 'lighting', '', 1, NULL);
INSERT INTO releases (id, project, name, position) VALUES (1, 'acme/lamp', '1.0', 0);
";

const WICK: &str = "fn light() {\n    strike();\n    trim();\n    glow();\n    dim();\n}\n";

struct Lamp {
    _tmp: tempfile::TempDir,
    dir: PathBuf,
    config: PathBuf,
    server: Server,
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

impl Lamp {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("lamp");
        let config = tmp.path().join("config");
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::create_dir_all(config.join("docket")).unwrap();
        sh(&dir, "git init -q -b main");
        sh(&dir, "git config user.name 'Lamp Keeper'");
        sh(&dir, "git config user.email keeper@example.com");
        sh(&dir, "git config commit.gpgsign false");
        fs::write(dir.join("src/wick.rs"), WICK).unwrap();
        fs::write(dir.join("src/oil.rs"), "fn pour() {}\n").unwrap();
        sh(&dir, "git add -A && git commit -q -m start");
        let server = serve(SEED, "alpha owner key-owner");
        let lamp = Lamp {
            _tmp: tmp,
            dir,
            config,
            server,
        };
        lamp.ok(&["bind", "acme/lamp"], None);
        lamp
    }

    fn run(&self, args: &[&str], stdin: Option<&str>) -> Output {
        use std::io::Write;
        let mut child = common::docket_command()
            .args(["-p", "acme/lamp"])
            .args(args)
            .current_dir(&self.dir)
            .env("XDG_CONFIG_HOME", &self.config)
            .env("DOCKET_SERVER", format!("http://{}", self.server.addr))
            .env("DOCKET_KEY", "key-owner")
            .env("HOME", self.config.parent().unwrap())
            .env("DOCKET_JOB_STATE", self.config.join("state"))
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(stdin.unwrap_or_default().as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    }

    fn ok(&self, args: &[&str], stdin: Option<&str>) -> String {
        let out = self.run(args, stdin);
        assert!(out.status.success(), "{args:?}: {}", text(&out));
        text(&out)
    }

    fn commit(&self, body: &str, message: &str) -> String {
        fs::write(self.dir.join("src/wick.rs"), body).unwrap();
        sh(
            &self.dir,
            &format!("git commit -q -am '{message}' && git rev-parse HEAD"),
        )
    }

    fn body(&self, id: &str) -> String {
        let shown: serde_json::Value =
            serde_json::from_str(&self.ok(&["--json", "show", id], None)).unwrap();
        shown["body"].as_str().unwrap_or_default().to_string()
    }
}

#[test]
fn test_items_under_a_proposal_are_anchored_checked_fixed_and_held_from_a_drifted_lodge() {
    let lamp = Lamp::new();
    let start = sh(&lamp.dir, "git rev-parse HEAD");
    let said = lamp.ok(
        &[
            "propose",
            "Brighter lamps",
            "--area",
            "lighting",
            "--body",
            "-",
        ],
        Some("**Now.** `src/oil.rs` feeds the lamp.\n"),
    );
    assert!(
        said.contains(&format!("anchored: . {}", &start[..10])),
        "{said}"
    );
    let said = lamp.ok(
        &["new", "T", "Trim the wick", "--parent", "A1", "--body", "-"],
        Some("**Evidence.** `src/wick.rs:3` trims it.\n"),
    );
    assert!(said.contains("anchored: . "), "{said}");

    lamp.commit(&format!("// one\n// two\n{WICK}"), "above");
    let shown = lamp.ok(&["show", "T1"], None);
    assert!(
        shown.contains(&format!(
            "anchored: . {} (1 commit, 0 days behind head); not checked",
            &start[..10]
        )),
        "{shown}"
    );
    let checked = lamp.ok(&["anchors", "check", "T1", "--record"], None);
    assert!(checked.contains("src/wick.rs:3  shifted to 5"), "{checked}");
    assert!(lamp.ok(&["show", "T1"], None).contains("; 1 shifted"));

    lamp.ok(&["anchors", "check", "--all", "--fix"], None);
    assert_eq!(lamp.body("T1"), "**Evidence.** `src/wick.rs:5` trims it.");
    let log = lamp.ok(&["log", "T1"], None);
    assert!(log.contains("anchors: 1 lines moved"), "{log}");
    let again = lamp.ok(&["anchors", "check", "T1"], None);
    assert!(again.contains("(diff): no drift"), "{again}");

    lamp.commit(
        &format!("// one\n// two\n{}", WICK.replace("trim", "snip")),
        "rewrite",
    );
    let refused = lamp.run(&["lodge", "A1"], None);
    assert!(!refused.status.success());
    let why = text(&refused);
    assert!(
        why.contains("A1 is not lodged: 1 citation under it changed"),
        "{why}"
    );
    assert!(why.contains("T1  src/wick.rs:5  changed"), "{why}");
    lamp.ok(&["lodge", "A1", "--drifted-ok"], None);
}
