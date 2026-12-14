//! The text the dump repository carries: one file per item, and an event log and a project file per
//! project, each written in the JSON style of `jsontext`.

use std::collections::BTreeMap;
use std::fmt::Write;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::assignment::Assignment;
use crate::jsontext::{Style, data_of, dumps_styled};

/// A frontmatter value: one line, non-ASCII kept.
const LINE: Style = Style {
    sort_keys: false,
    ascii: false,
    indent: None,
};
const EVENT: Style = Style {
    sort_keys: true,
    ascii: false,
    indent: None,
};
const PROJECT: Style = Style {
    sort_keys: true,
    ascii: false,
    indent: Some(2),
};

/// Written only when set.
pub const OPTIONAL: &[&str] = &[
    "release",
    "area",
    "parent",
    "origin",
    "depends",
    "labels",
    "proposal",
    "explored",
    "anchors",
    "assignments",
];

/// The frontmatter of an item file, in order.
pub const FIELDS: &[&str] = &[
    "id",
    "title",
    "state",
    "decision",
    "decided_at",
    "resolution",
    "superseded_by",
    "complexity",
    "release",
    "area",
    "type",
    "priority",
    "related",
    "parent",
    "origin",
    "depends",
    "labels",
    "proposal",
    "explored",
    "anchors",
    "assignments",
    "opened_at",
    "updated_at",
];

/// One item as its dump file holds it: ids for every reference, the project and body beside.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ItemDump {
    pub project: String,
    pub id: String,
    pub title: String,
    pub state: String,
    pub decision: Option<String>,
    pub decided_at: Option<String>,
    pub resolution: Option<String>,
    pub superseded_by: Option<String>,
    pub complexity: Option<String>,
    /// The release it is in by name; none is the backlog.
    pub release: Option<String>,
    /// The area it is in by name.
    pub area: Option<String>,
    /// What the item is.
    #[serde(rename = "type")]
    pub item_type: String,
    pub priority: String,
    pub related: Vec<String>,
    /// The plan the item belongs to.
    pub parent: Option<String>,
    /// What spawned the item; none when nothing is recorded.
    pub origin: Option<Vec<String>>,
    /// What the item depends on; none when it depends on nothing.
    pub depends: Option<Vec<Dependency>>,
    /// The labels it was given, never those it inherits; none when it was given none.
    pub labels: Option<Vec<String>>,
    /// The proposal row of a held idea; none for any other item.
    pub proposal: Option<ProposalDump>,
    /// When and where an investigation under a proposal was explored; none until it is.
    pub explored: Option<ExploredDump>,
    /// One anchor per repository, with the last check; none when the item is anchored nowhere.
    pub anchors: Option<Vec<crate::api::Anchor>>,
    /// Every attempt at the item, oldest first; none when it has had none.
    pub assignments: Option<Vec<Assignment>>,
    pub opened_at: String,
    pub updated_at: String,
    pub body: String,
}

/// The proposal row of an item as its file holds it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposalDump {
    pub proposed_at: String,
    pub source: Option<String>,
    pub shelved_until: Option<String>,
    pub shelved_note: Option<String>,
    pub lodged_at: Option<String>,
}

/// The exploration row of an item as its file holds it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExploredDump {
    pub at: String,
    pub host: String,
}

/// One dependency as an item file holds it: the id of the item depended on, and when it was added.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dependency {
    pub on: String,
    pub created_at: String,
}

/// One event as its log line holds it, with the id of its item and its data as stored.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventDump {
    pub project: String,
    pub uid: String,
    pub at: String,
    pub host: String,
    pub branch: Option<String>,
    pub kind: String,
    pub note: Option<String>,
    pub item: Option<String>,
    pub data: Option<String>,
}

/// A project row with its JSON columns decoded, the fields of `project.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectDump {
    pub slug: String,
    pub remotes: Value,
    pub cite_roots: Value,
    pub repos: Value,
    pub fleet_repo: Option<String>,
    pub integration_ref: Option<String>,
    pub worktree_hint: Option<String>,
    pub test_hint: Option<String>,
    pub skills: Value,
    pub created_at: String,
    pub updated_at: String,
    /// Every release, shipped or not, in position order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub releases: Vec<crate::release::Release>,
    /// Every area, in position order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub areas: Vec<crate::area::Area>,
    /// Every label, by name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<crate::label::Label>,
    /// Every publication, newest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub publications: Vec<crate::publication::Publication>,
    /// Every squash map row, by repo then old sha; written to its own file, not `project.json`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub squash_map: Vec<crate::squashed::Row>,
}

/// What changed after a cursor: every project, the items to rewrite and the events to add. A full
/// page carries every item and every event, and its event logs replace the ones on disk.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DumpPage {
    pub cursor: i64,
    pub full: bool,
    pub projects: Vec<ProjectDump>,
    pub items: Vec<ItemDump>,
    pub events: Vec<EventDump>,
    /// Every machine, by name; the table is small and has no event, so each page carries it whole.
    #[serde(default)]
    pub machines: Vec<crate::machine::Machine>,
}

/// The file at the checkout root holding every machine.
pub const MACHINES_FILE: &str = "machines.json";

/// The machines file text: the machines as pretty JSON with a trailing newline.
#[must_use]
pub fn machines_text(machines: &[crate::machine::Machine]) -> String {
    let mut text = serde_json::to_string_pretty(machines).unwrap_or_else(|_| "[]".into());
    text.push('\n');
    text
}

#[must_use]
pub fn item_path(slug: &str, id: &str) -> String {
    format!("{slug}/items/{id}.md")
}

#[must_use]
pub fn events_path(slug: &str) -> String {
    format!("{slug}/events.jsonl")
}

#[must_use]
pub fn project_path(slug: &str) -> String {
    format!("{slug}/project.json")
}

/// The file holding a project's squash map, one row per line.
#[must_use]
pub fn squash_map_path(slug: &str) -> String {
    format!("{slug}/squash_map.jsonl")
}

/// An item file: the frontmatter in field order, then the body.
#[must_use]
pub fn render_item(item: &ItemDump) -> String {
    let Ok(Value::Object(fields)) = serde_json::to_value(item) else {
        return String::new();
    };
    let mut text = String::from("---\n");
    for k in FIELDS.iter().copied() {
        let mut v = fields.get(k).cloned().unwrap_or(Value::Null);
        if OPTIONAL.contains(&k) && v.is_null() {
            continue;
        }
        if let (Value::Array(ids), "related" | "origin" | "depends" | "labels") = (&mut v, k) {
            let id = |v: &Value| v.as_str().or_else(|| v["on"].as_str()).map(str::to_string);
            ids.sort_by_key(id);
        }
        let _ = writeln!(text, "{k}: {}", dumps_styled(&v, LINE));
    }
    text.push_str("---\n");
    let body = item.body.trim_end_matches('\n');
    if !body.is_empty() {
        text.push_str(body);
        text.push('\n');
    }
    text
}

/// One line of `events.jsonl`; `data` appears only on an event that has it.
#[must_use]
pub fn event_line(e: &EventDump) -> String {
    let mut keep = Map::new();
    keep.insert("uid".into(), e.uid.clone().into());
    keep.insert("at".into(), e.at.clone().into());
    keep.insert("host".into(), e.host.clone().into());
    keep.insert("branch".into(), e.branch.clone().into());
    keep.insert("kind".into(), e.kind.clone().into());
    keep.insert("note".into(), e.note.clone().into());
    keep.insert("item".into(), e.item.clone().into());
    if let Some(data) = e.data.as_deref().filter(|d| !d.is_empty()) {
        let value = serde_json::from_str(data).unwrap_or_else(|_| Value::String(data.into()));
        keep.insert("data".into(), value);
    }
    dumps_styled(&Value::Object(keep), EVENT)
}

/// `project.json`: the row's fields, sorted and indented.
#[must_use]
pub fn project_text(p: &ProjectDump) -> String {
    let mut value = serde_json::to_value(p).unwrap_or_default();
    if let Some(fields) = value.as_object_mut() {
        fields.remove("squash_map");
    }
    format!("{}\n", dumps_styled(&value, PROJECT))
}

/// An event log with the events added, each uid once, in `(at, uid)` order.
#[must_use]
pub fn merge_events(before: &str, events: &[&EventDump]) -> String {
    let mut lines: BTreeMap<(String, String), String> = BTreeMap::new();
    for line in before.lines().filter(|l| !l.trim().is_empty()) {
        lines.insert(order_of(line), line.to_string());
    }
    for e in events {
        lines.insert((e.at.clone(), e.uid.clone()), event_line(e));
    }
    lines.into_values().map(|l| l + "\n").collect()
}

/// Two event logs as one, each uid once, in `(at, uid)` order.
#[must_use]
pub fn merge_logs(a: &str, b: &str) -> String {
    let mut lines: BTreeMap<(String, String), String> = BTreeMap::new();
    for line in a.lines().chain(b.lines()).filter(|l| !l.trim().is_empty()) {
        lines.insert(order_of(line), line.to_string());
    }
    lines.into_values().map(|l| l + "\n").collect()
}

/// The `(old, new)` slugs of every project rename a page's events record, in order.
#[must_use]
pub fn renames(page: &DumpPage) -> Vec<(String, String)> {
    page.events
        .iter()
        .filter(|e| e.kind == "renamed")
        .filter_map(|e| {
            let data: Value = serde_json::from_str(e.data.as_deref()?).ok()?;
            Some((
                data["old"].as_str()?.to_string(),
                data["new"].as_str()?.to_string(),
            ))
        })
        .collect()
}

/// The `(at, uid)` a log line sorts by; a line that is not an event sorts first, by its text.
fn order_of(line: &str) -> (String, String) {
    let parsed: Value = serde_json::from_str(line).unwrap_or_default();
    match (parsed["at"].as_str(), parsed["uid"].as_str()) {
        (Some(at), Some(uid)) => (at.to_string(), uid.to_string()),
        _ => (String::new(), line.to_string()),
    }
}

/// Every file a page writes, `(path, text)`. `read` gives an event log as it is on disk, which an
/// incremental page adds to.
pub fn files(page: &DumpPage, read: impl Fn(&str) -> Option<String>) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = page
        .projects
        .iter()
        .map(|p| (project_path(&p.slug), project_text(p)))
        .collect();
    out.extend(
        page.projects
            .iter()
            .filter(|p| !p.squash_map.is_empty())
            .map(|p| {
                (
                    squash_map_path(&p.slug),
                    crate::squashed::rows_text(&p.squash_map),
                )
            }),
    );
    out.extend(
        page.items
            .iter()
            .map(|i| (item_path(&i.project, &i.id), render_item(i))),
    );
    let mut logs: BTreeMap<&str, Vec<&EventDump>> = BTreeMap::new();
    if page.full {
        for p in &page.projects {
            logs.entry(p.slug.as_str()).or_default();
        }
    }
    for e in &page.events {
        logs.entry(e.project.as_str()).or_default().push(e);
    }
    for (slug, events) in logs {
        let path = events_path(slug);
        let before = if page.full {
            String::new()
        } else {
            read(&path).unwrap_or_default()
        };
        out.push((path, merge_events(&before, &events)));
    }
    out.push((MACHINES_FILE.to_string(), machines_text(&page.machines)));
    out
}

/// One commit line for several writes: the first three, then how many more.
#[must_use]
pub fn commit_subject(messages: &[String]) -> String {
    let mut seen: Vec<&str> = Vec::new();
    for m in messages {
        if !seen.contains(&m.as_str()) {
            seen.push(m);
        }
    }
    if seen.is_empty() {
        return "docket write".to_string();
    }
    let mut line = seen[..seen.len().min(3)].join("; ");
    if seen.len() > 3 {
        let _ = write!(line, "; and {} more", seen.len() - 3);
    }
    line
}

/// One message per write, as the command that made it names its commit.
#[must_use]
pub fn messages(events: &[EventDump]) -> Vec<String> {
    let mut out = Vec::new();
    let mut start = 0;
    for end in 1..=events.len() {
        if end == events.len() || !follows(&events[start], &events[end]) {
            out.extend(write_message(&events[start..end]));
            start = end;
        }
    }
    out
}

/// Whether an event belongs to the write `first` opened. A write's own events share its moment,
/// host and project; what it releases or settles carries no branch; a write over several items
/// repeats its note, and a fold names the package it folds into.
fn follows(first: &EventDump, e: &EventDump) -> bool {
    if (&first.at, &first.host, &first.project) != (&e.at, &e.host, &e.project) {
        return false;
    }
    if e.branch.is_none() && matches!(e.kind.as_str(), "resumed" | "waited") {
        return true;
    }
    if let Some(into) = fold_into(first) {
        return fold_into(e) == Some(into);
    }
    let repeats = ["priority ", "link ", "unlink ", "parent ", "to the "];
    match (first.note.as_deref(), e.note.as_deref()) {
        (Some(lead), Some(note)) if first.kind == "edited" && e.kind == "edited" => {
            note == lead && repeats.iter().any(|p| lead.starts_with(p))
        }
        _ => false,
    }
}

/// The package a fold's event names as the one folded into.
fn fold_into(e: &EventDump) -> Option<&str> {
    let note = e.note.as_deref()?;
    match e.kind.as_str() {
        "edited" if note.starts_with("moved from ") => note.rsplit(" to ").next(),
        "edited" if note.starts_with("folded ") => e.item.as_deref(),
        "dropped" => note.strip_prefix("folded into "),
        _ => None,
    }
}

fn write_message(write: &[EventDump]) -> Option<String> {
    if let Some(m) = fold_message(write) {
        return Some(m);
    }
    let first = write.first()?;
    let id = first.item.as_deref()?;
    let verb = match first.kind.as_str() {
        "opened" => "Open",
        "claimed" => "Start",
        "released" => "Unclaim",
        "closed" => "Close",
        "dropped" => "Drop",
        "reopened" => "Reopen",
        "waited" => "Wait",
        "resumed" => "Resume",
        "asked" => "Ask",
        "replied" => "Reply",
        "decided" if data_of(first.data.as_deref()).contains_key("derived") => {
            return Some(format!("Decide on {id}"));
        }
        "decided" => "Answer",
        "edited" => return Some(edit_message(write, id)),
        _ => return None,
    };
    Some(format!("{verb} {id}"))
}

/// A fold's last event names the packages folded and the one they went into.
fn fold_message(write: &[EventDump]) -> Option<String> {
    write.iter().rev().find_map(|e| {
        let parts = e.note.as_deref()?.strip_prefix("folded ")?;
        let into = e.item.as_deref().filter(|_| e.kind == "edited")?;
        Some(format!("Fold {parts} into {into}"))
    })
}

/// An `edited` write, told apart by its note: priority, rate, link, parent, a move, or an edit.
fn edit_message(write: &[EventDump], id: &str) -> String {
    let note = write[0].note.as_deref().unwrap_or("");
    let alike = |prefixes: &[&str]| {
        write
            .iter()
            .filter(|e| e.kind == "edited")
            .filter_map(|e| e.note.as_deref())
            .filter(|n| prefixes.iter().any(|p| n.starts_with(p)))
            .count()
    };
    if note.starts_with("priority ") {
        return match alike(&["priority "]) {
            n if n > 1 => format!("Prioritise {n} items"),
            _ => format!("Prioritise {id}"),
        };
    }
    if note.starts_with("complexity ") {
        return format!("Rate {id}");
    }
    if note.starts_with("link ") || note.starts_with("unlink ") {
        let to = note.rsplit(' ').next().unwrap_or("");
        return match alike(&["link ", "unlink "]) {
            n if n > 1 => format!("Link {n} items to {to}"),
            _ => format!("Link {id}"),
        };
    }
    if let Some(plan) = note.strip_prefix("parent ") {
        return match alike(&["parent "]) {
            n if n > 1 => format!("Put {n} items under {plan}"),
            _ => format!("Put {id} under {plan}"),
        };
    }
    if let Some(rest) = note.strip_prefix("to the ") {
        let place = rest.split(": ").next().unwrap_or(rest);
        return match alike(&["to the "]) {
            n if n > 1 => format!("Move {n} items to the {place}"),
            _ => format!("Move {id} to the {place}"),
        };
    }
    format!("Edit {id}")
}

/// The frontmatter fields and the body of an item file.
///
/// # Errors
/// A file without both fences, a field the format does not have, or a value that is not JSON. A file
/// written before the format dropped the columns the core replaced carries such a field, so a
/// checkout is rewritten by a full pass before it is restored.
pub fn parse_item(text: &str) -> Result<(Map<String, Value>, String), String> {
    let rest = text
        .strip_prefix("---\n")
        .ok_or("item file does not start with a frontmatter fence")?;
    let end = rest
        .find("\n---\n")
        .ok_or("item file has no closing frontmatter fence")?;
    let mut fields = Map::new();
    for line in rest[..end].split('\n').filter(|l| !l.trim().is_empty()) {
        let (k, v) = line.split_once(": ").unwrap_or((line, ""));
        if !FIELDS.contains(&k) {
            return Err(format!(
                "unknown field {k:?} in item file: rewrite the checkout with a full dump pass"
            ));
        }
        let value = serde_json::from_str(v).map_err(|e| format!("{k}: {e}"))?;
        fields.insert(k.to_string(), value);
    }
    let body = &rest[end + 5..];
    Ok((fields, body.strip_suffix('\n').unwrap_or(body).to_string()))
}

/// An item of a project from its parsed file. A list written as null reads as empty.
///
/// # Errors
/// A field holding the wrong type, or a missing id.
pub fn item_from(
    project: &str,
    mut fields: Map<String, Value>,
    body: String,
) -> Result<ItemDump, String> {
    if fields.get("related").is_some_and(Value::is_null) {
        fields.remove("related");
    }
    if !fields.get("id").is_some_and(Value::is_string) {
        return Err("item file has no id".to_string());
    }
    fields.insert("project".into(), project.into());
    fields.insert("body".into(), body.into());
    serde_json::from_value(Value::Object(fields)).map_err(|e| e.to_string())
}

#[cfg(test)]
#[path = "tests/dump.rs"]
mod tests;
