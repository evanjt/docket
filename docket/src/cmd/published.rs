//! What squashing adds to the other verbs: the publication holding an item, a squash offered when
//! one is due, and the owner's ask to push the squashed work branch. Each is read from
//! the checkout the verb runs in and stays out of the way where there is none.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::Value;

use docket_core::api::{AskRequest, CloseRequest, Opened, ReleasesDone, ReleasesRequest, Squashes};
use docket_core::cut::Group;
use docket_core::fact::{Publish, publish};
use docket_core::publication::{Publication, first_containing, push_title, squash_due};
use docket_core::release::{Release, Row, ship_destination, tagged, unshipped};
use docket_core::squashed::{Squash, WORK_REPO, annotate, tokens};

use crate::cmd::audit::shas;
use crate::ctx::Ctx;
use crate::dispatch::git;
use crate::fail::Result;

/// A project that publishes, read from the checkout the verb runs in.
struct Published {
    repo: PathBuf,
    target: Publish,
    work_ref: String,
    /// Newest first.
    publications: Vec<Publication>,
}

fn rev(repo: &Path, what: &str) -> Option<String> {
    git(repo, &["rev-parse", "--verify", "--quiet", what]).ok()
}

fn contains(repo: &Path, commit: &str, snapshot: &str) -> bool {
    git(repo, &["merge-base", "--is-ancestor", commit, snapshot]).is_ok()
}

fn open(ctx: &mut Ctx) -> Option<Published> {
    let slug = ctx.project().ok()?;
    let skills = ctx.facts().ok()?.skills;
    let target = publish(&skills)?;
    let project = ctx.project_row(&slug).ok()?;
    let work_ref = project["integration_ref"]
        .as_str()
        .filter(|r| !r.is_empty())?
        .to_string();
    let cwd = std::env::current_dir().ok()?;
    let repo = PathBuf::from(git(&cwd, &["rev-parse", "--show-toplevel"]).ok()?);
    let listed = ctx.publications().ok()?;
    Some(Published {
        repo,
        target,
        work_ref,
        publications: listed.publications,
    })
}

/// `published: SHA  DATE`: the publication whose work snapshot is the first to contain the item's
/// close sha, or the commit a squash replaced it with.
#[must_use]
pub fn show_line(ctx: &mut Ctx, resolution: &str) -> Option<String> {
    let named = shas(resolution);
    if named.is_empty() {
        return None;
    }
    let p = open(ctx)?;
    let slug = ctx.project().ok()?;
    let closes: Vec<String> =
        resolve_shas(ctx, &slug, Some(&p.repo), WORK_REPO, &p.work_ref, &named)
            .into_iter()
            .filter_map(|(_, r)| match r {
                Resolved::Here(full) => Some(full),
                Resolved::Squashed(s) => rev(&p.repo, &format!("{}^{{commit}}", s.into)),
                Resolved::Unknown => None,
            })
            .collect();
    let found = closes
        .iter()
        .filter_map(|c| first_containing(&p.publications, |w| contains(&p.repo, c, w)))
        .min_by_key(|f| {
            p.publications
                .iter()
                .rev()
                .position(|q| q.published == f.published)
        })?;
    Some(format!(
        "published: {}  {}",
        found.published, found.created_at
    ))
}

/// The line offering a squash when one is due: the work branch has a landing above the start of
/// the next squash, and a plan those landings close or the oldest of them is a day old. The start
/// and the landings are the ones `docket squash` reads.
#[must_use]
pub fn offer(ctx: &mut Ctx) -> Option<String> {
    let (oldest, unpublished) = crate::cmd::squash::pending(ctx).ok()?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    let now = i64::try_from(now).ok()?;
    let why = squash_due(&unpublished, Some(oldest), now)?;
    Some(format!("Squash: {why}: docket squash"))
}

fn open_ask(ctx: &mut Ctx, title: &str) -> Result<Option<String>> {
    let rows = ctx.read("/todo", &[])?;
    Ok(rows
        .as_array()
        .into_iter()
        .flatten()
        .find(|r| r["title"] == title)
        .and_then(|r| r["id"].as_str().map(str::to_string)))
}

/// Asks the owner to push the work branch, unless that ask is open already. It is filed in the
/// area of the first of `plans` that has one, else the project's first area that takes open items. The ask carries every push command, each
/// submodule's before the parent's.
pub fn ask_push(ctx: &mut Ctx, target: &Publish, work: &str, groups: &[Group], pushes: &[String]) {
    if let Err(why) = file_push(ctx, target, work, groups, pushes) {
        eprintln!("the push ask was not filed: {why}");
    }
}

fn file_push(
    ctx: &mut Ctx,
    target: &Publish,
    work: &str,
    groups: &[Group],
    pushes: &[String],
) -> Result<()> {
    let plans: Vec<&String> = groups
        .iter()
        .flat_map(|g| g.finished.iter().chain(&g.partial))
        .collect();
    let title = push_title(work, &target.remote);
    if open_ask(ctx, &title)?.is_some() {
        return Ok(());
    }
    let mut area = None;
    for plan in plans {
        let shown = ctx.read(&format!("/show/{plan}"), &[])?;
        if let Some(a) = shown["area"].as_str().filter(|a| !a.is_empty()) {
            area = Some(a.to_string());
            break;
        }
    }
    if area.is_none() {
        let slug = ctx.project()?;
        let found = ctx.api.get("/areas", &[("project", slug)])?;
        let rows: Vec<docket_core::area::Row> = serde_json::from_value(found).unwrap_or_default();
        let all: Vec<docket_core::area::Area> = rows.into_iter().map(|r| r.area).collect();
        area = docket_core::area::default_open(&all);
    }
    let command = pushes.join("\n");
    let mut req = docket_core::api::NewRequest {
        common: ctx.common(false)?,
        key: "T".into(),
        title,
        body: Some(command.clone()),
        release: Some("current".into()),
        area,
        ..Default::default()
    };
    // A project with no release open files it in the backlog.
    let opened: Opened = if let Ok(opened) = ctx.api.post("new", &req) {
        opened
    } else {
        req.release = None;
        ctx.api.post("new", &req)?
    };
    let req = AskRequest {
        common: ctx.common(false)?,
        id: opened.item.id,
        note: command,
        need: Some("act".into()),
    };
    let _: Value = ctx.api.post("ask", &req)?;
    Ok(())
}

/// Whether each submodule commit the squashed tip pins is on that submodule's remote ref. A
/// submodule that is not checked out here, or has no such remote ref, cannot be told and passes.
fn submodules_pushed(p: &Published, tip: &str) -> bool {
    let Ok(tree) = git(&p.repo, &["ls-tree", "-r", tip]) else {
        return true;
    };
    let remote = format!("refs/remotes/{}", p.target.remote);
    tree.lines()
        .filter(|l| l.starts_with("160000 "))
        .filter_map(|l| {
            let (meta, path) = l.split_once('\t')?;
            Some((meta.split_whitespace().nth(2)?.to_string(), path))
        })
        .all(|(pin, path)| {
            let dir = p.repo.join(path);
            rev(&dir, &remote).is_none() || contains(&dir, &pin, &remote)
        })
}

/// Closes the push ask once the remote ref holds the last publication.
pub fn settle_push(ctx: &mut Ctx) {
    let Some(p) = open(ctx) else { return };
    let Some(last) = p.publications.first() else {
        return;
    };
    let remote = format!("refs/remotes/{}", p.target.remote);
    if rev(&p.repo, &remote).is_none() || !contains(&p.repo, &last.published, &remote) {
        return;
    }
    if !submodules_pushed(&p, &last.published) {
        return;
    }
    let title = push_title(&p.work_ref, &p.target.remote);
    let Ok(Some(id)) = open_ask(ctx, &title) else {
        return;
    };
    let Ok(common) = ctx.common(false) else {
        return;
    };
    let req = CloseRequest {
        common,
        id,
        resolution: Some(format!("{} is on {}", last.published, p.target.remote)),
        ..Default::default()
    };
    let _: Result<Value> = ctx.api.post("close", &req);
}

/// Ships each release not shipped whose tag is in the checkout and on the publish remote (else
/// `origin`), with the default destination. Does nothing in a job, which holds an agent key, and
/// every failure is silent.
pub fn settle_tags(ctx: &mut Ctx) {
    if std::env::var_os("DOCKET_JOB").is_some() {
        return;
    }
    let _ = ship_tagged(ctx);
}

fn ship_tagged(ctx: &mut Ctx) -> Result<()> {
    let slug = ctx.project()?;
    let found = ctx
        .api
        .get("/releases", &[("project", slug), ("all", "true".into())])?;
    let rows: Vec<Row> = serde_json::from_value(found).unwrap_or_default();
    let all: Vec<Release> = rows.into_iter().map(|r| r.release).collect();
    if unshipped(&all).is_empty() {
        return Ok(());
    }
    let Ok(cwd) = std::env::current_dir() else {
        return Ok(());
    };
    let Ok(top) = git(&cwd, &["rev-parse", "--show-toplevel"]) else {
        return Ok(());
    };
    let repo = PathBuf::from(top);
    let listed = git(&repo, &["tag", "-l"]).unwrap_or_default();
    let tags: Vec<String> = listed.lines().map(str::to_string).collect();
    let matched = tagged(&all, &tags);
    if matched.is_empty() {
        return Ok(());
    }
    let skills = ctx.facts()?.skills;
    let remote = publish(&skills)
        .and_then(|p| p.remote.split_once('/').map(|(r, _)| r.to_string()))
        .unwrap_or_else(|| "origin".to_string());
    for name in matched {
        let Some(tag) = tags
            .iter()
            .find(|t| **t == name || t.strip_prefix('v') == Some(name.as_str()))
        else {
            continue;
        };
        let spec = format!("refs/tags/{tag}");
        match git(&repo, &["ls-remote", "--tags", &remote, &spec]) {
            Ok(out) if !out.trim().is_empty() => {}
            _ => continue,
        }
        let destination = ship_destination(&all, &name);
        let req = ReleasesRequest {
            common: ctx.common(false)?,
            action: "ship".into(),
            name: name.clone(),
            ..Default::default()
        };
        let done: ReleasesDone = ctx.api.post("releases", &req)?;
        let moved = if done.moved.is_empty() {
            String::new()
        } else {
            format!(
                "; moved {} open to {}",
                done.moved.len(),
                destination.as_deref().unwrap_or("the backlog")
            )
        };
        println!("Shipped {name}: its tag is on {remote}{moved}");
    }
    Ok(())
}

/// Where a sha a verb names is now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Resolved {
    /// The commit is in the checkout's history, as this full sha.
    Here(String),
    /// A squash replaced it, as the squash map records.
    Squashed(Squash),
    /// Neither the checkout nor the map holds it.
    Unknown,
}

/// The most shas one map request asks about.
const ASK_AT_ONCE: usize = 64;

/// Each of `shas` the project's squash map for `repo` holds, by the sha as asked, read in as few
/// requests as fit. A map that cannot be read holds none of them.
pub fn squash_map(ctx: &Ctx, slug: &str, repo: &str, shas: &[String]) -> HashMap<String, Squash> {
    let mut found = HashMap::new();
    for chunk in shas.chunks(ASK_AT_ONCE) {
        let query = [
            ("project", slug.to_string()),
            ("repo", repo.to_string()),
            ("sha", chunk.join(",")),
        ];
        let Ok(answer) = ctx.api.get("/squashed", &query) else {
            continue;
        };
        let Ok(answer) = serde_json::from_value::<Squashes>(answer) else {
            continue;
        };
        found.extend(answer.found.into_iter().map(|s| (s.sha.clone(), s)));
    }
    found
}

/// Where each of `shas` is now: local history first, a commit `dir` holds that `against` (a branch,
/// or HEAD) contains; then the project's squash map for `repo` (`.` for the work branch); then any
/// commit `dir` holds at all. A map that cannot be read leaves its shas unresolved by it.
pub fn resolve_shas(
    ctx: &Ctx,
    slug: &str,
    dir: Option<&Path>,
    repo: &str,
    against: &str,
    shas: &[String],
) -> Vec<(String, Resolved)> {
    let local = |sha: &str| dir.and_then(|d| rev(d, &format!("{sha}^{{commit}}")));
    let mut out: Vec<(String, Resolved)> = shas
        .iter()
        .map(|sha| {
            let here = local(sha).filter(|full| dir.is_some_and(|d| contains(d, full, against)));
            (sha.clone(), here.map_or(Resolved::Unknown, Resolved::Here))
        })
        .collect();
    let ask: Vec<String> = out
        .iter()
        .filter(|(_, r)| *r == Resolved::Unknown)
        .map(|(s, _)| s.clone())
        .collect();
    let mut found = squash_map(ctx, slug, repo, &ask);
    for (sha, r) in &mut out {
        if *r != Resolved::Unknown {
            continue;
        }
        *r = match found.remove(sha.as_str()) {
            Some(s) => Resolved::Squashed(s),
            None => local(sha).map_or(Resolved::Unknown, Resolved::Here),
        };
    }
    out
}

/// The top of the git checkout the verb runs in, if it runs in one.
fn checkout() -> Option<PathBuf> {
    let cwd = std::env::current_dir().ok()?;
    git(&cwd, &["rev-parse", "--show-toplevel"])
        .ok()
        .map(PathBuf::from)
}

/// The texts with each sha a squash replaced followed by where it went, the map read once for all
/// of them; texts naming no such sha are returned as they are.
pub fn annotate_squashed(ctx: &mut Ctx, texts: &[&str]) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    for t in texts {
        for w in tokens(t) {
            if !words.contains(&w) {
                words.push(w);
            }
        }
    }
    if words.is_empty() {
        return texts.iter().map(|t| (*t).to_string()).collect();
    }
    let Ok(slug) = ctx.project() else {
        return texts.iter().map(|t| (*t).to_string()).collect();
    };
    let dir = checkout();
    let found: Vec<Squash> = resolve_shas(ctx, &slug, dir.as_deref(), WORK_REPO, "HEAD", &words)
        .into_iter()
        .filter_map(|(_, r)| match r {
            Resolved::Squashed(s) => Some(s),
            _ => None,
        })
        .collect();
    texts.iter().map(|t| annotate(t, &found)).collect()
}
