use super::*;

#[test]
fn test_a_last_tree_that_differs_from_the_work_tips_is_refused() {
    assert!(tips_match("abc", "abc").is_ok());
    let why = tips_match("abc", "def").unwrap_err().to_string();
    assert!(why.contains("nothing written"), "{why}");
}

#[test]
fn test_submodule_paths_are_the_repos_under_the_checkout_less_its_path() {
    let repos: Vec<String> = [".", "vendor/glaze/", "./tools/wheel", "~/elsewhere", "/abs"]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    assert_eq!(
        submodule_paths(&repos, "."),
        vec!["vendor/glaze", "tools/wheel"]
    );
    assert_eq!(submodule_paths(&repos, "vendor"), vec!["glaze"]);
    assert_eq!(submodule_paths(&repos, "studio").len(), 0);
}

#[test]
fn test_each_submodule_commit_up_to_a_pin_goes_onto_that_pins_squashed_commit() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    let run = |args: &[&str]| git(&dir, args).unwrap();
    run(&["init", "-q", "-b", "main"]);
    run(&["config", "user.name", "Glaze Keeper"]);
    run(&["config", "user.email", "keeper@example.com"]);
    let mut made = Vec::new();
    for name in ["base", "rinse", "dip", "dry", "vent"] {
        std::fs::write(dir.join(name), name).unwrap();
        run(&["add", "-A"]);
        run(&["commit", "-q", "-m", name]);
        made.push(run(&["rev-parse", "HEAD"]));
    }
    let [base, rinse, dip, dry, vent] = <[String; 5]>::try_from(made).unwrap();
    let mut i = Inner {
        path: "vendor/glaze".into(),
        dir: dir.clone(),
        branch: "main".into(),
        was: vent.clone(),
        base,
        by_tree: HashMap::new(),
        new: vec![(dip.clone(), 0), (dry.clone(), 1)],
        pins: Vec::new(),
        tail: vec![vent.clone()],
        lines: Vec::new(),
        moved: Vec::new(),
    };
    let rewritten: HashMap<String, String> = [
        (dip.clone(), "a".repeat(40)),
        (dry.clone(), "b".repeat(40)),
        (vent.clone(), "c".repeat(40)),
    ]
    .into_iter()
    .collect();
    inner_moved(&mut i, &rewritten, 1).unwrap();
    let got: Vec<(usize, &str, char, Option<i64>)> = i
        .moved
        .iter()
        .map(|(n, m)| (*n, m.old.as_str(), m.new.chars().next().unwrap(), m.behind))
        .collect();
    assert_eq!(
        got,
        vec![
            (0, rinse.as_str(), 'a', Some(1)),
            (0, dip.as_str(), 'a', Some(0)),
            (1, dry.as_str(), 'b', Some(0)),
            (1, vent.as_str(), 'c', Some(0)),
        ]
    );
}
