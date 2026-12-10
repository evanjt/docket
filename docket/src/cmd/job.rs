//! `docket job`: run, list, stop and read the jobs a lead starts on this machine.

use std::path::PathBuf;

use crate::args::JobCmd;
use crate::ctx::Ctx;
use crate::fail::{Fail, Result};
use crate::job::{self, Launch, Row, Spec};
use crate::local;

/// The flags `docket job` reads from the command line around it.
pub struct Flags {
    pub json: bool,
    pub project: Option<String>,
    pub branch: Option<String>,
}

/// # Errors
/// The job cannot be started, found or stopped.
pub fn job(flags: &Flags, what: &JobCmd) -> Result<i32> {
    let root = job::state_root();
    match what {
        JobCmd::Run {
            id,
            runner,
            model,
            effort,
            role,
            repo,
            timeout,
        } => run(
            flags,
            &root,
            &Asked {
                id,
                runner,
                model,
                effort: effort.as_deref(),
                role,
                repos: repo,
                minutes: *timeout,
            },
        ),
        JobCmd::Status { job: name } => {
            status(flags, &root, name.as_ref());
            Ok(0)
        }
        JobCmd::Where { repo } => {
            if flags.project.as_deref().is_none_or(str::is_empty) {
                return Err(Fail::refused("docket job where needs -p SLUG"));
            }
            let mut ctx = Ctx::new(flags.json, flags.project.clone(), None)?;
            let slug = ctx.project()?;
            println!("{}", checkout(&mut ctx, &slug, repo.as_deref())?.display());
            Ok(0)
        }
        JobCmd::Remove {
            job: name,
            keep_branch,
        } => {
            let dir = job::find(&root, name, flags.project.as_deref()).map_err(Fail::refused)?;
            job::remove(&dir, *keep_branch, &clean_of(&dir)).map_err(Fail::refused)?;
            println!("removed {name}");
            Ok(0)
        }
        JobCmd::Diff { job: name } => {
            let dir = job::find(&root, name, flags.project.as_deref()).map_err(Fail::refused)?;
            let change = job::diff(&dir).map_err(Fail::refused)?;
            if flags.json {
                println!("{}", serde_json::to_string(&change).unwrap_or_default());
            } else {
                print!("{}", change.text());
            }
            Ok(0)
        }
        JobCmd::Report { dir } => report(dir),
        JobCmd::Settle { dir } => settle(dir),
        JobCmd::Kill { job: name } => {
            let dir = job::find(&root, name, flags.project.as_deref()).map_err(Fail::refused)?;
            job::kill(&dir).map_err(Fail::refused)?;
            println!("killed {name}");
            Ok(0)
        }
        JobCmd::Log { job: name, n } => {
            let dir = job::find(&root, name, flags.project.as_deref()).map_err(Fail::refused)?;
            println!("{}", job::tail(&dir, *n));
            Ok(0)
        }
    }
}

/// The `job_clean` facts of the project the job in `dir` belongs to. A server that cannot be
/// reached cleans nothing rather than keep the job from being removed.
fn clean_of(dir: &std::path::Path) -> job::Clean {
    let Some(project) = job::row(dir, job::now()).map(|r| r.project) else {
        return job::Clean::default();
    };
    let facts = Ctx::new(false, Some(project.clone()), None)
        .map_err(|e| e.to_string())
        .and_then(|ctx| ctx.api.facts(&project).map_err(|e| e.to_string()));
    match facts {
        Ok(f) => job::Clean::of(&f.skills),
        Err(e) => {
            eprintln!("job_clean not read for {project}, nothing cleaned: {e}");
            job::Clean::default()
        }
    }
}

/// What `docket job run` was asked for.
struct Asked<'a> {
    id: &'a str,
    runner: &'a str,
    model: &'a str,
    effort: Option<&'a str>,
    role: &'a str,
    repos: &'a [String],
    minutes: u64,
}

/// `docket job run`: the checkout found, the job started, its name and where it runs printed.
fn run(flags: &Flags, root: &std::path::Path, asked: &Asked) -> Result<i32> {
    let Asked {
        id,
        runner,
        model,
        effort,
        role,
        repos,
        minutes,
    } = *asked;
    let Some(branch) = flags.branch.clone().filter(|b| !b.is_empty()) else {
        return Err(Fail::refused(
            "docket job run needs --branch NAME, the branch the lead pushed here",
        ));
    };
    if flags.project.as_deref().is_none_or(str::is_empty) {
        return Err(Fail::refused("docket job run needs -p SLUG"));
    }
    let mut ctx = Ctx::new(flags.json, flags.project.clone(), Some(branch.clone()))?;
    let job_key = agent_key()?;
    let slug = ctx.project()?;
    let mut named: Vec<String> = Vec::new();
    for r in repos {
        if let Some(r) = docket_core::label::repo_path(r).map_err(|e| Fail::refused(e.0))?
            && !named.contains(&r)
        {
            named.push(r);
        }
    }
    let named = repos_to_place(named, &checkout_fact(&mut ctx, &slug)?);
    let repo = (named.len() == 1).then(|| named[0].clone());
    let mut checkouts = Vec::new();
    for r in &named {
        checkouts.push((r.clone(), checkout(&mut ctx, &slug, Some(r))?));
    }
    let facts = ctx.api.facts(&slug)?.skills;
    let provision = facts.get("provision").cloned();
    let clean = job::Clean::of(&facts);
    let spec = Spec {
        project: slug.clone(),
        id: crate::ctx::id(id)?,
        branch,
        runner: runner.to_string(),
        model: model.to_string(),
        effort: effort.filter(|e| !e.is_empty()).map(str::to_string),
        role: role.to_string(),
        provision,
        clean,
        repo,
        launch: Launch {
            reporter: std::env::current_exe().ok(),
            minutes,
            ..Launch::default()
        },
    };
    let name = job::name_of(&spec.branch);
    let env = [
        ("DOCKET_PROJECT", slug.as_str()),
        ("DOCKET_JOB", name.as_str()),
        ("DOCKET_KEY", job_key.as_str()),
    ];
    let started = if checkouts.len() > 1 {
        job::run_in_repos(&spec, &checkouts, root, &env, &job::program(runner))
    } else {
        let one = match checkouts.pop() {
            Some((_, c)) => c,
            None => checkout(&mut ctx, &slug, None)?,
        };
        job::run(&spec, &one, root, &env, &job::program(runner))
    }
    .map_err(Fail::refused)?;
    if flags.json {
        let out = serde_json::json!({
            "name": started.name,
            "dir": started.dir.display().to_string(),
            "worktree": started.worktree.display().to_string(),
            "pid": started.child.id(),
        });
        println!("{out}");
    } else {
        println!(
            "started {} (pid {}): {} on {}, {} {}{}, in {}",
            started.name,
            started.child.id(),
            spec.id,
            spec.branch,
            spec.runner,
            spec.model,
            spec.effort.map(|e| format!(" {e}")).unwrap_or_default(),
            started.worktree.display()
        );
    }
    Ok(0)
}

/// The key a job presents: the `job_key` line of the machine's client file, which the server must
/// know as an agent's. A job holding an owner key could answer as the owner, so none starts with
/// that key or without one.
fn agent_key() -> Result<String> {
    let config =
        docket_client::Config::load().map_err(|e| Fail::refused(format!("docket: {e}")))?;
    let file = docket_client::config::path().and_then(|p| std::fs::read_to_string(p).ok());
    let shown = docket_client::config::path().map_or_else(
        || "~/.config/docket/client".to_string(),
        |p| p.display().to_string(),
    );
    let Some(key) = file
        .as_deref()
        .and_then(|t| docket_client::config::field(t, "job_key"))
    else {
        return Err(Fail::refused(format!(
            "docket job run needs `job_key = ...` in {shown}: the agent key this machine's jobs present, so that no job holds an owner key"
        )));
    };
    let who: serde_json::Value = docket_client::Api::new(&docket_client::Config {
        server: config.server,
        key: key.clone(),
    })
    .and_then(|api| api.get("/whoami", &[]))
    .map_err(|e| {
        Fail::refused(format!(
            "docket job run: the job_key in {shown} is refused: {e}"
        ))
    })?;
    if who["owner"].as_bool() != Some(false) {
        return Err(Fail::refused(format!(
            "docket job run: the job_key in {shown} is an owner key; a job holds an agent key"
        )));
    }
    Ok(key)
}

/// `docket job report DIR`: the end of the job in `dir` posted to the claim of its item. The
/// reporter the job's wrapper runs, so it is the one place a job's end leaves its machine.
fn report(dir: &std::path::Path) -> Result<i32> {
    let Some(row) = job::row(dir, job::now()) else {
        return Err(Fail::refused(format!("{}: no job here", dir.display())));
    };
    if row.state == job::State::Running {
        return Err(Fail::refused(format!("{} is still running", row.name)));
    }
    let mut ctx = Ctx::new(false, Some(row.project.clone()), Some(row.branch.clone()))?;
    let common = ctx.common(false)?;
    let value = serde_json::to_value(&row).map_err(|e| Fail::refused(e.to_string()))?;
    let _: serde_json::Value = ctx.api.post(
        "job-report",
        &crate::cmd::dispatch::report_request(common, &row.id, &value),
    )?;
    Ok(0)
}

/// `docket job settle DIR`: the build in `dir` gated on the newest head before its report stands,
/// with the `gate`, `job_gate_tries`, `work` and `job_timeout` facts of its project. A project with
/// no gate fact settles nothing.
fn settle(dir: &std::path::Path) -> Result<i32> {
    let Some(meta) = job::meta(dir) else {
        return Err(Fail::refused(format!("{}: no job here", dir.display())));
    };
    if meta.role != "build" {
        return Ok(0);
    }
    let ctx = Ctx::new(false, Some(meta.project.clone()), Some(meta.branch.clone()))?;
    let facts = ctx.api.facts(&meta.project)?;
    let skills = docket_core::fact::merged(&facts.skills, &facts.owner);
    let Some(gate) = docket_core::fact::effective(&skills, "gate") else {
        return Ok(0);
    };
    let minutes = meta.minutes.unwrap_or_else(|| {
        docket_core::fact::effective(&skills, "job_timeout")
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(job::BUDGET)
    });
    let work = docket_core::fact::effective(&skills, "work").filter(|w| !w.is_empty());
    let program = job::program(&meta.runner);
    let plan = crate::settle::Plan {
        gate: &gate,
        tries: docket_core::fact::job_gate_tries(&skills),
        work: work.as_deref(),
        deadline: meta.started + minutes.saturating_mul(60),
        program: &program,
        env: Vec::new(),
    };
    let decided = crate::settle::settle(dir, &plan).map_err(Fail::refused)?;
    if let Some(d) = decided {
        println!("{} after {} resumes", d.report, d.resumes);
    }
    Ok(0)
}

/// One job as a line: name, state, item, runner and model, minutes, tokens and report.
#[must_use]
pub fn line(r: &Row) -> String {
    let tokens = r.tokens.map(|t| format!("{t} out")).unwrap_or_default();
    format!(
        "{:<24} {:<8} {:<6} {:<7} {:<6} {:<22} {:>4}m {:>10}  {}",
        r.name,
        if r.settling {
            "settling"
        } else {
            r.state.word()
        },
        r.id,
        r.role,
        r.runner,
        r.model,
        r.minutes,
        tokens,
        r.report.as_deref().unwrap_or("")
    )
}

/// The project's checkout on this machine: its first root that exists, then the repository `repo`
/// names under it, else the `checkout` fact's. Each machine resolves the path against its own root,
/// so roots bound at different depths on different machines name the same repository. A
/// repository not cloned here is refused, so a lead places the job on a machine that has it.
fn checkout(ctx: &mut Ctx, slug: &str, repo: Option<&str>) -> Result<PathBuf> {
    let dir = unchecked(ctx, slug, repo)?;
    if !dir.is_dir() {
        return Err(Fail::refused(format!(
            "{} is not on this machine: clone {} there",
            dir.display(),
            repo.unwrap_or("the checkout")
        )));
    }
    Ok(dir)
}

fn unchecked(ctx: &mut Ctx, slug: &str, repo: Option<&str>) -> Result<PathBuf> {
    if let Some(rel) = repo.filter(|r| docket_core::label::foreign(r).is_some()) {
        return local::resolve_repo(&ctx.roots.roots, "", rel).map_err(Fail::refused);
    }
    let roots = ctx.roots.of(slug);
    let Some(root) = roots
        .iter()
        .find(|r| std::path::Path::new(r.as_str()).is_dir())
    else {
        return Err(Fail::refused(format!(
            "{slug} is not bound on this machine: clone it and run docket bind {slug} from its root"
        )));
    };
    if let Some(rel) = repo {
        return Ok(local::expand(root, rel));
    }
    Ok(local::expand(root, &checkout_fact(ctx, slug)?))
}

/// The `checkout` fact: the repository under the root that jobs build in, `.` when unset.
fn checkout_fact(ctx: &mut Ctx, slug: &str) -> Result<String> {
    let facts = ctx.api.get("/facts", &[("project", slug.to_string())])?;
    Ok(facts["skills"]["checkout"]
        .as_str()
        .filter(|c| !c.is_empty())
        .unwrap_or(".")
        .to_string())
}

/// The repositories a job is placed in. An item naming only another project's repository also
/// gets the checkout's, since `provision` is written for the checkout and runs in the job
/// directory; an item naming nothing is left to the checkout alone.
fn repos_to_place(mut named: Vec<String>, checkout_fact: &str) -> Vec<String> {
    if named.len() == 1 && docket_core::label::foreign(&named[0]).is_some() {
        named.insert(0, checkout_fact.to_string());
    }
    named
}

#[cfg(test)]
#[path = "../tests/cmd_job.rs"]
mod tests;

/// The lines naming the builds left out of gate runs for a conflict, empty when the server cannot
/// be read: the rows of jobs on this machine stand without it.
fn left_out(flags: &Flags) -> Vec<String> {
    let Ok(mut ctx) = Ctx::new(flags.json, flags.project.clone(), None) else {
        return Vec::new();
    };
    ctx.read("/wip", &[])
        .map(|v| crate::cmd::land::conflict_lines(&crate::row::rows_of(&v)))
        .unwrap_or_default()
}

/// `docket job status`: the jobs on this machine, the gate runs of the project and the builds a gate
/// run left out for a conflict.
fn status(flags: &Flags, root: &std::path::Path, name: Option<&String>) {
    let rows: Vec<Row> = job::rows(root, job::now())
        .into_iter()
        .map(|(r, _)| r)
        .filter(|r| name.is_none_or(|n| &r.name == n))
        .filter(|r| flags.project.as_ref().is_none_or(|p| &r.project == p))
        .collect();
    let gates = match (&name, &flags.project) {
        (None, Some(p)) => job::gate_runs(root, p, job::now()),
        _ => Vec::new(),
    };
    let conflicts = if gates.is_empty() {
        Vec::new()
    } else {
        left_out(flags)
    };
    if flags.json {
        let mut all: Vec<serde_json::Value> = rows
            .iter()
            .filter_map(|r| serde_json::to_value(r).ok())
            .collect();
        all.extend(gates.into_iter().map(|mut g| {
            if g["role"] == "gate" {
                g["conflicts"] = serde_json::json!(conflicts);
            }
            g
        }));
        println!("{}", serde_json::Value::Array(all));
    } else if rows.is_empty() && gates.is_empty() {
        println!("no jobs on this machine");
    } else {
        for r in &rows {
            println!("{}", line(r));
        }
        for g in &gates {
            println!("{}", crate::cmd::dispatch::line(g));
        }
        for c in &conflicts {
            println!("{c}");
        }
    }
}
