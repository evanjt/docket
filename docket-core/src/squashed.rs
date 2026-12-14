//! The squash map: where each commit a squash replaced went. A squash rewrites the work branch in
//! place, so an old sha names a commit only the checkout that squashed still holds; the server keeps
//! one row per replaced commit, and a sha resolves through any number of squashes to the newest
//! commit carrying its work.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

/// The repo of a squash map row for the work branch itself; a submodule's rows name its path.
pub const WORK_REPO: &str = ".";

/// One commit a squash replaced and the commit that replaced it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Moved {
    pub old: String,
    pub new: String,
    /// The commits after the old one on its chain until the commit whose tree the new one carries,
    /// 0 when its own tree is that tree; `None` when the writer could not tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub behind: Option<i64>,
}

/// A sha resolved through the map: `sha` as asked, `old` the full commit it names, `into` the
/// newest commit carrying its work.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Squash {
    pub sha: String,
    pub old: String,
    pub into: String,
    /// Each squash it went through kept its tree as it was.
    pub exact: bool,
    /// The commits after it until a commit whose tree `into` carries, summed over each squash it
    /// went through; `None` when a writer could not tell.
    pub behind: Option<i64>,
    /// How many squashes it went through.
    pub squashes: usize,
}

impl Squash {
    /// `squashed into 9a1c2e4`, with `, N commits later` when it is inside a group.
    #[must_use]
    pub fn phrase(&self) -> String {
        let short = &self.into[..self.into.len().min(10)];
        match self.behind {
            Some(n) if !self.exact && n > 0 => format!(
                "squashed into {short}, {n} commit{} later",
                if n == 1 { "" } else { "s" }
            ),
            _ => format!("squashed into {short}"),
        }
    }
}

/// One squash map row as the dump file holds it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    pub repo: String,
    pub old: String,
    pub new: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub behind: Option<i64>,
    /// The published commit of the publication that wrote it, when one did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published: Option<String>,
    pub at: String,
}

/// The squash map file text: one row per line, by repo then old sha.
#[must_use]
pub fn rows_text(rows: &[Row]) -> String {
    let mut sorted: Vec<&Row> = rows.iter().collect();
    sorted.sort_by(|a, b| (&a.repo, &a.old).cmp(&(&b.repo, &b.old)));
    sorted
        .iter()
        .filter_map(|r| serde_json::to_string(r).ok())
        .map(|l| l + "\n")
        .collect()
}

/// The rows of a squash map file; a line that does not parse is an error naming it.
///
/// # Errors
/// A line is not a row.
pub fn parse_rows(text: &str) -> Result<Vec<Row>, String> {
    text.lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty())
        .map(|(n, l)| serde_json::from_str(l).map_err(|e| format!("line {}: {e}", n + 1)))
        .collect()
}

static TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b([0-9a-f]{7,64})\b").unwrap());

/// The sha-like words of a text, each once, in order.
#[must_use]
pub fn tokens(text: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    TOKEN
        .captures_iter(text)
        .map(|m| m[1].to_string())
        .filter(|t| seen.insert(t.clone()))
        .collect()
}

/// The text with each sha the map resolved followed by where it went: `135488f5d4 (squashed into
/// 9a1c2e4)`.
#[must_use]
pub fn annotate(text: &str, found: &[Squash]) -> String {
    let by: HashMap<&str, &Squash> = found.iter().map(|s| (s.sha.as_str(), s)).collect();
    TOKEN
        .replace_all(text, |c: &regex::Captures| {
            let word = &c[1];
            by.get(word)
                .map_or_else(|| word.to_string(), |s| format!("{word} ({})", s.phrase()))
        })
        .into_owned()
}

/// A first-parent snapshot of a squashed chain: its commit, its tree and every commit it brought
/// in, itself among them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub sha: String,
    pub tree: String,
    pub brought: Vec<String>,
}

/// What a backfill could place and what it could not.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Placed {
    pub moved: Vec<Moved>,
    pub unplaced: Vec<String>,
}

/// Each commit of an old chain mapped onto the published chain: a snapshot goes to the first
/// published commit whose tree is the tree of a snapshot at or after it on the old chain, and each
/// commit it brought in goes with it. `behind` counts the snapshots walked; a brought commit that is
/// not the snapshot itself counts as inside its group, one more. `old` and `published` are oldest
/// first; a commit is placed once.
#[must_use]
pub fn place(old: &[Snapshot], published: &[(String, String)]) -> Placed {
    let mut by_tree: BTreeMap<&str, &str> = BTreeMap::new();
    for (sha, tree) in published {
        by_tree.entry(tree.as_str()).or_insert(sha.as_str());
    }
    let mut out = Placed::default();
    let mut seen: HashSet<&str> = HashSet::new();
    for (i, s) in old.iter().enumerate() {
        let landing = old[i..]
            .iter()
            .enumerate()
            .find_map(|(k, later)| by_tree.get(later.tree.as_str()).map(|new| (k, *new)));
        for c in &s.brought {
            if !seen.insert(c.as_str()) {
                continue;
            }
            match landing {
                Some((k, new)) => {
                    let inside = i64::from(c != &s.sha);
                    out.moved.push(Moved {
                        old: c.clone(),
                        new: new.to_string(),
                        behind: Some(i64::try_from(k).unwrap_or(i64::MAX) + inside),
                    });
                }
                None => out.unplaced.push(c.clone()),
            }
        }
    }
    out
}

#[cfg(test)]
#[path = "tests/squashed.rs"]
mod tests;
