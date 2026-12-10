//! One project's cadence as labelled charts, each a row of cell heights with its newest value beside it:
//! closes per hour and per day, queue depth, what landed, was sent back or failed, claim to close, gate
//! time and the jobs running.

use docket_core::metrics::Cadence as Series;
use docket_core::pace::duration;
use ratatui::style::Style;

use crate::doc::Doc;
use crate::page::{Cadence, CadenceData};
use crate::style;
use crate::view::project::reading;

/// Cell heights, lowest first.
const LEVELS: &[char] = &['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
/// Room for a chart line's label.
const LABEL: usize = 11;
/// Room taken beside a chart by the indent and the newest value.
const BESIDE: usize = 2 + LABEL + 1 + 12;
/// The hours of the hourly charts.
const HOURS: usize = 72;

/// How buckets folded into one cell combine.
#[derive(Clone, Copy)]
enum Fold {
    Sum,
    Peak,
}

#[must_use]
pub fn doc(page: &Cadence, width: usize) -> Doc {
    let Some(data) = &page.data else {
        return reading();
    };
    let mut d = Doc::default();
    d.plain(format!("CADENCE  {}", page.slug), style::bold());
    d.plain(
        "  y switches the daily charts between 90 days and a year",
        style::dim(),
    );
    d.blank();
    charts(
        &mut d,
        data,
        page.day_span(),
        width.saturating_sub(BESIDE).max(8),
    );
    d
}

fn charts(d: &mut Doc, data: &CadenceData, span: u32, room: usize) {
    let (hours, days) = (&data.hours, &data.days);
    let last = |v: &[u64], n: usize| v[v.len().saturating_sub(n)..].to_vec();
    let closes = last(&hours.closed, HOURS);
    heading(d, "closes per hour, 72 hours", &newest(&closes));
    line(d, "closed", &closes, Fold::Sum, room, &newest(&closes));
    d.blank();
    heading(
        d,
        &format!("closes per day, {span} days"),
        &newest(&days.closed),
    );
    line(
        d,
        "closed",
        &days.closed,
        Fold::Sum,
        room,
        &newest(&days.closed),
    );
    d.blank();
    heading(d, "open and claimed depth per day", "");
    for (name, v) in [
        ("open", &days.open),
        ("ready", &days.ready),
        ("waiting", &days.waiting),
        ("claimed", &days.claimed),
    ] {
        line(d, name, v, Fold::Peak, room, &newest(v));
    }
    d.blank();
    heading(d, "landed, sent back and failed per day", "");
    for (name, v) in [
        ("landed", &days.landed),
        ("sent back", &days.sent_back),
        ("failed", &days.failed),
    ] {
        line(d, name, v, Fold::Sum, room, &newest(v));
    }
    d.blank();
    let (p50, p90) = (
        seconds(&days.claim_close_p50),
        seconds(&days.claim_close_p90),
    );
    heading(
        d,
        "claim to close per day",
        &format!("p50 {p50}, p90 {p90}"),
    );
    line(
        d,
        "p50",
        &unsigned(&days.claim_close_p50),
        Fold::Peak,
        room,
        &p50,
    );
    line(
        d,
        "p90",
        &unsigned(&days.claim_close_p90),
        Fold::Peak,
        room,
        &p90,
    );
    d.blank();
    let gate = seconds(&days.gate_p50);
    heading(d, "gate time per day", &format!("p50 {gate}"));
    line(d, "p50", &unsigned(&days.gate_p50), Fold::Peak, room, &gate);
    d.blank();
    running(d, hours, room);
}

/// Jobs running per hour, in total and on each machine.
fn running(d: &mut Doc, hours: &Series, room: usize) {
    let total = last_hours(&hours.running);
    heading(d, "running jobs per hour", &newest(&total));
    line(d, "all", &total, Fold::Peak, room, &newest(&total));
    for (machine, v) in &hours.running_by_machine {
        let v = last_hours(v);
        line(d, &truncated(machine), &v, Fold::Peak, room, &newest(&v));
    }
}

fn last_hours(v: &[u64]) -> Vec<u64> {
    v[v.len().saturating_sub(HOURS)..].to_vec()
}

fn truncated(name: &str) -> String {
    name.chars().take(LABEL).collect()
}

/// The newest bucket's value, as "now 7".
fn newest(v: &[u64]) -> String {
    format!("now {}", v.last().copied().unwrap_or(0))
}

/// The newest bucket that has a value, as a duration; "none" when no bucket has one.
fn seconds(v: &[i64]) -> String {
    v.iter()
        .rev()
        .find(|s| **s > 0)
        .map_or_else(|| "none".to_string(), |s| duration(*s))
}

fn unsigned(v: &[i64]) -> Vec<u64> {
    v.iter().map(|s| u64::try_from(*s).unwrap_or(0)).collect()
}

fn heading(d: &mut Doc, title: &str, value: &str) {
    let text = if value.is_empty() {
        title.to_string()
    } else {
        format!("{title}   {value}")
    };
    d.plain(text, style::bold());
}

fn line(d: &mut Doc, name: &str, v: &[u64], fold: Fold, room: usize, value: &str) {
    d.plain(
        format!("  {name:LABEL$} {}  {value}", spark(v, fold, room)),
        Style::default(),
    );
}

/// The values as cell heights against their own peak, folded to fit `room` cells.
fn spark(v: &[u64], fold: Fold, room: usize) -> String {
    let per = v.len().div_ceil(room.max(1)).max(1);
    let cells: Vec<u64> = v
        .chunks(per)
        .map(|c| match fold {
            Fold::Sum => c.iter().sum(),
            Fold::Peak => c.iter().copied().max().unwrap_or(0),
        })
        .collect();
    let peak = cells.iter().copied().max().unwrap_or(0);
    cells
        .iter()
        .map(|n| {
            if *n == 0 {
                ' '
            } else {
                let level = usize::try_from(n * 7 / peak.max(1)).unwrap_or(7).min(7);
                LEVELS[level]
            }
        })
        .collect()
}
