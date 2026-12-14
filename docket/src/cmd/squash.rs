//! `docket squash`: the work branch's landings above the remote ref it is pushed to, rewritten in
//! place into one commit per group. The work branch moves only after every message and every added
//! line has passed the private guard and the last tree equals the old tip's, under the checkout's
//! gate run lock, with the old tip kept under `refs/docket/squashed/`. Each done item closed on a
//! squashed commit is moved onto its group's commit. Each submodule the project names among its
//! repos is squashed the same way on its own branch first, and the parent's commits pin its new
//! commits. Every commit the squash replaced is recorded in the server's squash map with the commit
//! that replaced it, and `--index` records the squashes kept here that the map lacks. Nothing is
//! pushed.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Bound;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

use docket_core::api::{
    InnerMoved, PublicationRequest, Publications, SquashedRecorded, SquashedRequest,
};
use docket_core::cut::{Group, Landed, Snapshot, cut};
use docket_core::fact::{Publish, publish};
use docket_core::publication::{Publication, Start, push_command, start_at, unpublished};
use docket_core::squashed::{self, Moved, WORK_REPO, place};

use crate::cmd::audit::shas;
use crate::cmd::private::{Look, read};
use crate::ctx::Ctx;
use crate::dispatch::{git, index_git, scratch};
use crate::fail::{Fail, Result};

/// Where the hidden refs keeping a squashed work branch's old tips live.
const SQUASHED: &str = "refs/docket/squashed";

/// A submodule the project names among its repos, and what squashing it takes.
struct Inner {
    /// Its path inside the checkout.
    path: String,
    dir: PathBuf,
    /// The branch rewritten: the one its checkout is on, else the one named like the work branch.
    branch: String,
    /// The branch's tip before the squash, empty when it did not exist.
    was: String,
    /// The commit its next squashed commit is parented on.
    base: String,
    /// The squashed commit carrying each tree.
    by_tree: HashMap<String, String>,
    /// The pinned commits that need a squashed commit of their own, oldest first, each with the
    /// group whose message it takes.
    new: Vec<(String, usize)>,
    /// Each group's pinned commit and, unless it is already squashed, its tree.
    pins: Vec<Option<(String, Option<String>)>>,
    /// The commits on the branch past the work tip's pin, oldest first, carried over with their
    /// trees onto the squashed ones.
    tail: Vec<String>,
    /// The lines the messages file gives this submodule's new commits, one per entry of `new`;
    /// empty when it has no section, and the groups' own lines are used.
    lines: Vec<String>,
    /// Where each commit the squash replaced went, with the group whose publication records it.
    moved: Vec<(usize, Moved)>,
}

/// What the work branch's snapshots since the start landed.
struct Landings {
    snapshots: Vec<Snapshot>,
    /// The commits each snapshot brought in, itself among them.
    brought: Vec<Vec<String>>,
    /// Each item landed, by snapshot, with its title.
    titles: BTreeMap<String, String>,
    open: BTreeMap<String, usize>,
}

/// The project's squash settings, read from the server and the checkout.
struct Setup {
    slug: String,
    project: Value,
    skills: BTreeMap<String, String>,
    target: Publish,
    work: String,
    repo: PathBuf,
}

fn setup(ctx: &mut Ctx) -> Result<Setup> {
    let slug = ctx.project()?;
    let project = ctx.project_row(&slug)?;
    let skills = ctx.facts()?.skills;
    let Some(target) = publish(&skills) else {
        return Err(Fail::refused(
            "this project does not squash: docket skills set publish \"origin/main\"",
        ));
    };
    let Some(work) = project["integration_ref"]
        .as_str()
        .filter(|r| !r.is_empty())
        .map(str::to_string)
    else {
        return Err(Fail::refused(
            "the project has no work branch: the owner sets it with docket skills set work BRANCH",
        ));
    };
    let cwd = std::env::current_dir().map_err(|e| Fail::refused(e.to_string()))?;
    let repo = PathBuf::from(
        git(&cwd, &["rev-parse", "--show-toplevel"])
            .map_err(|_| Fail::refused("docket squash runs inside a git checkout"))?,
    );
    Ok(Setup {
        slug,
        project,
        skills,
        target,
        work,
        repo,
    })
}

/// What a squash would write from here: where it starts, what landed since, and the groups.
struct Plan {
    tip: String,
    start: Start,
    landings: Landings,
    groups: Vec<Group>,
}

fn plan(ctx: &mut Ctx, s: &Setup, cap: Option<usize>) -> Result<Plan> {
    let tip = rev(&s.repo, &format!("refs/heads/{}", s.work))
        .ok_or_else(|| Fail::refused(format!("{} is no branch in this checkout", s.work)))?;
    let listed = publications(ctx)?;
    let start = start_of(&s.repo, &s.target, &tip, &listed)?;
    let landings = landings(ctx, &s.slug, &s.repo, &start.work, &tip)?;
    let groups = cut(&landings.snapshots, &landings.open, cap);
    Ok(Plan {
        tip,
        start,
        landings,
        groups,
    })
}

/// The plans the landings above the next squash's start finish, and the commit time of the oldest
/// of those landings; an error when nothing is above the start. The server names the closed plans
/// no publication covers, and a plan is finished here when one of its items closed on a commit the
/// landings brought in.
pub fn pending(ctx: &mut Ctx) -> Result<(i64, Vec<String>)> {
    let s = setup(ctx)?;
    let tip = rev(&s.repo, &format!("refs/heads/{}", s.work))
        .ok_or_else(|| Fail::refused(format!("{} is no branch in this checkout", s.work)))?;
    let listed = ctx.publications()?;
    let start = start_of(&s.repo, &s.target, &tip, &listed.publications)?;
    let (snapshots, brought) = walk(&s.repo, &start.work, &tip)?;
    let first = snapshots
        .first()
        .ok_or_else(|| Fail::refused("nothing to publish"))?;
    let oldest = git(&s.repo, &["log", "-1", "--format=%ct", &first.sha])
        .ok()
        .and_then(|t| t.trim().parse().ok())
        .ok_or_else(|| Fail::refused("the oldest landing has no date"))?;
    let landed: BTreeSet<&str> = brought.iter().flatten().map(String::as_str).collect();
    let on_landing = |sha: &str| {
        landed
            .range::<str, _>((Bound::Included(sha), Bound::Unbounded))
            .next()
            .is_some_and(|full| full.starts_with(sha))
    };
    let plans = listed
        .uncovered
        .iter()
        .filter(|p| {
            p.resolutions
                .iter()
                .any(|r| shas(r).iter().any(|sha| on_landing(sha)))
        })
        .map(|p| p.id.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    Ok((oldest, plans))
}

fn publications(ctx: &mut Ctx) -> Result<Vec<Publication>> {
    Ok(ctx.publications()?.publications)
}

/// # Errors
/// The project does not squash, the checkout or the server cannot be read, a message or an added
/// line fails the guard, the trees do not match, or git refuses.
pub fn squash(ctx: &mut Ctx, messages: Option<&str>, cap: Option<usize>) -> Result<i32> {
    let s = setup(ctx)?;
    let Some(file) = messages else {
        let p = plan(ctx, &s, cap)?;
        if p.groups.is_empty() {
            println!(
                "nothing to publish: {} has no landing past the last squash",
                s.work
            );
        } else {
            print_proposals(&p.landings, &p.groups);
            print_submodules(&s, &p)?;
        }
        return Ok(0);
    };
    let held = crate::cmd::land::hold_for_squash(ctx, &s.slug)?;
    let p = plan(ctx, &s, cap)?;
    if p.groups.is_empty() {
        println!(
            "nothing to publish: {} has no landing past the last squash",
            s.work
        );
        return Ok(0);
    }
    let made = write(ctx, &s, &p, file);
    drop(held);
    if crate::cmd::land::restart(ctx, &s.slug) {
        println!("the gate run starts again for the builds that waited");
    }
    let made = made?;
    crate::cmd::land::share_head(ctx, &s.slug, &s.repo, &s.work, &made.head);
    let pushes = print_pushes(&s, &made.inners);
    crate::cmd::published::ask_push(ctx, &s.target, &s.work, &p.groups, &pushes);
    println!("squashed {} commits on {}", made.commits.len(), s.work);
    follow(&s, &made.head);
    println!("{}", pushes[pushes.len() - 1]);
    Ok(0)
}

/// What a squash wrote.
struct Made {
    commits: Vec<String>,
    head: String,
    inners: Vec<Inner>,
}

/// The squash written: the guard run, each submodule squashed, the parent's commits made and the
/// work branch moved onto them, the checkouts on it kept in step, and the publications recorded
/// with the commits each replaces.
fn write(ctx: &mut Ctx, s: &Setup, p: &Plan, file: &str) -> Result<Made> {
    let Messages { lines, sections } = message_lines(file, p.groups.len())?;
    let look = read(ctx)?;
    let mut inners = submodules(s, p)?;
    for path in sections.keys() {
        if !inners.iter().any(|i| &i.path == path) {
            return Err(Fail::refused(format!(
                "{file} has a section for {path}, which has no commit to squash: nothing written"
            )));
        }
    }
    for i in &mut inners {
        if let Some(own) = sections.get(&i.path) {
            if own.len() != i.new.len() {
                return Err(Fail::refused(format!(
                    "{file} has {} line{} for {}, and its squash has {} commit{}: nothing written",
                    own.len(),
                    if own.len() == 1 { "" } else { "s" },
                    i.path,
                    i.new.len(),
                    if i.new.len() == 1 { "" } else { "s" }
                )));
            }
            i.lines.clone_from(own);
        }
    }
    guard(&look, &s.repo, &p.start, &p.groups, &lines)?;
    let own: Vec<String> = sections.values().flatten().cloned().collect();
    let mut hits = Vec::new();
    for (i, line) in own.iter().enumerate() {
        hits.extend(look.message_hits(&format!("submodule message {}", i + 1), line));
    }
    if !hits.is_empty() {
        return Err(Fail::refused(format!(
            "the submodule messages carry private names, nothing written:\n  {}",
            hits.join("\n  ")
        )));
    }
    guard_inners(&look, &inners)?;
    let built = tree_of(&s.repo, &p.groups[p.groups.len() - 1].end)?;
    tips_match(&built, &tree_of(&s.repo, &p.tip)?)?;
    let stamp = docket_core::clock::now().replace(':', "-");
    for i in &mut inners {
        squash_inner(i, &lines, &stamp)?;
    }
    let mut parent = p.start.parent.clone();
    let mut commits = Vec::new();
    for (n, (g, line)) in p.groups.iter().zip(&lines).enumerate() {
        let tree = relink(&s.repo, &g.end, &inners, n)?;
        parent = commit(&s.repo, &tree, &parent, line, &g.date)?;
        commits.push(parent.clone());
    }
    keep(&s.repo, &p.tip, &stamp)?;
    let work = format!("refs/heads/{}", s.work);
    git(&s.repo, &["update-ref", &work, &parent, &p.tip]).map_err(Fail::refused)?;
    in_step(&s.repo, &s.work, &p.tip, &parent, &inners);
    let replaced = replaced(&p.landings, &p.groups);
    let mut moved = moved(&s.repo, p, &commits)?.into_iter();
    for (n, ((g, sha), replaces)) in p.groups.iter().zip(&commits).zip(replaced).enumerate() {
        let plans: Vec<String> = g.finished.iter().chain(&g.partial).cloned().collect();
        let inner = inners
            .iter()
            .map(|i| InnerMoved {
                path: i.path.clone(),
                replaces: i
                    .moved
                    .iter()
                    .filter(|(group, _)| *group == n)
                    .map(|(_, m)| m.clone())
                    .collect(),
            })
            .filter(|i| !i.replaces.is_empty())
            .collect();
        let req = PublicationRequest {
            common: ctx.common(false)?,
            published: sha.clone(),
            work: sha.clone(),
            plans,
            replaces,
            moved: moved.next().unwrap_or_default(),
            inner,
        };
        let _: Publications = ctx.api.post("publication", &req)?;
        ctx.refresh();
    }
    Ok(Made {
        commits,
        head: parent,
        inners,
    })
}

/// What squashing each submodule the project names takes, those with a group end pinning one.
fn submodules(s: &Setup, p: &Plan) -> Result<Vec<Inner>> {
    let repos: Vec<String> = s.project["repos"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| r.as_str().map(str::to_string))
        .collect();
    let checkout = s.skills.get("checkout").map_or(".", String::as_str);
    let mut inners = Vec::new();
    for path in submodule_paths(&repos, checkout) {
        inners.extend(inner(&s.repo, s, &path, &p.groups, &p.start.parent)?);
    }
    Ok(inners)
}

/// The commits each group replaces: every commit its snapshots brought in.
fn replaced(l: &Landings, groups: &[Group]) -> Vec<Vec<String>> {
    let mut from = 0;
    groups
        .iter()
        .map(|g| {
            let to = l.snapshots.iter().position(|s| s.sha == g.end).unwrap_or(0) + 1;
            let all = l.brought[from..to].concat();
            from = to;
            all
        })
        .collect()
}

/// Where each commit of the squashed range went, by group: each snapshot and the commits it brought
/// in onto the commit of the first group whose end's tree is reached from it.
fn moved(repo: &Path, p: &Plan, commits: &[String]) -> Result<Vec<Vec<Moved>>> {
    let trees = first_parent_trees(repo, &format!("{}..{}", p.start.work, p.tip))?;
    let tree = |sha: &str| trees.get(sha).cloned().unwrap_or_default();
    let old: Vec<squashed::Snapshot> = p
        .landings
        .snapshots
        .iter()
        .zip(&p.landings.brought)
        .map(|(s, brought)| squashed::Snapshot {
            sha: s.sha.clone(),
            tree: tree(&s.sha),
            brought: brought.clone(),
        })
        .collect();
    let published: Vec<(String, String)> = commits
        .iter()
        .zip(&p.groups)
        .map(|(c, g)| (c.clone(), tree(&g.end)))
        .collect();
    let mut by_group = vec![Vec::new(); commits.len()];
    for m in place(&old, &published).moved {
        if let Some(n) = commits.iter().position(|c| *c == m.new) {
            by_group[n].push(m);
        }
    }
    Ok(by_group)
}

/// Each first-parent commit of `range` with its tree.
fn first_parent_trees(repo: &Path, range: &str) -> Result<HashMap<String, String>> {
    Ok(
        git(repo, &["log", "--first-parent", "--format=%H %T", range])
            .map_err(Fail::refused)?
            .lines()
            .filter_map(|l| l.split_once(' '))
            .map(|(sha, tree)| (sha.to_string(), tree.to_string()))
            .collect(),
    )
}

/// The old tip kept under a hidden ref named for the moment, a second squash in the same second
/// numbered after it.
fn keep(repo: &Path, tip: &str, stamp: &str) -> Result<()> {
    let mut name = format!("{SQUASHED}/{stamp}");
    let mut n = 1;
    while rev(repo, &name).is_some() {
        n += 1;
        name = format!("{SQUASHED}/{stamp}-{n}");
    }
    git(repo, &["update-ref", &name, tip, ""])
        .map(|_| ())
        .map_err(Fail::refused)
}

/// Each worktree on the work branch kept in step with it: the tree is the old tip's, so only a
/// submodule's gitlink in its index, still the old pin, is moved to the squashed one.
fn in_step(repo: &Path, work: &str, was: &str, now: &str, inners: &[Inner]) {
    let Ok(listed) = git(repo, &["worktree", "list", "--porcelain"]) else {
        return;
    };
    let branch = format!("branch refs/heads/{work}");
    let mut path = "";
    for line in listed.lines() {
        if let Some(p) = line.strip_prefix("worktree ") {
            path = p;
        } else if line == branch {
            for i in inners {
                let (Ok(Some(old)), Ok(Some(new))) =
                    (pin_at(repo, was, &i.path), pin_at(repo, now, &i.path))
                else {
                    continue;
                };
                let tree = Path::new(path);
                let staged = git(tree, &["ls-files", "-s", "--", &i.path]).unwrap_or_default();
                if old != new && staged.split_whitespace().nth(1) == Some(old.as_str()) {
                    let info = format!("160000,{new},{}", i.path);
                    let _ = git(tree, &["update-index", "--cacheinfo", &info]);
                }
            }
        }
    }
}

/// When the work branch is not the remote ref's branch (the old setup's landing branch), the local
/// branch of that name is moved onto the squashed head when it holds nothing the head lacks, and the
/// owner is told how to make it the work branch.
fn follow(s: &Setup, head: &str) {
    let branch = s.target.branch();
    if branch == s.work {
        return;
    }
    let reference = format!("refs/heads/{branch}");
    if let Some(at) = rev(&s.repo, &reference) {
        let moved = if git(&s.repo, &["merge-base", "--is-ancestor", &at, head]).is_err() {
            Err(format!("{branch} holds commits {} lacks", s.work))
        } else {
            match checked_out(&s.repo, branch) {
                Some(tree) => git(&tree, &["merge", "--ff-only", "--quiet", head]).map(|_| ()),
                None => git(&s.repo, &["update-ref", &reference, head, &at]).map(|_| ()),
            }
        };
        if let Err(why) = moved {
            println!("{branch} is left where it was: {why}");
        }
    }
    println!(
        "the work branch is {}, not {branch}: the owner runs docket skills set work {branch}, then deletes {}",
        s.work, s.work
    );
}

/// The worktree that has `branch` checked out, if any.
fn checked_out(repo: &Path, branch: &str) -> Option<PathBuf> {
    let listed = git(repo, &["worktree", "list", "--porcelain"]).ok()?;
    let want = format!("branch refs/heads/{branch}");
    let mut path = "";
    for line in listed.lines() {
        if let Some(p) = line.strip_prefix("worktree ") {
            path = p;
        } else if line == want {
            return Some(PathBuf::from(path));
        }
    }
    None
}

/// `docket squash --pushed REF --range RANGE`, which the pre-push hook runs: a push of the work
/// branch of a project that squashes is refused when it adds a commit no squash wrote. Any other
/// ref, or a checkout of no project that squashes, passes.
///
/// # Errors
/// The push adds an unsquashed commit, or the server or the checkout cannot be read.
pub fn pushed(ctx: &mut Ctx, reference: &str, range: &str) -> Result<i32> {
    if ctx.project().is_err() {
        return Ok(0);
    }
    let Ok(s) = setup(ctx) else {
        return Ok(0);
    };
    if reference != format!("refs/heads/{}", s.work) {
        return Ok(0);
    }
    let mut args = vec!["rev-list"];
    args.extend(range.split_whitespace());
    let adds: Vec<String> = git(&s.repo, &args)
        .map_err(Fail::refused)?
        .lines()
        .map(str::to_string)
        .collect();
    let listed = publications(ctx)?;
    let bad = unpublished(&adds, &listed);
    let Some(first) = bad.last() else {
        return Ok(0);
    };
    Err(Fail::refused(format!(
        "the push adds {} commit{} to {} that no squash wrote, the oldest {first}: run docket squash first, or push with --no-verify",
        bad.len(),
        if bad.len() == 1 { "" } else { "s" },
        s.work
    )))
}

/// `docket squash --index`: each old tip kept under `refs/docket/squashed/` walked back to where
/// the work branch left it, every commit of that range placed on the work branch's published
/// commits by tree and recorded in the squash map where it holds none yet. Prints, for each kept
/// tip, what it recorded and each commit it could not place.
///
/// # Errors
/// The project does not squash, the checkout or the server cannot be read, or git refuses.
pub fn index(ctx: &mut Ctx) -> Result<i32> {
    let s = setup(ctx)?;
    let work = rev(&s.repo, &format!("refs/heads/{}", s.work))
        .ok_or_else(|| Fail::refused(format!("{} is no branch in this checkout", s.work)))?;
    let kept = git(
        &s.repo,
        &[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            SQUASHED,
        ],
    )
    .map_err(Fail::refused)?;
    let kept: Vec<(&str, &str)> = kept.lines().filter_map(|l| l.split_once(' ')).collect();
    if kept.is_empty() {
        println!("no squash is kept under {SQUASHED}/ in this checkout");
        return Ok(0);
    }
    for (name, tip) in kept {
        let Ok(base) = git(&s.repo, &["merge-base", tip, &work]) else {
            println!("{name}: shares no commit with {}, nothing placed", s.work);
            continue;
        };
        let placed = placed_on(&s.repo, &base, tip, &work)?;
        let req = SquashedRequest {
            common: ctx.common(false)?,
            repo: WORK_REPO.to_string(),
            moved: placed.moved.clone(),
        };
        let recorded: SquashedRecorded = ctx.api.post("squashed", &req)?;
        println!(
            "{name}: placed {} of {} commits, recorded {} the map lacked",
            placed.moved.len(),
            placed.moved.len() + placed.unplaced.len(),
            recorded.recorded
        );
        for sha in &placed.unplaced {
            println!(
                "  {sha} could not be placed: no published commit carries its tree or a later one"
            );
        }
    }
    Ok(0)
}

/// The commits of the old chain `base..tip` placed on the work branch's first-parent commits
/// `base..work`.
fn placed_on(repo: &Path, base: &str, tip: &str, work: &str) -> Result<squashed::Placed> {
    let (snapshots, brought) = walk(repo, base, tip)?;
    let trees = first_parent_trees(repo, &format!("{base}..{tip}"))?;
    let old: Vec<squashed::Snapshot> = snapshots
        .iter()
        .zip(brought)
        .map(|(s, brought)| squashed::Snapshot {
            sha: s.sha.clone(),
            tree: trees.get(&s.sha).cloned().unwrap_or_default(),
            brought,
        })
        .collect();
    let published: Vec<(String, String)> = git(
        repo,
        &[
            "log",
            "--first-parent",
            "--reverse",
            "--format=%H %T",
            &format!("{base}..{work}"),
        ],
    )
    .map_err(Fail::refused)?
    .lines()
    .filter_map(|l| l.split_once(' '))
    .map(|(sha, tree)| (sha.to_string(), tree.to_string()))
    .collect();
    Ok(place(&old, &published))
}

/// Prints the push commands, each submodule's first and the parent's last, and returns them.
fn print_pushes(s: &Setup, inners: &[Inner]) -> Vec<String> {
    let (remote, branch) = (s.target.name(), s.target.branch());
    let mut pushes = Vec::new();
    for i in inners.iter().filter(|i| !i.new.is_empty()) {
        println!(
            "squashed {} commits on {} in {}",
            i.new.len(),
            i.branch,
            i.path
        );
        let line = format!("git -C {} push {remote} {}:{branch}", i.path, i.branch);
        println!("{line}");
        pushes.push(line);
    }
    pushes.push(push_command(&s.work, &s.target.remote));
    pushes
}

fn rev(repo: &Path, what: &str) -> Option<String> {
    git(repo, &["rev-parse", "--verify", "--quiet", what])
        .ok()
        .filter(|s| !s.is_empty())
}

fn tree_of(repo: &Path, commit: &str) -> Result<String> {
    git(repo, &["rev-parse", &format!("{commit}^{{tree}}")]).map_err(Fail::refused)
}

/// Refuses a last squashed tree that is not the work tip's.
fn tips_match(built: &str, tip: &str) -> Result<()> {
    if built == tip {
        return Ok(());
    }
    Err(Fail::refused(format!(
        "the last squashed tree {built} is not the work tip's tree {tip}: the work branch moved or was rewritten, nothing written"
    )))
}

/// Where the next squash starts: above the newest of the remote ref and the publications the work
/// branch holds, or, on a work branch apart from the remote, on the remote after the landings it
/// already carries.
fn start_of(
    repo: &Path,
    target: &Publish,
    tip: &str,
    publications: &[Publication],
) -> Result<Start> {
    let remote =
        rev(repo, &format!("refs/remotes/{}^{{commit}}", target.remote)).ok_or_else(|| {
            Fail::refused(format!(
                "{} is no ref in this checkout: fetch the remote first",
                target.remote
            ))
        })?;
    let merge_base = git(repo, &["merge-base", &remote, tip]).ok();
    let ancestor = |a: &str, b: &str| {
        rev(repo, &format!("{a}^{{commit}}")).is_some()
            && git(repo, &["merge-base", "--is-ancestor", a, b]).is_ok()
    };
    start_at(tip, &remote, publications, merge_base.as_deref(), ancestor)
        .map_err(|e| Fail::refused(e.0))
}

/// The first-parent snapshots after `from`, oldest first, and the commits each brought in.
fn walk(repo: &Path, from: &str, tip: &str) -> Result<(Vec<Snapshot>, Vec<Vec<String>>)> {
    let range = format!("{from}..{tip}");
    let listed = git(
        repo,
        &[
            "rev-list",
            "--first-parent",
            "--reverse",
            "--format=%H %cI",
            &range,
        ],
    )
    .map_err(Fail::refused)?;
    let mut snapshots: Vec<Snapshot> = Vec::new();
    for line in listed.lines().filter(|l| !l.starts_with("commit ")) {
        let (sha, date) = line.split_once(' ').unwrap_or((line, ""));
        snapshots.push(Snapshot {
            sha: sha.to_string(),
            date: date.to_string(),
            items: Vec::new(),
        });
    }
    let mut brought = Vec::new();
    let mut before = from.to_string();
    for s in &snapshots {
        let these: Vec<String> = git(repo, &["rev-list", &format!("{before}..{}", s.sha)])
            .map_err(Fail::refused)?
            .lines()
            .map(str::to_string)
            .collect();
        brought.push(these);
        before.clone_from(&s.sha);
    }
    Ok((snapshots, brought))
}

/// The first-parent snapshots after `from`, each with the commits and the items whose close sha it
/// brought in.
fn landings(ctx: &mut Ctx, slug: &str, repo: &Path, from: &str, tip: &str) -> Result<Landings> {
    let (mut snapshots, brought) = walk(repo, from, tip)?;
    let mut at: HashMap<String, usize> = HashMap::new();
    for (i, these) in brought.iter().enumerate() {
        at.extend(these.iter().map(|l| (l.clone(), i)));
    }
    let rows = ctx
        .api
        .every("/items", &serde_json::json!({ "project": slug }))?;
    let rows: &[Value] = rows.as_array().map_or(&[], Vec::as_slice);
    let plan_of: HashMap<i64, &str> = rows
        .iter()
        .filter(|r| r["item_type"] == "plan")
        .filter_map(|r| Some((r["rid"].as_i64()?, r["id"].as_str()?)))
        .collect();
    let mut open: BTreeMap<String, usize> = BTreeMap::new();
    let mut titles = BTreeMap::new();
    for r in rows {
        let plan = r["parent_rid"]
            .as_i64()
            .and_then(|p| plan_of.get(&p))
            .map(|p| (*p).to_string());
        let (Some(id), Some(state)) = (r["id"].as_str(), r["state"].as_str()) else {
            continue;
        };
        if let Some(plan) = &plan {
            let n = open.entry(plan.clone()).or_default();
            if state != "done" && state != "dropped" {
                *n += 1;
            }
        }
        if state != "done" {
            continue;
        }
        let landed: BTreeSet<usize> = shas(r["resolution"].as_str().unwrap_or_default())
            .iter()
            .filter_map(|s| rev(repo, &format!("{s}^{{commit}}")))
            .filter_map(|full| at.get(&full).copied())
            .collect();
        if let Some(&i) = landed.iter().next() {
            snapshots[i].items.push(Landed {
                item: id.to_string(),
                plan,
            });
            titles.insert(
                id.to_string(),
                r["title"].as_str().unwrap_or_default().to_string(),
            );
        }
    }
    Ok(Landings {
        snapshots,
        brought,
        titles,
        open,
    })
}

/// The snapshots each group spans: from the one after the previous group's end to its own.
fn spans<'a>(l: &'a Landings, groups: &[Group]) -> Vec<&'a [Snapshot]> {
    let mut from = 0;
    groups
        .iter()
        .map(|g| {
            let to = l.snapshots.iter().position(|s| s.sha == g.end).unwrap_or(0) + 1;
            let span = &l.snapshots[from..to];
            from = to;
            span
        })
        .collect()
}

fn print_proposals(l: &Landings, groups: &[Group]) {
    for (g, span) in groups.iter().zip(spans(l, groups)) {
        println!("{}  {}", g.end, g.date);
        if !g.finished.is_empty() {
            println!("  plans finished: {}", g.finished.join(", "));
        }
        if !g.partial.is_empty() {
            println!("  plans in part:  {}", g.partial.join(", "));
        }
        for item in span.iter().flat_map(|s| &s.items) {
            let title = l.titles.get(&item.item).map_or("", String::as_str);
            println!("    {}  {title}", item.item);
        }
    }
    println!(
        "{} commit{}: docket squash --messages FILE, one line each, oldest first",
        groups.len(),
        if groups.len() == 1 { "" } else { "s" }
    );
}

/// Each submodule's proposed commits, with the group each pin first appears in.
fn print_submodules(s: &Setup, p: &Plan) -> Result<()> {
    for i in submodules(s, p)? {
        println!("[{}]", i.path);
        for (pin, n) in &i.new {
            let subject = git(&i.dir, &["log", "-1", "--format=%s", pin]).unwrap_or_default();
            println!("  {pin}  group {}  {}", n + 1, subject.trim());
        }
        println!(
            "{} commit{}: a [{}] section of the messages file, one line each, oldest first",
            i.new.len(),
            if i.new.len() == 1 { "" } else { "s" },
            i.path
        );
    }
    Ok(())
}

/// The messages file: the parent's lines, one per group, then a section per submodule, a line
/// `[path]` followed by that submodule's lines, oldest first.
struct Messages {
    lines: Vec<String>,
    sections: BTreeMap<String, Vec<String>>,
}

/// The non-blank lines of the messages file, one per group, and its submodule sections.
fn message_lines(file: &str, groups: usize) -> Result<Messages> {
    let text = std::fs::read_to_string(file).map_err(|e| Fail::refused(format!("{file}: {e}")))?;
    let mut lines: Vec<String> = Vec::new();
    let mut sections: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut open: Option<String> = None;
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some(path) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            let path = path.trim().to_string();
            if sections.insert(path.clone(), Vec::new()).is_some() {
                return Err(Fail::refused(format!(
                    "{file} has two sections for {path}: nothing written"
                )));
            }
            open = Some(path);
        } else if let Some(path) = &open {
            sections
                .entry(path.clone())
                .or_default()
                .push(line.to_string());
        } else {
            lines.push(line.to_string());
        }
    }
    if lines.len() != groups {
        return Err(Fail::refused(format!(
            "{file} has {} message line{}, and the squash has {groups} commit{}: nothing written",
            lines.len(),
            if lines.len() == 1 { "" } else { "s" },
            if groups == 1 { "" } else { "s" }
        )));
    }
    Ok(Messages { lines, sections })
}

/// Runs the private guard over every message and every diff the squashed commits would carry.
fn guard(
    look: &Look,
    repo: &Path,
    start: &Start,
    groups: &[Group],
    lines: &[String],
) -> Result<()> {
    let mut found: Vec<String> = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        found.extend(look.message_hits(&format!("message {}", i + 1), line));
    }
    let mut before = start.parent.clone();
    for (i, g) in groups.iter().enumerate() {
        let diff = git(
            repo,
            &[
                "diff",
                "--no-color",
                "--no-ext-diff",
                "-U0",
                &before,
                &g.end,
            ],
        )
        .map_err(Fail::refused)?;
        found.extend(
            look.diff_hits(&diff)
                .into_iter()
                .map(|h| format!("commit {}: {h}", i + 1)),
        );
        before.clone_from(&g.end);
    }
    if found.is_empty() {
        return Ok(());
    }
    Err(Fail::refused(format!(
        "the private guard refuses the squash, nothing written:\n{}",
        found.join("\n")
    )))
}

/// The paths inside the checkout of the project's repos that sit under it. A repo is listed
/// relative to the root and the checkout is a path under the root, so a repo's path here is its
/// own less the checkout's. The checkout itself and a repo outside it are none.
fn submodule_paths(repos: &[String], checkout: &str) -> Vec<String> {
    let clean = |p: &str| {
        let p = p.trim_end_matches('/');
        p.strip_prefix("./").unwrap_or(p).to_string()
    };
    let checkout = clean(checkout);
    repos
        .iter()
        .filter(|r| !r.starts_with('~') && !Path::new(r.as_str()).is_absolute())
        .filter_map(|r| {
            let r = clean(r);
            let inside = if checkout.is_empty() || checkout == "." {
                Some(r.as_str())
            } else {
                r.strip_prefix(&format!("{checkout}/"))
            };
            inside
                .filter(|p| !p.is_empty() && *p != ".")
                .map(str::to_string)
        })
        .collect()
}

/// The commit a snapshot pins at `path`, `None` when it has no submodule there.
fn pin_at(repo: &Path, snapshot: &str, path: &str) -> Result<Option<String>> {
    let links = crate::job::gitlinks(repo, &["ls-tree", "-z", snapshot, "--", path], 2)
        .map_err(Fail::refused)?;
    Ok(links
        .into_iter()
        .find(|(p, _)| p == path)
        .map(|(_, sha)| sha))
}

/// What squashing the submodule at `path` takes, `None` when no group end pins one there. A
/// commit the squash starts above (the commit `start` pins, or the remote ref) is public as it
/// stands; one whose tree a squashed commit carries maps to that commit; every other one pinned at
/// a group end gets a squashed commit of its own, and the branch's commits past the work tip's pin
/// are carried over. A pinned commit this repository lacks is refused.
fn inner(
    repo: &Path,
    s: &Setup,
    path: &str,
    groups: &[Group],
    start: &str,
) -> Result<Option<Inner>> {
    let mut at = Vec::new();
    for g in groups {
        at.push(pin_at(repo, &g.end, path)?);
    }
    if at.iter().all(Option::is_none) {
        return Ok(None);
    }
    let dir = repo.join(path);
    if !crate::job::is_repository(&dir) {
        return Err(Fail::refused(format!(
            "the submodule {path} is not checked out here: git submodule update --init, then squash again"
        )));
    }
    let Some(remote) = rev(
        &dir,
        &format!("refs/remotes/{}^{{commit}}", s.target.remote),
    ) else {
        return Err(Fail::refused(format!(
            "{} does not exist in the submodule {path} to squash onto: fetch its remote first",
            s.target.remote
        )));
    };
    let ancestor = |a: &str, b: &str| git(&dir, &["merge-base", "--is-ancestor", a, b]).is_ok();
    let branch =
        crate::replay::branch_in(&dir, &s.work).unwrap_or_else(|| s.target.branch().to_string());
    let was = rev(&dir, &format!("refs/heads/{branch}"));
    let base = pin_at(repo, start, path)?
        .filter(|s0| rev(&dir, &format!("{s0}^{{commit}}")).is_some() && ancestor(&remote, s0))
        .unwrap_or_else(|| remote.clone());
    let mut by_tree = HashMap::new();
    let walk = format!("^{remote}");
    for line in git(
        &dir,
        &["log", "--first-parent", "--format=%H %T", &base, &walk],
    )
    .map_err(Fail::refused)?
    .lines()
    {
        if let Some((sha, tree)) = line.split_once(' ') {
            by_tree
                .entry(tree.to_string())
                .or_insert_with(|| sha.to_string());
        }
    }
    let mut new = Vec::new();
    let mut planned = BTreeSet::new();
    let mut pins = Vec::new();
    for (n, (g, pin)) in groups.iter().zip(&at).enumerate() {
        let Some(pin) = pin.clone() else {
            pins.push(None);
            continue;
        };
        if rev(&dir, &format!("{pin}^{{commit}}")).is_some() && ancestor(&pin, &base) {
            pins.push(Some((pin, None)));
            continue;
        }
        let tree = tree_of(&dir, &pin).map_err(|_| {
            Fail::refused(format!(
                "{} pins the submodule {path} at {pin}, which {} does not hold: nothing written",
                g.end,
                dir.display()
            ))
        })?;
        if !by_tree.contains_key(&tree) && planned.insert(tree.clone()) {
            new.push((pin.clone(), n));
        }
        pins.push(Some((pin, Some(tree))));
    }
    let tail = match (&was, at.iter().rev().flatten().next()) {
        (Some(w), Some(last)) if !new.is_empty() => tail_of(&dir, &branch, path, w, last)?,
        _ => Vec::new(),
    };
    Ok(Some(Inner {
        path: path.to_string(),
        dir,
        branch,
        was: was.unwrap_or_default(),
        base,
        by_tree,
        new,
        pins,
        tail,
        lines: Vec::new(),
        moved: Vec::new(),
    }))
}

/// The commits on a submodule's branch at `was` past `last`, the work tip's pin, oldest first: none
/// when the branch is at or behind the pin.
///
/// # Errors
/// The branch is apart from the pin, so the squash cannot tell what to carry over.
fn tail_of(dir: &Path, branch: &str, path: &str, was: &str, last: &str) -> Result<Vec<String>> {
    let ancestor = |a: &str, b: &str| git(dir, &["merge-base", "--is-ancestor", a, b]).is_ok();
    if ancestor(was, last) {
        return Ok(Vec::new());
    }
    if !ancestor(last, was) {
        return Err(Fail::refused(format!(
            "{branch} in {path} is apart from the pinned commit {last}: nothing written"
        )));
    }
    Ok(git(
        dir,
        &[
            "rev-list",
            "--first-parent",
            "--reverse",
            &format!("{last}..{was}"),
        ],
    )
    .map_err(Fail::refused)?
    .lines()
    .map(str::to_string)
    .collect())
}

/// Runs the private guard over every diff the submodules' squashed commits would carry.
fn guard_inners(look: &Look, inners: &[Inner]) -> Result<()> {
    let mut found: Vec<String> = Vec::new();
    for i in inners {
        let mut before = i.base.clone();
        for (n, (pin, _)) in i.new.iter().enumerate() {
            let diff = git(
                &i.dir,
                &["diff", "--no-color", "--no-ext-diff", "-U0", &before, pin],
            )
            .map_err(Fail::refused)?;
            found.extend(
                look.diff_hits(&diff)
                    .into_iter()
                    .map(|h| format!("{} commit {}: {h}", i.path, n + 1)),
            );
            before.clone_from(pin);
        }
    }
    if found.is_empty() {
        return Ok(());
    }
    Err(Fail::refused(format!(
        "the private guard refuses the squash, nothing written:\n{}",
        found.join("\n")
    )))
}

/// The submodule's squashed commits made, each on its pinned commit's tree, dated as that commit
/// and carrying the message of the group that first pins it, the branch's later commits carried
/// over with their trees, and the branch moved onto them with its old tip kept. A checkout detached
/// at a rewritten commit is moved to its rewrite, which has the same tree.
fn squash_inner(i: &mut Inner, lines: &[String], stamp: &str) -> Result<()> {
    if i.new.is_empty() {
        return Ok(());
    }
    let mut parent = i.base.clone();
    let mut rewritten: HashMap<String, String> = HashMap::new();
    for (k, (pin, n)) in i.new.iter().enumerate() {
        let date = git(&i.dir, &["log", "-1", "--format=%cI", pin]).map_err(Fail::refused)?;
        let tree = tree_of(&i.dir, pin)?;
        let line = i.lines.get(k).unwrap_or(&lines[*n]);
        parent = commit(&i.dir, &tree, &parent, line, &date)?;
        i.by_tree.insert(tree, parent.clone());
        rewritten.insert(pin.clone(), parent.clone());
    }
    for old in &i.tail {
        parent = carry_over(&i.dir, old, &parent)?;
        rewritten.insert(old.clone(), parent.clone());
    }
    inner_moved(i, &rewritten, lines.len().saturating_sub(1))?;
    if !i.was.is_empty() {
        keep(&i.dir, &i.was, stamp)?;
    }
    let reference = format!("refs/heads/{}", i.branch);
    git(&i.dir, &["update-ref", &reference, &parent, &i.was]).map_err(Fail::refused)?;
    let detached = git(&i.dir, &["symbolic-ref", "--quiet", "HEAD"]).is_err();
    if detached
        && let Some(head) = rev(&i.dir, "HEAD")
        && let Some(onto) = rewritten.get(&head)
    {
        let _ = git(&i.dir, &["checkout", "--quiet", "--detach", onto]);
    }
    Ok(())
}

/// Where each of the submodule's commits the squash replaced went: every commit up to a pinned one
/// and past the commits before it onto that pin's squashed commit, its distance the commits after
/// it to the pin, 0 when it carries the pin's tree; each carried-over commit onto its copy, in the
/// last group.
fn inner_moved(i: &mut Inner, rewritten: &HashMap<String, String>, last: usize) -> Result<()> {
    let mut before = vec![i.base.clone()];
    for (pin, n) in &i.new {
        let Some(new) = rewritten.get(pin) else {
            continue;
        };
        let pin_tree = tree_of(&i.dir, pin)?;
        let mut args = vec!["log", "--reverse", "--format=%H %T", pin.as_str(), "--not"];
        args.extend(before.iter().map(String::as_str));
        let listed = git(&i.dir, &args).map_err(Fail::refused)?;
        let commits: Vec<(&str, &str)> = listed.lines().filter_map(|l| l.split_once(' ')).collect();
        for (k, (sha, tree)) in commits.iter().enumerate() {
            let behind = if *tree == pin_tree {
                0
            } else {
                commits.len() - 1 - k
            };
            i.moved.push((
                *n,
                Moved {
                    old: (*sha).to_string(),
                    new: new.clone(),
                    behind: Some(i64::try_from(behind).unwrap_or(i64::MAX)),
                },
            ));
        }
        before.push(pin.clone());
    }
    for old in &i.tail {
        if let Some(new) = rewritten.get(old) {
            i.moved.push((
                last,
                Moved {
                    old: old.clone(),
                    new: new.clone(),
                    behind: Some(0),
                },
            ));
        }
    }
    Ok(())
}

/// `old` made again on `parent` with its own tree, message, author and dates.
fn carry_over(dir: &Path, old: &str, parent: &str) -> Result<String> {
    let fields = git(
        dir,
        &[
            "log",
            "-1",
            "--format=%an%x00%ae%x00%aI%x00%cn%x00%ce%x00%cI%x00%B",
            old,
        ],
    )
    .map_err(Fail::refused)?;
    let f: Vec<&str> = fields.splitn(7, '\0').collect();
    let [an, ae, ad, cn, ce, cd, message] = f[..] else {
        return Err(Fail::refused(format!("git log {old}: unreadable")));
    };
    let tree = tree_of(dir, old)?;
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["commit-tree", &tree, "-p", parent, "-m", message])
        .env("GIT_AUTHOR_NAME", an)
        .env("GIT_AUTHOR_EMAIL", ae)
        .env("GIT_AUTHOR_DATE", ad)
        .env("GIT_COMMITTER_NAME", cn)
        .env("GIT_COMMITTER_EMAIL", ce)
        .env("GIT_COMMITTER_DATE", cd)
        .output()
        .map_err(|e| Fail::refused(format!("git: {e}")))?;
    if !out.status.success() {
        return Err(Fail::refused(format!(
            "git commit-tree: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// The tree group `n` squashes to: its snapshot's, with each submodule's gitlink pointing at the
/// squashed commit of the commit it pins.
fn relink(repo: &Path, snapshot: &str, inners: &[Inner], n: usize) -> Result<String> {
    let links: Vec<(&str, &str)> = inners
        .iter()
        .filter_map(|i| match &i.pins[n] {
            Some((_, Some(tree))) => Some((i.path.as_str(), i.by_tree[tree].as_str())),
            _ => None,
        })
        .collect();
    if links.is_empty() {
        return tree_of(repo, snapshot);
    }
    let index = scratch("index");
    let at = Some(index.as_path());
    let made = (|| {
        index_git(repo, at, &["read-tree", snapshot])?;
        for (path, sha) in &links {
            let info = format!("160000,{sha},{path}");
            index_git(repo, at, &["update-index", "--cacheinfo", &info])?;
        }
        index_git(repo, at, &["write-tree"])
    })();
    let _ = std::fs::remove_file(&index);
    made.map_err(Fail::refused)
}

/// A commit on `tree` over `parent`, dated `date`, by the repository's configured user.
fn commit(repo: &Path, tree: &str, parent: &str, message: &str, date: &str) -> Result<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["commit-tree", tree, "-p", parent, "-m", message])
        .env("GIT_AUTHOR_DATE", date)
        .env("GIT_COMMITTER_DATE", date)
        .output()
        .map_err(|e| Fail::refused(format!("git: {e}")))?;
    if !out.status.success() {
        return Err(Fail::refused(format!(
            "git commit-tree: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

#[cfg(test)]
#[path = "../tests/squash.rs"]
mod tests;
