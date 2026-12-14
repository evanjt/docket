//! Anchors: the commit an item's citations were read at, with the text of each cited line, and what
//! has become of each citation since. A diff between the anchor's commit and the head decides where
//! the commit is still held; where it is not, the stored text does.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

/// The lines kept either side of a cited line, so a line found again is told from a look-alike.
pub const CONTEXT: usize = 2;

/// One `@@ -a,b +c,d @@` header of a `git diff -U0`: `old_len` lines from `old_start` became
/// `new_len` lines from `new_start`. A pure insertion has `old_len` 0 and goes after `old_start`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Hunk {
    pub old_start: i64,
    pub old_len: i64,
    pub new_start: i64,
    pub new_len: i64,
}

/// Where a cited line went by the hunks of its file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mapped {
    Unchanged,
    Shifted(i64),
    Changed,
}

static HEADER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@").unwrap());

/// The hunks of a `git diff -U0 --no-renames --src-prefix=a/ --dst-prefix=b/`, by the path at the
/// old side, or at the new side for an added file.
#[must_use]
pub fn hunks(diff: &str) -> BTreeMap<String, Vec<Hunk>> {
    let mut out: BTreeMap<String, Vec<Hunk>> = BTreeMap::new();
    let mut old: Option<String> = None;
    let mut path: Option<String> = None;
    for line in diff.lines() {
        if line.starts_with("diff --git ") {
            old = None;
            path = None;
        } else if let Some(p) = line.strip_prefix("--- ") {
            old = p.strip_prefix("a/").map(str::to_string);
        } else if let Some(p) = line.strip_prefix("+++ ") {
            path = old
                .clone()
                .or_else(|| p.strip_prefix("b/").map(str::to_string));
        } else if let (Some(p), Some(m)) = (&path, HEADER.captures(line)) {
            let n = |i: usize, default: i64| {
                m.get(i)
                    .and_then(|v| v.as_str().parse().ok())
                    .unwrap_or(default)
            };
            out.entry(p.clone()).or_default().push(Hunk {
                old_start: n(1, 0),
                old_len: n(2, 1),
                new_start: n(3, 0),
                new_len: n(4, 1),
            });
        }
    }
    out
}

/// Where line `line` of the old file is in the new one; a citation with no line is `Changed` when
/// any hunk touches its file.
#[must_use]
pub fn map_line(hunks: &[Hunk], line: Option<i64>) -> Mapped {
    match line {
        Some(l) => map_range(hunks, l, l),
        None if hunks.is_empty() => Mapped::Unchanged,
        None => Mapped::Changed,
    }
}

/// Where lines `start..=end` of the old file are in the new one: `Changed` when a hunk removes or
/// replaces any of them or inserts between two of them, else shifted by every hunk above.
#[must_use]
pub fn map_range(hunks: &[Hunk], start: i64, end: i64) -> Mapped {
    let mut delta = 0;
    for h in hunks {
        if h.old_len == 0 {
            if h.old_start < start {
                delta += h.new_len;
            } else if h.old_start < end {
                return Mapped::Changed;
            }
            continue;
        }
        let last = h.old_start + h.old_len - 1;
        if last < start {
            delta += h.new_len - h.old_len;
        } else if h.old_start <= end {
            return Mapped::Changed;
        }
    }
    if delta == 0 {
        Mapped::Unchanged
    } else {
        Mapped::Shifted(start + delta)
    }
}

/// What a `git diff -M --name-status` says of a path that is not simply modified.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    Added,
    Deleted,
    Renamed(String),
}

/// The added, deleted and renamed paths of a `git diff -M --name-status`, by their old path.
#[must_use]
pub fn name_status(text: &str) -> HashMap<String, Change> {
    let mut out = HashMap::new();
    for line in text.lines() {
        let mut parts = line.split('\t');
        let (Some(status), Some(path)) = (parts.next(), parts.next()) else {
            continue;
        };
        let change = match status.chars().next() {
            Some('A') => Change::Added,
            Some('D') => Change::Deleted,
            Some('R') => match parts.next() {
                Some(to) => Change::Renamed(to.to_string()),
                None => continue,
            },
            _ => continue,
        };
        out.insert(path.to_string(), change);
    }
    out
}

/// One citation as an anchor stores it: the path and line as the body cites them, the file's blob
/// at the anchor's commit (none when the path was not in it) and the cited text with up to
/// [`CONTEXT`] lines either side.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cited {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<i64>,
    /// The last line of a cited range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blob: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub before: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub after: Vec<String>,
}

impl Cited {
    /// The citation read from the file's text at the anchor's commit; a line past the file's end
    /// keeps no text.
    #[must_use]
    pub fn read(
        path: &str,
        line: Option<i64>,
        end: Option<i64>,
        blob: Option<String>,
        text: Option<&str>,
    ) -> Self {
        let mut out = Self {
            path: path.to_string(),
            line,
            end: end.filter(|e| line.is_some_and(|l| *e > l)),
            blob,
            ..Self::default()
        };
        let (Some(text), Some(first)) = (text, line) else {
            return out;
        };
        let all: Vec<&str> = text.lines().collect();
        let last = out.end.unwrap_or(first);
        let (Ok(from), Ok(to)) = (usize::try_from(first - 1), usize::try_from(last)) else {
            return out;
        };
        if from >= all.len() || to > all.len() {
            return out;
        }
        let own = |s: &[&str]| s.iter().map(|l| (*l).to_string()).collect::<Vec<_>>();
        out.before = own(&all[from.saturating_sub(CONTEXT)..from]);
        out.lines = own(&all[from..to]);
        out.after = own(&all[to..(to + CONTEXT).min(all.len())]);
        out
    }

    /// `path:line`, `path:line-end` or `path`, as the body cites it.
    #[must_use]
    pub fn label(&self) -> String {
        match (self.line, self.end) {
            (Some(l), Some(e)) => format!("{}:{l}-{e}", self.path),
            (Some(l), None) => format!("{}:{l}", self.path),
            _ => self.path.clone(),
        }
    }
}

/// What became of one citation between its anchor and the head.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "drift", rename_all = "lowercase")]
pub enum Drift {
    Unchanged,
    /// The same lines with the same context, at another line.
    Shifted {
        to: i64,
    },
    /// The same lines found elsewhere without their context.
    Relocated {
        to: i64,
    },
    Changed,
    /// The file is no longer at its path, with where a rename took it.
    Gone {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        renamed: Option<String>,
    },
}

impl Drift {
    /// The word the check prints and the counts name.
    #[must_use]
    pub fn word(&self) -> &'static str {
        match self {
            Drift::Unchanged => "unchanged",
            Drift::Shifted { .. } => "shifted",
            Drift::Relocated { .. } => "relocated",
            Drift::Changed => "changed",
            Drift::Gone { .. } => "gone",
        }
    }

    /// `shifted to 15`, `gone, renamed to src/b.rs`.
    #[must_use]
    pub fn phrase(&self) -> String {
        match self {
            Drift::Shifted { to } | Drift::Relocated { to } => format!("{} to {to}", self.word()),
            Drift::Gone { renamed: Some(r) } => format!("gone, renamed to {r}"),
            _ => self.word().to_string(),
        }
    }

    /// Whether `lodge` refuses over it.
    #[must_use]
    pub fn blocks(&self) -> bool {
        matches!(self, Drift::Changed | Drift::Gone { .. })
    }
}

/// One citation checked, as `--record` stores it: every citation that did not stay unchanged.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checked {
    pub cite: String,
    #[serde(flatten)]
    pub drift: Drift,
}

/// The citation judged by the diff between its anchor's commit and the head: `hunks` of its file
/// and what `name_status` says of its path.
#[must_use]
pub fn by_diff(c: &Cited, hunks: &[Hunk], change: Option<&Change>) -> Drift {
    if c.blob.is_none() {
        return if change == Some(&Change::Added) {
            Drift::Changed
        } else {
            Drift::Unchanged
        };
    }
    match change {
        Some(Change::Deleted) => return Drift::Gone { renamed: None },
        Some(Change::Renamed(to)) => {
            return Drift::Gone {
                renamed: Some(to.clone()),
            };
        }
        _ => {}
    }
    let mapped = match c.line {
        Some(l) => map_range(hunks, l, c.end.unwrap_or(l)),
        None => map_line(hunks, None),
    };
    match mapped {
        Mapped::Unchanged => Drift::Unchanged,
        Mapped::Shifted(to) => Drift::Shifted { to },
        Mapped::Changed => Drift::Changed,
    }
}

/// The citation judged by its stored text against the file at the head, given as its blob and
/// text, none when the path is not there. `None` when the stored text cannot settle it: a cited
/// line that kept no text.
#[must_use]
pub fn by_text(c: &Cited, now: Option<(&str, &str)>) -> Option<Drift> {
    let Some((blob, text)) = now else {
        return Some(if c.blob.is_none() {
            Drift::Unchanged
        } else {
            Drift::Gone { renamed: None }
        });
    };
    let Some(was) = c.blob.as_deref() else {
        return Some(Drift::Changed);
    };
    let Some(line) = c.line else {
        return Some(if was == blob {
            Drift::Unchanged
        } else {
            Drift::Changed
        });
    };
    if c.lines.is_empty() {
        return None;
    }
    let all: Vec<&str> = text.lines().collect();
    let n = c.lines.len();
    let same = |at: usize, want: &[String]| {
        at + want.len() <= all.len()
            && all[at..at + want.len()]
                .iter()
                .zip(want)
                .all(|(a, b)| a == b)
    };
    let found: Vec<usize> = (0..all.len().saturating_sub(n - 1))
        .filter(|&at| same(at, &c.lines))
        .collect();
    let nearest = |at: &&usize| (i64::try_from(**at).unwrap_or(i64::MAX) + 1 - line).abs();
    let framed = found
        .iter()
        .filter(|&&at| at >= c.before.len() && same(at - c.before.len(), &c.before))
        .filter(|&&at| same(at + n, &c.after))
        .min_by_key(nearest);
    let to = |at: usize| i64::try_from(at).unwrap_or(i64::MAX) + 1;
    Some(match framed {
        Some(&at) if to(at) == line => Drift::Unchanged,
        Some(&at) => Drift::Shifted { to: to(at) },
        None => match found.iter().min_by_key(nearest) {
            Some(&at) => Drift::Relocated { to: to(at) },
            None => Drift::Changed,
        },
    })
}

/// `2 changed, 1 shifted`: each drift but unchanged with its count, most serious first; `no drift`
/// when every citation stayed.
#[must_use]
pub fn counts<'a>(drifts: impl Iterator<Item = &'a Drift>) -> String {
    let mut by: BTreeMap<&str, usize> = BTreeMap::new();
    for d in drifts {
        *by.entry(d.word()).or_default() += 1;
    }
    let mut out = String::new();
    for word in ["changed", "gone", "relocated", "shifted"] {
        if let Some(n) = by.get(word) {
            if !out.is_empty() {
                out.push_str(", ");
            }
            let _ = write!(out, "{n} {word}");
        }
    }
    if out.is_empty() {
        out.push_str("no drift");
    }
    out
}

/// One shifted citation: `path:from` is now at `to`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Moved {
    pub path: String,
    pub from: i64,
    pub to: i64,
}

static BACKTICKED_LINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"`([A-Za-z0-9_./()-]+):([0-9]+)(?:-([0-9]+))?").unwrap());

/// The body with each backticked `path:from` a move names rewritten to `path:to`, a range moved
/// with it, and how many citations it rewrote.
#[must_use]
pub fn rewrite(body: &str, moves: &[Moved]) -> (String, usize) {
    let mut n = 0;
    let out = BACKTICKED_LINE.replace_all(body, |m: &regex::Captures| {
        let line: i64 = m[2].parse().unwrap_or(0);
        let Some(mv) = moves.iter().find(|mv| mv.path == m[1] && mv.from == line) else {
            return m[0].to_string();
        };
        n += 1;
        let delta = mv.to - mv.from;
        match m.get(3).and_then(|e| e.as_str().parse::<i64>().ok()) {
            Some(end) => format!("`{}:{}-{}", mv.path, mv.to, end + delta),
            None => format!("`{}:{}", mv.path, mv.to),
        }
    });
    (out.into_owned(), n)
}

#[cfg(test)]
#[path = "tests/anchor.rs"]
mod tests;
