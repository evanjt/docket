//! The lists: the queue, the owner's turn, claims, waits, questions, the digest, search and files.

use std::collections::BTreeMap;

use serde_json::Value;

use std::io::IsTerminal;

use docket_core::changelog::{Section, render};
use docket_core::rows::Row;
use docket_core::word::ItemType;

use crate::args::{OwnerQueue, Queue, Recent, SearchArgs};
use crate::cmd::list;
use crate::ctx::{Ctx, id};
use crate::fail::Result;
use crate::jsonout::{Json, cut, or_none};

use crate::row::{fmt_row, items_json, row_of, rows_of};

/// Rows as `--json`, or a line each, or the empty text.
pub fn print_rows(ctx: &Ctx, rows: &Value, empty: &str) {
    if ctx.json {
        ctx.emit(&items_json(rows, &[], &[]));
        return;
    }
    let rows = rows_of(rows);
    if rows.is_empty() {
        println!("{empty}");
        return;
    }
    for r in rows {
        println!("{}", fmt_row(&r, None));
    }
}

fn opt_id(text: Option<&String>) -> Result<Option<String>> {
    text.map(|t| id(t)).transpose()
}

/// # Errors
/// The project cannot be resolved, or the server refuses.
pub fn next(ctx: &mut Ctx, q: &Queue) -> Result<i32> {
    crate::cmd::published::settle_tags(ctx);
    let answer = ctx.read(
        "/next",
        &[
            ("full", (!ctx.json).then(|| "true".to_string())),
            ("n", Some(q.n.unwrap_or(10).to_string())),
            ("complexity", q.complexity.clone()),
            ("key", q.key.clone()),
            ("label", q.label.clone()),
            ("area", q.area.clone()),
            ("repo", q.repo.clone()),
            ("release", q.release.clone()),
            ("under", opt_id(q.under.as_ref())?),
            ("role", (!q.role.is_empty()).then(|| q.role.join(","))),
            ("priority", q.priority.clone()),
            ("any_release", q.any_release.then(|| "true".to_string())),
        ],
    )?;
    let rows = if ctx.json {
        answer.clone()
    } else {
        answer["rows"].clone()
    };
    if !ctx.json
        && let Some(why) = answer["halt"].as_str()
    {
        println!("Halt: {why}\n");
    }
    if !ctx.json {
        let red = crate::cmd::land::red_lines(&crate::job::state_root(), &ctx.project()?);
        for line in &red {
            println!("{line}");
        }
        if !red.is_empty() {
            println!();
        }
    }
    if !ctx.json {
        let stalls = &answer;
        for line in stalls["stalls"].as_array().into_iter().flatten() {
            if let Some(line) = line.as_str() {
                println!("Stall: {line}");
            }
        }
        if stalls["stalls"].as_array().is_some_and(|l| !l.is_empty()) {
            println!();
        }
    }
    if !ctx.json
        && let Some(line) = crate::cmd::published::offer(ctx)
    {
        println!("{line}\n");
    }
    let later = answer["later"].as_u64().unwrap_or(0);
    let empty = match answer["current"].as_str() {
        Some(release) if later > 0 && !ctx.json => format!(
            "Nothing for an agent in {release}. Later releases hold {later} ready: docket next --any-release"
        ),
        _ if later > 0 && !ctx.json => format!(
            "Nothing for an agent now. Later releases hold {later} ready: docket next --any-release"
        ),
        _ => "Nothing for an agent right now.".to_string(),
    };
    print_rows(ctx, &rows, &empty);
    Ok(0)
}

/// # Errors
/// As `next`.
pub fn todo(ctx: &mut Ctx, q: &OwnerQueue) -> Result<i32> {
    crate::cmd::published::settle_push(ctx);
    crate::cmd::published::settle_tags(ctx);
    let pairs = [
        ("n", q.n.map(|n| n.to_string())),
        ("key", q.key.clone()),
        ("label", q.label.clone()),
        ("area", q.area.clone()),
        ("priority", q.priority.clone()),
    ];
    if ctx.json {
        let rows = ctx.read("/todo", &pairs)?;
        ctx.emit(&items_json(&rows, &[], &["owner_group"]));
        return Ok(0);
    }
    let mut asked = pairs.to_vec();
    asked.push(("waiting", Some("true".to_string())));
    let answer = ctx.read("/todo", &asked)?;
    let rows = answer["rows"].clone();
    let waiting = answer["waiting"].as_u64().unwrap_or(0);
    let list = rows.as_array().cloned().unwrap_or_default();
    if list.is_empty() {
        println!("Nothing waiting on you.");
    }
    let mut group = "";
    for v in &list {
        let now = v["owner_group"].as_str().unwrap_or_default();
        if now != group {
            println!("{}:", group_title(now));
            group = now;
        }
        println!("{}", fmt_row(&row_of(v), None));
    }
    if waiting > 0 {
        println!("\n{waiting} more wait on something first.");
    }
    Ok(0)
}

fn group_title(group: &str) -> &str {
    match group {
        "derived" => "Derived by agents, to confirm or overturn with answer",
        "question" => "Questions",
        "hold" => "A device or thing in hand",
        "access" => "An account or store",
        "act" => "An action from your machine",
        "judge" => "A judgement",
        _ => "Not said what is needed",
    }
}

/// # Errors
/// As `next`.
pub fn wip(ctx: &mut Ctx, host: Option<&String>) -> Result<i32> {
    let pairs = [("host", host.cloned())];
    let rows = ctx.read("/wip", &pairs)?;
    if ctx.json {
        ctx.emit(&items_json(&rows, &[], &["claim_land"]));
        return Ok(0);
    }
    let rows = rows_of(&rows);
    if rows.is_empty() {
        println!("Nothing claimed.");
        return Ok(0);
    }
    let shares = ctx.read("/shares", &pairs)?;
    let now = crate::cmd::status::now();
    let colour = std::io::stdout().is_terminal();
    for (i, (word, held)) in list::wip_groups(&rows, now).into_iter().enumerate() {
        if i > 0 {
            println!();
        }
        println!("{}", list::wip_head(&word, held.len(), colour));
        for (r, minutes) in held {
            let about = shares
                .as_array()
                .and_then(|a| a.iter().find(|s| s["id"] == r.id.as_str()))
                .cloned()
                .unwrap_or_default();
            println!(
                "{}",
                list::wip_row(&word, &r, minutes, about["flag"].as_str(), now)
            );
            for s in about["shares"].as_array().into_iter().flatten() {
                println!("       {}", shares_text(s));
            }
        }
    }
    Ok(0)
}

/// `shares a.rs, b.rs with B3, held by x on y: the later landing rebases onto the earlier`.
#[must_use]
pub fn shares_text(s: &Value) -> String {
    let paths: Vec<&str> = s["paths"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let shown = paths.iter().take(5).copied().collect::<Vec<_>>().join(", ");
    let rest = if paths.len() > 5 {
        format!(" and {} more", paths.len() - 5)
    } else {
        String::new()
    };
    format!(
        "shares {shown}{rest} with {}, held by {} on {}: the later landing rebases onto the earlier",
        s["holder"].as_str().unwrap_or_default(),
        or_none(s["branch"].as_str()),
        or_none(s["host"].as_str())
    )
}

/// # Errors
/// As `next`.
pub fn waiting(ctx: &mut Ctx, on: Option<&String>) -> Result<i32> {
    let rows = ctx.read("/waiting", &[("on", on.cloned())])?;
    if ctx.json {
        print_rows(ctx, &rows, "Nothing.");
        return Ok(0);
    }
    let targets: Vec<Value> = rows
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| r["wait_target"].clone())
        .collect();
    let rows = rows_of(&rows);
    if rows.is_empty() {
        println!("Nothing waiting.");
        return Ok(0);
    }
    let mut last: Option<String> = None;
    for (r, t) in rows.iter().zip(&targets) {
        let wref = or_none(r.wait_ref.as_deref()).to_string();
        let title = t["title"].as_str().unwrap_or_default();
        if last.as_ref() != Some(&wref) {
            if r.wait_on.as_deref() == Some("condition") {
                println!("\nuntil: {}  ({wref}, for the owner)", cut(title, 70));
            } else {
                println!(
                    "\n{wref}  {}  {}",
                    t["word"].as_str().unwrap_or_default(),
                    cut(title, 70)
                );
            }
            last = Some(wref);
        }
        println!(
            "  {:<6} {}  (since {})",
            r.id,
            cut(&r.title, 80),
            or_none(r.wait_since.as_deref())
        );
    }
    Ok(0)
}

/// The keys that hold questions: the one docket fixes for the type.
#[must_use]
pub fn question_keys() -> Vec<String> {
    vec![ItemType::Question.key().to_string()]
}

/// Decided questions, open or done, closest to an undecided question: at most n.
///
/// # Errors
/// The server refuses.
pub fn decided_like(ctx: &mut Ctx, r: &Row, qkeys: &[String], n: usize) -> Result<Vec<Row>> {
    if !qkeys.contains(&r.key) || r.decision.as_deref().is_some_and(|d| !d.is_empty()) {
        return Ok(Vec::new());
    }
    let near = ctx.read(
        &format!("/similar/{}", r.id),
        &[("n", Some((n * 5).to_string()))],
    )?;
    Ok(rows_of(&near)
        .into_iter()
        .filter(|x| qkeys.contains(&x.key) && x.decision.as_deref().is_some_and(|d| !d.is_empty()))
        .take(n)
        .collect())
}

/// The prior decisions close to an open question, and how to answer it from one.
///
/// # Errors
/// The server refuses.
pub fn print_decided_like(ctx: &mut Ctx, r: &Row, qkeys: &[String]) -> Result<()> {
    let twins = decided_like(ctx, r, qkeys, 3)?;
    if twins.is_empty() {
        return Ok(());
    }
    println!(
        "\nDecided questions close to this one. When one settles it, answer it:\n  docket answer {} \"the choice\" --derived \"Q<n>, what it decided\"",
        r.id
    );
    for t in twins {
        println!(
            "  {:<6} {}\n         decided: {}",
            t.id,
            cut(&t.title, 70),
            cut(t.decision.as_deref().unwrap_or_default(), 110)
        );
    }
    Ok(())
}

/// # Errors
/// As `next`.
pub fn questions(ctx: &mut Ctx, label: Option<&String>) -> Result<i32> {
    let rows = ctx.read(
        "/questions",
        &[
            ("label", label.cloned()),
            ("close_to", Some("true".to_string())),
        ],
    )?;
    if ctx.json {
        print_rows(ctx, &rows, "Nothing.");
        return Ok(0);
    }
    let twins: Vec<Option<Row>> = rows
        .as_array()
        .map(|a| {
            a.iter()
                .map(|r| serde_json::from_value(r["close_to"].clone()).ok())
                .collect()
        })
        .unwrap_or_default();
    let rows = rows_of(&rows);
    if rows.is_empty() {
        println!("No open questions.");
        return Ok(0);
    }
    let mut waiters: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for w in rows_of(&ctx.read("/waiting", &[("on", Some("item".into()))])?) {
        waiters
            .entry(w.wait_ref.clone().unwrap_or_default())
            .or_default()
            .push(w.id);
    }
    println!(
        "{} open questions, by area. These are decisions, not work:",
        rows.len()
    );
    let mut last: Option<Option<String>> = None;
    for (i, r) in rows.iter().enumerate() {
        if last.as_ref() != Some(&r.area) {
            last = Some(r.area.clone());
            println!(
                "\n  -- {}",
                r.area
                    .as_deref()
                    .filter(|a| !a.is_empty())
                    .unwrap_or("no area")
            );
        }
        print_question(i + 1, r, twins.get(i).and_then(Option::as_ref), &waiters);
    }
    println!(
        "\nAnswer one with: docket answer Q7 \"the decision\", or --derived \"basis\" when a prior decision settles it."
    );
    Ok(0)
}

fn print_question(i: usize, r: &Row, twin: Option<&Row>, waiters: &BTreeMap<String, Vec<String>>) {
    let flag = if r.turn.as_deref() == Some("agent") {
        format!(
            "   <- agent's turn: {}",
            cut(
                r.turn_note
                    .as_deref()
                    .filter(|n| !n.is_empty())
                    .unwrap_or("being prepared"),
                60
            )
        )
    } else if r.wait_on.as_deref().is_some_and(|w| !w.is_empty()) {
        format!("   <- waits on {}", or_none(r.wait_ref.as_deref()))
    } else {
        String::new()
    };
    println!("  {i:>2}. {:<5} {}{flag}", r.id, cut(&r.title, 75));
    if let Some(held) = waiters.get(&r.id) {
        let mut held = held.clone();
        held.sort();
        println!("          holds {}", held.join(", "));
    }
    if let Some(twin) = twin {
        println!(
            "          close to decided {}: {}",
            twin.id,
            cut(twin.decision.as_deref().unwrap_or_default(), 70)
        );
    }
}

/// # Errors
/// As `next`.
pub fn research(ctx: &mut Ctx) -> Result<i32> {
    let rows = ctx.read("/research", &[])?;
    print_rows(ctx, &rows, "No decided question owes work items.");
    Ok(0)
}

/// # Errors
/// As `next`.
pub fn derived(ctx: &mut Ctx, n: Option<i64>) -> Result<i32> {
    let rows = ctx.read("/derived", &[("n", Some(n.unwrap_or(40).to_string()))])?;
    let list = rows.as_array().cloned().unwrap_or_default();
    if ctx.json {
        let keys = ["id", "state", "at", "title", "chose", "basis"];
        ctx.emit(&Json::List(
            list.iter().map(|d| Json::pick(d, &keys)).collect(),
        ));
        return Ok(0);
    }
    if list.is_empty() {
        println!("No derived decisions.");
        return Ok(0);
    }
    println!(
        "{} derived decisions, newest first. Overturn a question's with docket answer, a ticket's by reopening it:",
        list.len()
    );
    for d in list {
        let s = |k: &str| d[k].as_str().unwrap_or_default().to_string();
        println!(
            "\n  {:<5} {:<7} {}  {}",
            s("id"),
            s("state"),
            cut(&s("at"), 10),
            cut(&s("title"), 70)
        );
        println!("        chose: {}", cut(&s("chose"), 110));
        println!("        basis: {}", cut(&s("basis"), 110));
    }
    Ok(0)
}

/// `done` and `dropped`.
///
/// # Errors
/// As `next`.
pub fn recent(ctx: &mut Ctx, r: &Recent, state: &str) -> Result<i32> {
    let rows = ctx.read(
        &format!("/{state}"),
        &[
            ("n", Some(r.n.unwrap_or(20).to_string())),
            ("key", r.key.clone().filter(|k| !k.is_empty())),
        ],
    )?;
    print_rows(ctx, &rows, &format!("Nothing {state}."));
    Ok(0)
}

/// # Errors
/// As `next`.
pub fn changelog(ctx: &mut Ctx, release: Option<&String>, plans: bool) -> Result<i32> {
    let found = ctx.read(
        "/changelog",
        &[("release", release.cloned().filter(|r| !r.is_empty()))],
    )?;
    if ctx.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&found).unwrap_or_default()
        );
        return Ok(0);
    }
    let sections: Vec<Section> =
        serde_json::from_value(found["sections"].clone()).unwrap_or_default();
    if sections.is_empty() {
        println!("Nothing closed.");
        return Ok(0);
    }
    let colour = std::io::stdout().is_terminal();
    print!("{}", render(&sections, plans, colour));
    Ok(0)
}

/// # Errors
/// As `next`.
pub fn groups(ctx: &mut Ctx, name: Option<&String>) -> Result<i32> {
    let rows = ctx.read(
        "/groups",
        &[("name", name.cloned().filter(|n| !n.is_empty()))],
    )?;
    if ctx.json {
        print_rows(ctx, &rows, "Nothing.");
        return Ok(0);
    }
    let rows = rows_of(&rows);
    if rows.is_empty() {
        println!("No groups.");
        return Ok(0);
    }
    let mut last: Option<Option<String>> = None;
    for r in rows {
        if last.as_ref() != Some(&r.group) {
            println!("\n{}", or_none(r.group.as_deref()));
            last = Some(r.group.clone());
        }
        println!("  {:<6} {:<8} {}", r.id, r.word, cut(&r.title, 75));
    }
    Ok(0)
}

/// `B14    ready    Title  (resolution)` for a match, its resolution shown once it is closed.
fn match_line(r: &Row, width: usize) -> String {
    let res = match r.resolution.as_deref() {
        Some(res) if r.state != "open" && !res.is_empty() => format!("  ({})", cut(res, 40)),
        _ => String::new(),
    };
    format!("{:<6} {:<8} {}{res}", r.id, r.word, cut(&r.title, width))
}

/// # Errors
/// As `next`, or the query does not parse.
pub fn search(ctx: &mut Ctx, s: &SearchArgs) -> Result<i32> {
    let set = |v: Option<&String>| v.cloned().filter(|t| !t.is_empty());
    let rows = ctx.read(
        "/search",
        &[
            ("q", Some(s.words.join(" "))),
            ("key", set(s.key.as_ref())),
            ("state", Some(s.state.clone())),
            ("n", Some(s.n.to_string())),
            ("raw", s.raw.then(|| "true".to_string())),
            ("label", set(s.label.as_ref())),
            ("without_label", set(s.without_label.as_ref())),
            ("word", set(s.word.as_ref())),
            ("release", set(s.release.as_ref())),
            ("area", set(s.area.as_ref())),
            ("priority", set(s.priority.as_ref())),
            ("complexity", set(s.complexity.as_ref())),
            ("offset", (s.offset > 0).then(|| s.offset.to_string())),
        ],
    )?;
    if ctx.json {
        ctx.emit(&items_json(&rows, &["score", "snip"], &["snippet"]));
        return Ok(0);
    }
    let list = rows.as_array().cloned().unwrap_or_default();
    if list.is_empty() {
        println!("No match.");
        return Ok(0);
    }
    for v in list {
        println!("{}", match_line(&row_of(&v), 70));
        let snip = v["snip"]
            .as_str()
            .unwrap_or_default()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if !snip.is_empty() {
            println!("       {}", cut(&snip, 160));
        }
    }
    Ok(0)
}

/// # Errors
/// As `next`, or the item is unknown.
pub fn similar(ctx: &mut Ctx, item: &str, n: Option<i64>, state: &str) -> Result<i32> {
    let item = id(item)?;
    let rows = ctx.read(
        &format!("/similar/{item}"),
        &[
            ("n", Some(n.unwrap_or(10).to_string())),
            ("state", Some(state.to_string())),
        ],
    )?;
    if ctx.json {
        ctx.emit(&items_json(&rows, &["score", "snip"], &[]));
        return Ok(0);
    }
    let rows = rows_of(&rows);
    if rows.is_empty() {
        println!("Nothing similar.");
        return Ok(0);
    }
    for r in rows {
        println!("{}", match_line(&r, 80));
    }
    Ok(0)
}

/// # Errors
/// As `next`.
pub fn files(ctx: &mut Ctx, prefix: &str, state: &str) -> Result<i32> {
    let rows = ctx.read(
        "/files",
        &[
            ("prefix", Some(prefix.to_string())),
            ("state", Some(state.to_string())),
        ],
    )?;
    if ctx.json {
        ctx.emit(&items_json(&rows, &["path", "line"], &[]));
        return Ok(0);
    }
    let list = rows.as_array().cloned().unwrap_or_default();
    if list.is_empty() {
        println!("No item cites that.");
        return Ok(0);
    }
    let mut shown: Option<String> = None;
    for v in list {
        let path = v["path"].as_str().unwrap_or_default().to_string();
        if shown.as_ref() != Some(&path) {
            println!("\n{path}");
            shown = Some(path);
        }
        let ln = match v["line"].as_i64() {
            Some(l) if l != 0 => format!(":{l}"),
            _ => String::new(),
        };
        let r = row_of(&v);
        println!("  {:<6} {:<8} {}{ln}", r.id, r.word, cut(&r.title, 70));
    }
    Ok(0)
}
