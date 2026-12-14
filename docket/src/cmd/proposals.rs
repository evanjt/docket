//! `docket proposals`: the owner's digest of every proposal, grouped by area, oldest first.

use std::fmt::Write;

use serde_json::Value;

use crate::args::ProposalsArgs;
use crate::cmd::anchors::behind_text;
use crate::ctx::Ctx;
use crate::fail::Result;
use crate::jsonout::{Json, cut};

/// `3 T, 1 B, 2 I (1 explored open, 0 closed)`: what is under a proposal.
fn counts_line(row: &Value) -> String {
    let parts: Vec<String> = row["counts"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| {
            format!(
                "{} {}",
                c["n"].as_u64().unwrap_or(0),
                c["key"].as_str().unwrap_or_default()
            )
        })
        .collect();
    let mut line = if parts.is_empty() {
        "nothing under it".to_string()
    } else {
        parts.join(", ")
    };
    let open = row["explored"]["open"].as_u64().unwrap_or(0);
    let closed = row["explored"]["closed"].as_u64().unwrap_or(0);
    if open + closed > 0 {
        let _ = write!(line, " ({open} explored open, {closed} closed)");
    }
    line
}

/// The anchor's age and drift: `anchored 12 commits, 9 days behind head; 2 changed`.
fn anchor_line(ctx: &mut Ctx, row: &Value) -> String {
    let a = &row["anchor"];
    let (Some(repo), Some(sha)) = (a["repo"].as_str(), a["sha"].as_str()) else {
        return "no anchor".to_string();
    };
    let mut line = format!("anchored {}", behind_text(ctx, repo, sha));
    let drift: Vec<String> = a["drift"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(k, n)| format!("{n} {k}"))
        .collect();
    if drift.is_empty() {
        line.push_str("; no drift");
    } else {
        let _ = write!(line, "; {}", drift.join(", "));
    }
    line
}

/// # Errors
/// The project cannot be resolved, or the server refuses a stage it does not know.
pub fn proposals(ctx: &mut Ctx, a: &ProposalsArgs) -> Result<i32> {
    let flag = |on: bool| on.then(|| "true".to_string());
    let rows = ctx.read(
        "/proposals",
        &[
            ("area", a.area.clone()),
            ("stage", a.stage.clone()),
            ("drifted", flag(a.drifted)),
            ("declined", flag(a.declined)),
            ("lodged", flag(a.lodged)),
        ],
    )?;
    let list = rows.as_array().cloned().unwrap_or_default();
    if ctx.json {
        let keys = [
            "id",
            "title",
            "area",
            "stage",
            "counts",
            "anchor",
            "value",
            "reason",
            "release",
            "lodged_at",
            "shelved_until",
        ];
        ctx.emit(&Json::List(
            list.iter().map(|r| Json::pick(r, &keys)).collect(),
        ));
        return Ok(0);
    }
    if list.is_empty() {
        println!("No proposals.");
        return Ok(0);
    }
    let mut area = None;
    for row in &list {
        let here = row["area"].as_str().unwrap_or("no area");
        if area != Some(here) {
            println!("\n{here}");
            area = Some(here);
        }
        let s = |k: &str| row[k].as_str().unwrap_or_default().to_string();
        let stage = if a.declined {
            "declined".to_string()
        } else if a.lodged {
            format!("lodged {} {}", s("release"), cut(&s("lodged_at"), 10))
        } else if let Some(until) = row["shelved_until"].as_str() {
            format!("shelved until {until}")
        } else {
            s("stage")
        };
        println!("  {:<5} {:<24} {}", s("id"), stage, cut(&s("title"), 70));
        if a.declined {
            println!("        reason: {}", cut(&s("reason"), 110));
            continue;
        }
        println!("        {}", counts_line(row));
        println!("        {}", anchor_line(ctx, row));
        if let Some(v) = row["value"].as_str() {
            println!("        {}", cut(v, 110));
        }
    }
    Ok(0)
}
