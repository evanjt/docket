use super::*;

fn hunk(old_start: i64, old_len: i64, new_start: i64, new_len: i64) -> Hunk {
    Hunk {
        old_start,
        old_len,
        new_start,
        new_len,
    }
}

#[test]
fn test_lines_inserted_above_shift_the_cited_line() {
    assert_eq!(map_line(&[hunk(4, 0, 5, 3)], Some(10)), Mapped::Shifted(13));
}

#[test]
fn test_a_hunk_over_the_cited_line_changes_it() {
    assert_eq!(map_line(&[hunk(9, 2, 9, 2)], Some(10)), Mapped::Changed);
    assert_eq!(map_line(&[hunk(10, 1, 9, 0)], Some(10)), Mapped::Changed);
}

#[test]
fn test_a_hunk_below_leaves_the_cited_line_unchanged() {
    assert_eq!(map_line(&[hunk(12, 3, 12, 1)], Some(10)), Mapped::Unchanged);
    assert_eq!(map_line(&[hunk(10, 0, 11, 4)], Some(10)), Mapped::Unchanged);
}

#[test]
fn test_a_pure_deletion_above_shifts_the_cited_line_back() {
    assert_eq!(map_line(&[hunk(2, 3, 1, 0)], Some(10)), Mapped::Shifted(7));
}

#[test]
fn test_hunks_above_add_up_and_one_over_the_line_wins() {
    let hunks = [hunk(1, 0, 2, 2), hunk(4, 1, 6, 0), hunk(20, 1, 21, 1)];
    assert_eq!(map_line(&hunks, Some(10)), Mapped::Shifted(11));
    assert_eq!(map_line(&hunks, Some(4)), Mapped::Changed);
}

#[test]
fn test_a_path_only_citation_with_any_hunk_is_changed() {
    assert_eq!(map_line(&[hunk(40, 1, 40, 1)], None), Mapped::Changed);
    assert_eq!(map_line(&[], None), Mapped::Unchanged);
}

#[test]
fn test_a_range_is_changed_by_a_hunk_anywhere_inside_it() {
    assert_eq!(map_range(&[hunk(12, 0, 13, 1)], 10, 14), Mapped::Changed);
    assert_eq!(map_range(&[hunk(14, 0, 15, 1)], 10, 14), Mapped::Unchanged);
    assert_eq!(map_range(&[hunk(3, 0, 4, 2)], 10, 14), Mapped::Shifted(12));
}

const DIFF: &str = "diff --git a/src/kiln.rs b/src/kiln.rs
index 1111111..2222222 100644
--- a/src/kiln.rs
+++ b/src/kiln.rs
@@ -3,0 +4,3 @@ fn fire() {
+a
+b
+c
@@ -9 +12 @@ fn cool() {
-x
+y
diff --git a/src/glaze.rs b/src/glaze.rs
deleted file mode 100644
--- a/src/glaze.rs
+++ /dev/null
@@ -1,2 +0,0 @@
-one
-two
diff --git a/src/clay.rs b/src/clay.rs
new file mode 100644
--- /dev/null
+++ b/src/clay.rs
@@ -0,0 +1 @@
+wet
";

#[test]
fn test_hunks_are_read_from_a_zero_context_diff_by_path() {
    let by = hunks(DIFF);
    assert_eq!(by["src/kiln.rs"], vec![hunk(3, 0, 4, 3), hunk(9, 1, 12, 1)]);
    assert_eq!(by["src/glaze.rs"], vec![hunk(1, 2, 0, 0)]);
    assert_eq!(by["src/clay.rs"], vec![hunk(0, 0, 1, 1)]);
}

#[test]
fn test_name_status_names_deletions_additions_and_renames() {
    let got = name_status("M\tsrc/a.rs\nD\tsrc/b.rs\nA\tsrc/c.rs\nR087\tsrc/d.rs\tsrc/e.rs\n");
    assert_eq!(got.get("src/a.rs"), None);
    assert_eq!(got["src/b.rs"], Change::Deleted);
    assert_eq!(got["src/c.rs"], Change::Added);
    assert_eq!(got["src/d.rs"], Change::Renamed("src/e.rs".into()));
}

const KILN: &str = "fn fire() {\n    heat();\n    hold();\n    vent();\n    cool();\n}\n";

fn cited_at(line: i64) -> Cited {
    Cited::read(
        "src/kiln.rs",
        Some(line),
        None,
        Some("b1".into()),
        Some(KILN),
    )
}

#[test]
fn test_a_citation_keeps_two_lines_either_side_of_its_text() {
    let c = cited_at(3);
    assert_eq!(c.before, vec!["fn fire() {", "    heat();"]);
    assert_eq!(c.lines, vec!["    hold();"]);
    assert_eq!(c.after, vec!["    vent();", "    cool();"]);
    let edge = cited_at(1);
    assert_eq!(edge.before, Vec::<String>::new());
    assert_eq!(edge.label(), "src/kiln.rs:1");
}

#[test]
fn test_the_stored_text_finds_the_line_moved_with_its_context() {
    let c = cited_at(3);
    let now = format!("// a\n// b\n{KILN}");
    assert_eq!(
        by_text(&c, Some(("b2", now.as_str()))),
        Some(Drift::Shifted { to: 5 })
    );
    assert_eq!(by_text(&c, Some(("b1", KILN))), Some(Drift::Unchanged));
}

#[test]
fn test_the_stored_text_found_without_its_context_is_relocated() {
    let c = cited_at(3);
    let now = "fn other() {\n    x();\n    hold();\n}\n";
    assert_eq!(
        by_text(&c, Some(("b2", now))),
        Some(Drift::Relocated { to: 3 })
    );
}

#[test]
fn test_the_stored_text_not_found_is_changed_and_a_missing_file_is_gone() {
    let c = cited_at(3);
    let now = KILN.replace("hold", "rest");
    assert_eq!(
        by_text(&c, Some(("b2", now.as_str()))),
        Some(Drift::Changed)
    );
    assert_eq!(by_text(&c, None), Some(Drift::Gone { renamed: None }));
}

#[test]
fn test_a_path_only_citation_is_judged_by_its_blob_and_no_text_settles_nothing() {
    let whole = Cited::read("src/kiln.rs", None, None, Some("b1".into()), Some(KILN));
    assert_eq!(by_text(&whole, Some(("b1", KILN))), Some(Drift::Unchanged));
    assert_eq!(by_text(&whole, Some(("b2", KILN))), Some(Drift::Changed));
    let bare = Cited {
        path: "src/kiln.rs".into(),
        line: Some(3),
        blob: Some("b1".into()),
        ..Cited::default()
    };
    assert_eq!(by_text(&bare, Some(("b2", KILN))), None);
}

#[test]
fn test_the_diff_decides_shifted_changed_and_gone_with_a_rename() {
    let c = cited_at(3);
    let moved = [hunk(1, 0, 2, 2)];
    assert_eq!(by_diff(&c, &moved, None), Drift::Shifted { to: 5 });
    assert_eq!(by_diff(&c, &[hunk(3, 1, 3, 1)], None), Drift::Changed);
    let renamed = Change::Renamed("src/oven.rs".into());
    assert_eq!(
        by_diff(&c, &[], Some(&renamed)),
        Drift::Gone {
            renamed: Some("src/oven.rs".into())
        }
    );
    assert_eq!(
        by_diff(&c, &[], Some(&Change::Deleted)),
        Drift::Gone { renamed: None }
    );
}

#[test]
fn test_a_path_absent_at_the_anchor_is_unchanged_until_it_appears() {
    let ahead = Cited {
        path: "src/new.rs".into(),
        ..Cited::default()
    };
    assert_eq!(by_diff(&ahead, &[], None), Drift::Unchanged);
    assert_eq!(by_diff(&ahead, &[], Some(&Change::Added)), Drift::Changed);
    assert_eq!(by_text(&ahead, None), Some(Drift::Unchanged));
    assert_eq!(by_text(&ahead, Some(("b9", "x\n"))), Some(Drift::Changed));
}

#[test]
fn test_drift_is_stored_as_the_cite_and_its_word() {
    let d = Checked {
        cite: "src/kiln.rs:3".into(),
        drift: Drift::Shifted { to: 5 },
    };
    assert_eq!(
        serde_json::to_value(&d).unwrap(),
        serde_json::json!({"cite": "src/kiln.rs:3", "drift": "shifted", "to": 5})
    );
    let read: Checked =
        serde_json::from_value(serde_json::json!({"cite": "src/kiln.rs:3", "drift": "changed"}))
            .unwrap();
    assert_eq!(read.drift, Drift::Changed);
}

#[test]
fn test_counts_name_each_drift_but_unchanged() {
    let drifts = [
        Drift::Changed,
        Drift::Shifted { to: 4 },
        Drift::Changed,
        Drift::Unchanged,
    ];
    assert_eq!(counts(drifts.iter()), "2 changed, 1 shifted");
    assert_eq!(counts([Drift::Unchanged].iter()), "no drift");
}

#[test]
fn test_rewrite_moves_each_shifted_citation_and_its_range() {
    let body =
        "See `src/kiln.rs:3` and `src/kiln.rs:30`, then `src/kiln.rs:3-5` and `src/vat.rs:3`.";
    let moves = [Moved {
        path: "src/kiln.rs".into(),
        from: 3,
        to: 7,
    }];
    let (out, n) = rewrite(body, &moves);
    assert_eq!(
        out,
        "See `src/kiln.rs:7` and `src/kiln.rs:30`, then `src/kiln.rs:7-9` and `src/vat.rs:3`."
    );
    assert_eq!(n, 2);
}
