//! `docket anchors check`, the anchor `new`, `edit` and `propose` record for an item under a
//! proposal, the line `show` prints of it, and the check `lodge` runs first.

use std::fmt::Write;
use std::path::PathBuf;

use serde_json::{Value, json};

use docket_core::anchor::{Checked, counts, rewrite};
use docket_core::api::{
    Anchor, AnchorCheckRequest, AnchorRequest, Anchored, EditRequest, ItemView, Moved,
};
use docket_core::fact;
use docket_core::text::cited_ranges;

use crate::anchors::{self, Basis, Report};
use crate::args::AnchorsCmd;
use crate::cmd::published;
use crate::ctx::{Ctx, id, root_at};
use crate::fail::{Fail, Result};
use crate::jsonout::Json;
use crate::local;

/// The words of an item a proposal holds; such an item is anchored whenever its body is written.
const HELD_WORDS: &[&str] = &["proposed", "shelved"];

fn short(sha: &str) -> &str {
    &sha[..sha.len().min(10)]
}

/// Whether writing the item records its anchor: a proposal holds it, or `--anchor` asked.
#[must_use]
pub fn anchors_on_write(item: &ItemView, asked: bool) -> bool {
    asked || HELD_WORDS.contains(&item.word.as_str())
}

/// The project root on this machine the repositories are read under: the one holding the
/// directory the command runs in, else the shortest bound.
fn root(ctx: &mut Ctx, slug: &str) -> Result<String> {
    let cwd = ctx.cwd.to_string_lossy().into_owned();
    let top = local::outermost_repo(&ctx.cwd)
        .0
        .map(|t| t.to_string_lossy().into_owned());
    if let Some(r) = root_at(&ctx.roots.roots, slug, &cwd, top.as_deref()) {
        return Ok(r);
    }
    ctx.roots.of(slug).into_iter().next().ok_or_else(|| {
        Fail::refused(format!(
            "no root is bound for {slug} on this machine, so no anchor can be read: run docket from its checkout"
        ))
    })
}

/// The directory of a repository an item names, under the project root on this machine.
fn repo_dir(ctx: &Ctx, root: &str, repo: &str) -> std::result::Result<PathBuf, String> {
    local::resolve_repo(&ctx.roots.roots, root, repo)
}

/// The repositories an item names, else the `checkout` fact's, else the root itself.
fn named_repos(ctx: &mut Ctx, repos: &[String]) -> Result<Vec<String>> {
    if !repos.is_empty() {
        return Ok(repos.to_vec());
    }
    let facts = ctx.facts()?;
    Ok(vec![
        fact::effective(&facts.skills, "checkout")
            .filter(|c| !c.is_empty())
            .unwrap_or_else(|| ".".to_string()),
    ])
}

/// Record the anchor of an item: each repository it names at its head, each citation of its body
/// read there with its text. A cited path with uncommitted changes is named in a warning.
///
/// # Errors
/// No root is bound here, a repository is no git checkout, or the server refuses.
pub fn record(ctx: &mut Ctx, item: &str, body: &str, repos: &[String]) -> Result<()> {
    let slug = ctx.project()?;
    let root = root(ctx, &slug)?;
    let named = named_repos(ctx, repos)?;
    let mut dirs: Vec<(String, PathBuf)> = Vec::with_capacity(named.len());
    for repo in named {
        let dir = repo_dir(ctx, &root, &repo).map_err(Fail::refused)?;
        anchors::head(&dir).map_err(|e| Fail::refused(format!("{item} is not anchored: {e}")))?;
        dirs.push((repo, dir));
    }
    let mut per: Vec<Vec<anchors::Citing>> = vec![Vec::new(); dirs.len()];
    for (c, end) in cited_ranges(body) {
        let at = dirs
            .iter()
            .position(|(repo, dir)| anchors::holds(dir, repo, &c.path))
            .unwrap_or(0);
        per[at].push((c.path, c.line, end));
    }
    let mut out = Vec::with_capacity(dirs.len());
    for ((repo, dir), cites) in dirs.iter().zip(per) {
        let read = anchors::record(dir, repo, &cites).map_err(Fail::refused)?;
        for path in &read.dirty {
            eprintln!(
                "warning: {path} has uncommitted changes in {}: {item}'s anchor reads it as committed at {}",
                dir.display(),
                short(&read.sha)
            );
        }
        out.push(Anchor {
            repo: repo.clone(),
            sha: read.sha,
            cites: read.cites,
            ..Anchor::default()
        });
    }
    let req = AnchorRequest {
        common: ctx.common(false)?,
        id: item.to_string(),
        anchors: out.clone(),
    };
    let _: Moved = ctx.api.post("anchor", &req)?;
    if !ctx.json {
        let each: Vec<String> = out
            .iter()
            .map(|a| format!("{} {} ({} cited)", a.repo, short(&a.sha), a.cites.len()))
            .collect();
        println!("anchored: {}", each.join(", "));
    }
    Ok(())
}

/// One anchor checked, or why it could not be.
struct Checked1 {
    anchor: Anchor,
    report: std::result::Result<Report, String>,
}

/// Each anchor of an item checked against its repository's head on this machine.
fn check_item(ctx: &mut Ctx, slug: &str, root: &str, item: &Anchored) -> Vec<Checked1> {
    let mut out = Vec::with_capacity(item.anchors.len());
    for a in &item.anchors {
        let report = repo_dir(ctx, root, &a.repo).and_then(|dir| {
            let squashed = if anchors::head(&dir).is_ok() && !anchors::holds_commit(&dir, &a.sha) {
                published::squash_map(ctx, slug, &a.repo, std::slice::from_ref(&a.sha))
                    .remove(&a.sha)
                    .map(|s| s.into)
            } else {
                None
            };
            anchors::check(&dir, &a.repo, &a.sha, &a.at, &a.cites, squashed.as_deref())
        });
        out.push(Checked1 {
            anchor: a.clone(),
            report,
        });
    }
    out
}

/// `diff`, `squashed into 1a2b3c4d5e, by text`, `by text`, with the fallback it took.
fn basis_text(r: &Report) -> String {
    let mut out = match &r.basis {
        Basis::Diff => "diff".to_string(),
        Basis::Squashed(into) => format!("squashed into {}, by text", short(into)),
        Basis::Text => "by text, the commit is in neither the checkout nor the squash map".into(),
    };
    if let Some(base) = &r.fell_back {
        let _ = write!(
            out,
            "; a citation with no stored text was diffed from {}",
            short(base)
        );
    }
    out
}

fn drift_json(checked: &[Checked]) -> Value {
    json!(checked)
}

/// `docket anchors`.
///
/// # Errors
/// As [`check`].
pub fn run(ctx: &mut Ctx, what: &AnchorsCmd) -> Result<i32> {
    match what {
        AnchorsCmd::Check {
            ids,
            all,
            fix,
            record,
        } => check(ctx, ids, *all, *fix, *record),
    }
}

/// `docket anchors check`: each citation of the items named, or of every open anchored item,
/// unchanged, shifted, relocated, changed or gone since its anchor; `fix` rewrites shifted lines in
/// the body and re-anchors an item whose citations only moved; `record` posts what was found.
///
/// # Errors
/// Neither ids nor `--all`, no root bound here, or the server refuses.
pub fn check(ctx: &mut Ctx, ids: &[String], all: bool, fix: bool, record_it: bool) -> Result<i32> {
    if ids.is_empty() && !all {
        return Err(Fail::refused(
            "anchors check needs the items to check, or --all for every open anchored item.",
        ));
    }
    let slug = ctx.project()?;
    let root = root(ctx, &slug)?;
    let named: Vec<String> = ids.iter().map(|i| id(i)).collect::<Result<_>>()?;
    let ids_q = (!named.is_empty()).then(|| named.join(","));
    let items: Vec<Anchored> = serde_json::from_value(ctx.read("/anchors", &[("ids", ids_q)])?)
        .map_err(|e| Fail::refused(format!("/anchors: {e}")))?;
    let mut shown = Vec::new();
    for item in &items {
        if item.anchors.is_empty() {
            if !ctx.json {
                println!("{}  not anchored", item.id);
            }
            continue;
        }
        let checked = check_item(ctx, &slug, &root, item);
        for c in &checked {
            let (Ok(r), true) = (&c.report, record_it) else {
                continue;
            };
            let req = AnchorCheckRequest {
                common: ctx.common(false)?,
                id: item.id.clone(),
                repo: c.anchor.repo.clone(),
                sha: c.anchor.sha.clone(),
                head: r.head.clone(),
                drift: r.checked.clone(),
            };
            let _: Moved = ctx.api.post("anchor-check", &req)?;
        }
        let fixed = if fix {
            fix_item(ctx, item, &checked)?
        } else {
            None
        };
        if ctx.json {
            shown.push(json!({
                "id": item.id,
                "anchors": checked.iter().map(|c| match &c.report {
                    Ok(r) => json!({
                        "repo": c.anchor.repo, "sha": c.anchor.sha, "head": r.head,
                        "basis": basis_text(r), "checked": drift_json(&r.checked),
                    }),
                    Err(e) => json!({ "repo": c.anchor.repo, "sha": c.anchor.sha, "error": e }),
                }).collect::<Vec<_>>(),
                "fixed": fixed,
            }));
            continue;
        }
        print_item(item, &checked);
        if let Some(line) = fixed {
            println!("      {line}");
        }
    }
    if ctx.json {
        ctx.emit(&Json::from_value(&Value::Array(shown)));
    }
    Ok(0)
}

fn print_item(item: &Anchored, checked: &[Checked1]) {
    for c in checked {
        let a = &c.anchor;
        match &c.report {
            Err(e) => println!(
                "{}  {} {}  cannot be checked: {e}",
                item.id,
                a.repo,
                short(&a.sha)
            ),
            Ok(r) => {
                println!(
                    "{}  {} {} -> {} ({}): {}",
                    item.id,
                    a.repo,
                    short(&a.sha),
                    short(&r.head),
                    basis_text(r),
                    counts(r.checked.iter().map(|k| &k.drift))
                );
                for k in r.checked.iter().filter(|k| k.drift.word() != "unchanged") {
                    println!("      {}  {}", k.cite, k.drift.phrase());
                }
            }
        }
    }
}

/// Rewrite the item's shifted citations in its body, and anchor it again at the heads when every
/// citation only moved; what was done, none when nothing was.
fn fix_item(ctx: &mut Ctx, item: &Anchored, checked: &[Checked1]) -> Result<Option<String>> {
    let mut moves = Vec::new();
    let mut only_moved = true;
    for c in checked {
        let Ok(r) = &c.report else {
            only_moved = false;
            continue;
        };
        moves.extend(anchors::moves(&c.anchor.cites, &r.checked));
        only_moved &= r
            .checked
            .iter()
            .all(|k| matches!(k.drift.word(), "unchanged" | "shifted"));
    }
    let (body, n) = rewrite(&item.body, &moves);
    let mut done = Vec::new();
    let mut repos: Vec<String> = Vec::new();
    if n > 0 {
        let req = EditRequest {
            common: ctx.common(false)?,
            id: item.id.clone(),
            body: Some(body.clone()),
            expect_updated_at: Some(item.updated_at.clone()),
            note: Some(format!("anchors: {n} lines moved")),
            ..EditRequest::default()
        };
        let out: Moved = ctx.api.post("edit", &req)?;
        repos = out.item.repos;
        done.push(format!(
            "rewrote {n} moved citation{}",
            if n == 1 { "" } else { "s" }
        ));
    }
    if only_moved && !checked.is_empty() {
        if n == 0 {
            repos = checked.iter().map(|c| c.anchor.repo.clone()).collect();
        }
        let quiet = ctx.json;
        ctx.json = true;
        let anchored = record(ctx, &item.id, &body, &repos);
        ctx.json = quiet;
        anchored?;
        done.push("anchored again at the head".to_string());
    }
    Ok((!done.is_empty()).then(|| done.join(", ")))
}

/// The lines `docket show` prints of an item's anchors: `anchored: . 35e70f6 (12 commits, 9 days
/// behind head); 2 changed, 1 shifted`.
#[must_use]
pub fn show_lines(ctx: &mut Ctx, about: &Value) -> Vec<String> {
    let Some(list) = about["anchors"].as_array().filter(|l| !l.is_empty()) else {
        return Vec::new();
    };
    let root = ctx.project().ok().and_then(|slug| root(ctx, &slug).ok());
    let mut out = Vec::with_capacity(list.len());
    for a in list {
        let Ok(a) = serde_json::from_value::<Anchor>(a.clone()) else {
            continue;
        };
        let mut line = format!("anchored: {} {}", a.repo, short(&a.sha));
        let dir = root.as_deref().and_then(|r| repo_dir(ctx, r, &a.repo).ok());
        match dir.as_deref().map(|d| anchors::behind(d, &a.sha)) {
            Some(Some((commits, days))) => {
                let _ = write!(
                    line,
                    " ({commits} commit{}, {days} day{} behind head)",
                    if commits == 1 { "" } else { "s" },
                    if days == 1 { "" } else { "s" }
                );
            }
            Some(None) => line.push_str(" (not in this checkout)"),
            None => {}
        }
        match &a.drift {
            Some(d) => {
                let _ = write!(line, "; {}", counts(d.iter().map(|k| &k.drift)));
            }
            None => line.push_str("; not checked"),
        }
        out.push(line);
    }
    out
}

/// `(12 commits, 9 days behind head)` for an anchor of `repo` at `sha` as this checkout reads it,
/// or `(not in this checkout)`; empty when the repository cannot be placed.
#[must_use]
pub fn behind_text(ctx: &mut Ctx, repo: &str, sha: &str) -> String {
    let root = ctx.project().ok().and_then(|slug| root(ctx, &slug).ok());
    let Some(dir) = root.as_deref().and_then(|r| repo_dir(ctx, r, repo).ok()) else {
        return String::new();
    };
    match anchors::behind(&dir, sha) {
        Some((commits, days)) => format!(
            "({commits} commit{}, {days} day{} behind head)",
            if commits == 1 { "" } else { "s" },
            if days == 1 { "" } else { "s" }
        ),
        None => "(not in this checkout)".to_string(),
    }
}

/// Refuse to lodge a proposal while a citation anywhere in its tree changed or is gone, naming
/// each. An anchor this machine cannot check is named in a warning and does not refuse.
///
/// # Errors
/// A citation changed or is gone, or the server refuses.
pub fn refuse_drift(ctx: &mut Ctx, proposal: &str) -> Result<()> {
    let slug = ctx.project()?;
    let root = root(ctx, &slug)?;
    let items: Vec<Anchored> =
        serde_json::from_value(ctx.read("/anchors", &[("under", Some(id(proposal)?))])?)
            .map_err(|e| Fail::refused(format!("/anchors: {e}")))?;
    let mut blocking: Vec<String> = Vec::new();
    for item in items.iter().filter(|i| i.state == "open") {
        for c in check_item(ctx, &slug, &root, item) {
            match c.report {
                Err(e) => eprintln!(
                    "warning: {} in {} is not checked: {e}",
                    item.id, c.anchor.repo
                ),
                Ok(r) => blocking.extend(
                    r.checked
                        .iter()
                        .filter(|k| k.drift.blocks())
                        .map(|k| format!("  {}  {}  {}", item.id, k.cite, k.drift.phrase())),
                ),
            }
        }
    }
    if blocking.is_empty() {
        return Ok(());
    }
    Err(Fail::refused(format!(
        "{proposal} is not lodged: {} citation{} under it changed or {} gone since {} anchored:\n{}\n\
         Re-read each against the tree, edit the bodies and anchor them again (docket edit ID --anchor), or lodge with --drifted-ok.",
        blocking.len(),
        if blocking.len() == 1 { "" } else { "s" },
        if blocking.len() == 1 { "is" } else { "are" },
        if blocking.len() == 1 {
            "it was"
        } else {
            "they were"
        },
        blocking.join("\n")
    )))
}
