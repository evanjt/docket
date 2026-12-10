//! The README's Recovery section names every command the restore drill runs.

fn section() -> String {
    let readme = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../README.md"))
        .expect("README.md");
    let start = readme.find("\n## Recovery").expect("a Recovery section");
    let rest = &readme[start + 1..];
    let end = rest[3..].find("\n## ").map_or(rest.len(), |i| i + 3);
    rest[..end].to_string()
}

#[test]
fn recovery_section_names_the_drill_commands() {
    let text = section();
    for needle in [
        "create role docket",
        "create database docket owner docket",
        "-j 4 --no-owner --role=docket --exit-on-error",
        "docket-server",
        "docket-dump --repo",
        "--restore --database-url",
        "measure/restore-drill.sh",
        "DUMP=",
        "/health",
        "machines",
        "history",
    ] {
        assert!(text.contains(needle), "Recovery section lacks {needle:?}");
    }
}
