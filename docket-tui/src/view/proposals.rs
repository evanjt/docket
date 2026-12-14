//! The proposals the owner has not lodged, by area: stage, what hangs under each and its anchor's drift.

use docket_core::pace::{duration, epoch};
use ratatui::style::Style;
use serde_json::Value;

use crate::doc::{Doc, Target, seg, spot};
use crate::page::Proposals;
use crate::style;

#[must_use]
pub fn doc(page: &Proposals, width: usize) -> Doc {
    let mut d = Doc::default();
    d.plain(
        format!("PROPOSALS  {}  {}", page.rows.len(), page.slug),
        style::bold(),
    );
    if page.rows.is_empty() {
        d.plain("  none held", style::dim());
        return d;
    }
    let mut area: Option<&str> = None;
    for row in &page.rows {
        let here = row["area"].as_str().unwrap_or("no area");
        if area != Some(here) {
            d.blank();
            d.plain(here.to_string(), style::bold());
            area = Some(here);
        }
        let text = |k: &str| row[k].as_str().unwrap_or_default();
        let id = text("id").to_string();
        let title: String = text("title")
            .chars()
            .take(width.saturating_sub(40))
            .collect();
        d.line(vec![
            seg("  ", Style::default()),
            spot(id.clone(), Style::default(), Target::Item(id.clone())),
            seg(
                " ".repeat(7usize.saturating_sub(id.len())),
                Style::default(),
            ),
            seg(format!("{:<10}", stage(row)), Style::default()),
            seg(format!("{:<14}", counts(row)), style::dim()),
            seg(title, Style::default()),
        ]);
        d.plain(format!("        {}", drift(&row["anchor"])), style::dim());
    }
    d
}

/// The stage, `shelved` ahead of it when the owner shelved the proposal.
fn stage(row: &Value) -> String {
    row["stage"].as_str().unwrap_or("").to_string()
}

/// The counts of what hangs under it: `3 T, 1 B`.
fn counts(row: &Value) -> String {
    row["counts"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| format!("{} {}", c["n"], c["key"].as_str().unwrap_or("")))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The anchor's age and last drift: `anchored 3 days ago; 2 changed`.
#[must_use]
pub fn drift(anchor: &Value) -> String {
    if anchor.is_null() {
        return "no anchor".into();
    }
    let age = anchor["at"]
        .as_str()
        .and_then(epoch)
        .map_or_else(String::new, |t| {
            format!(" {} ago", duration(crate::load::now() - t))
        });
    let found: Vec<String> = anchor["drift"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(k, n)| format!("{n} {k}"))
        .collect();
    if found.is_empty() {
        format!("anchored{age}; no drift")
    } else {
        format!("anchored{age}; {}", found.join(", "))
    }
}
