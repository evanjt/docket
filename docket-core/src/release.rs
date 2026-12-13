//! A project's releases: rows with a name, a position, a target date and a shipped time. Order comes
//! from the position, and every write that names a release names one that exists.

use std::cmp::Ordering;

use semver::Version;
use serde::{Deserialize, Serialize};

use crate::item::Refused;
use crate::text::quoted;

/// The one alias a write may give for a release: the first not shipped.
pub const CURRENT: &str = "current";

/// One release as stored.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    pub name: String,
    pub position: i64,
    pub target_date: Option<String>,
    pub shipped_at: Option<String>,
    pub note: Option<String>,
}

/// A release as `/releases` lists it: the row's id and the release.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    pub id: i64,
    #[serde(flatten)]
    pub release: Release,
}

/// A project's releases with their row ids, for reading an item's release from its key.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listed {
    pub rows: Vec<(i64, Release)>,
    /// The names not yet shipped, in position order; the first is the current release.
    pub open: Vec<String>,
}

impl Listed {
    #[must_use]
    pub fn new(rows: Vec<(i64, Release)>) -> Self {
        let all: Vec<Release> = rows.iter().map(|(_, r)| r.clone()).collect();
        Listed {
            open: unshipped(&all),
            rows,
        }
    }

    #[must_use]
    pub fn all(&self) -> Vec<Release> {
        self.rows.iter().map(|(_, r)| r.clone()).collect()
    }

    /// The name of the release a row id names; none for the backlog.
    #[must_use]
    pub fn name(&self, id: Option<i64>) -> Option<&str> {
        let id = id?;
        self.rows
            .iter()
            .find(|(i, _)| *i == id)
            .map(|(_, r)| r.name.as_str())
    }

    #[must_use]
    pub fn id(&self, name: &str) -> Option<i64> {
        self.rows
            .iter()
            .find(|(_, r)| r.name == name)
            .map(|(i, _)| *i)
    }
}

/// The releases not yet shipped, by name in position order. The first is the current release.
#[must_use]
pub fn unshipped(all: &[Release]) -> Vec<String> {
    let mut open: Vec<&Release> = all.iter().filter(|r| r.shipped_at.is_none()).collect();
    open.sort_by_key(|r| r.position);
    open.into_iter().map(|r| r.name.clone()).collect()
}

/// Refuses a name a release cannot take: empty, with whitespace, the alias, or not a version.
///
/// # Errors
/// The name is refused, with the reason.
pub fn check_name(name: &str) -> Result<(), Refused> {
    if name.is_empty() || name.chars().any(char::is_whitespace) {
        return Err(Refused(format!(
            "{} is not a release name: one word, no spaces",
            quoted(name)
        )));
    }
    if name == CURRENT {
        return Err(Refused(format!(
            "{CURRENT} names the first release not shipped, so no release may take it"
        )));
    }
    semantic(name).map(|_| ())
}

/// A name read as a semantic version: `MAJOR.MINOR.PATCH`, with an optional prerelease and build.
///
/// # Errors
/// The name is refused, with an example that parses.
pub fn semantic(name: &str) -> Result<Version, Refused> {
    Version::parse(name).map_err(|_| {
        Refused(format!(
            "{name} is not a semantic version: give MAJOR.MINOR.PATCH, as {}",
            example(name)
        ))
    })
}

/// A name that parses once its numbers are padded to three parts, for the refusal's example.
fn example(name: &str) -> String {
    let numbers: Vec<&str> = name
        .trim_start_matches('v')
        .split('.')
        .take_while(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        .collect();
    let mut parts: Vec<u64> = numbers
        .iter()
        .take(3)
        .map(|p| p.parse().unwrap_or(0))
        .collect();
    if parts.is_empty() {
        return "1.0.0".to_string();
    }
    parts.resize(3, 0);
    format!("{}.{}.{}", parts[0], parts[1], parts[2])
}

/// The position a new release takes among `all`: after every release with a lower version, the
/// ones after it moved up one. Refuses a name already taken, one of equal precedence to a release
/// (`1.0.0+a` beside `1.0.0+b`), or one that is no semantic version.
///
/// # Errors
/// The name is refused or already a release.
pub fn place(all: &[Release], name: &str) -> Result<i64, Refused> {
    check_name(name)?;
    let mine = semantic(name)?;
    let precedence = |r: &Release| {
        Version::parse(&r.name)
            .ok()
            .map(|v| v.cmp_precedence(&mine))
    };
    if all
        .iter()
        .any(|r| r.name == name || precedence(r) == Some(Ordering::Equal))
    {
        return Err(Refused(format!("{name} is already a release")));
    }
    let before = all
        .iter()
        .filter(|r| precedence(r) == Some(Ordering::Less))
        .count();
    Ok(i64::try_from(before).unwrap_or(i64::MAX))
}

/// The position a release takes once renamed to `new`: where `place` puts that name among the
/// other releases. Refuses what `add` refuses against every other release, and the same name.
///
/// # Errors
/// The name is refused, already a release, or the release's own.
pub fn rename_place(all: &[Release], old: &str, new: &str) -> Result<i64, Refused> {
    if old == new {
        return Err(Refused(format!("{old} already has that name")));
    }
    let others: Vec<Release> = all.iter().filter(|r| r.name != old).cloned().collect();
    place(&others, new)
}

/// Why `from` cannot be merged into `to`: it is the same release, or `to` has shipped while `from`
/// still holds `open` items.
#[must_use]
pub fn merge_refusal(from: &str, to: &str, to_shipped: bool, open: &[String]) -> Option<String> {
    if from == to {
        return Some(format!("{from} cannot be merged into itself"));
    }
    (to_shipped && !open.is_empty()).then(|| {
        format!(
            "{to} has shipped and {from} still holds {} open: {}. Close them or move them to a \
             release not shipped first.",
            open.len(),
            open.join(", ")
        )
    })
}

/// Why a release cannot be removed while `held` items are in it.
#[must_use]
pub fn rm_refusal(name: &str, held: &[String]) -> Option<String> {
    (!held.is_empty()).then(|| {
        format!(
            "{name} holds {} items: {}. Merge it into another release with docket releases \
             merge, or move them first.",
            held.len(),
            held.join(", ")
        )
    })
}

/// The release a write names: `current` is the first not shipped, any other name a release not yet
/// shipped. An empty name is the backlog.
///
/// # Errors
/// The name is no release here, has shipped, or is `current` while every release has shipped.
pub fn resolve(all: &[Release], given: &str) -> Result<Option<String>, Refused> {
    let given = given.trim();
    if given.is_empty() {
        return Ok(None);
    }
    let open = unshipped(all);
    let choices = || {
        if open.is_empty() {
            "none is open: add one with docket releases add".to_string()
        } else {
            format!("give {CURRENT} or one of {}", open.join(" "))
        }
    };
    if given == CURRENT {
        return open
            .first()
            .cloned()
            .map(Some)
            .ok_or_else(|| Refused(format!("there is no current release: {}", choices())));
    }
    match all.iter().find(|r| r.name == given) {
        Some(r) if r.shipped_at.is_some() => {
            Err(Refused(format!("{given} has shipped: {}", choices())))
        }
        Some(r) => Ok(Some(r.name.clone())),
        None => Err(Refused(format!(
            "{given} is not a release here: {}",
            choices()
        ))),
    }
}

/// Where the open items of release `name` go when it ships: the release after it among those not
/// shipped, or none (the backlog) when it is the last.
#[must_use]
pub fn ship_destination(all: &[Release], name: &str) -> Option<String> {
    let position = all.iter().find(|r| r.name == name)?.position;
    all.iter()
        .filter(|r| r.shipped_at.is_none() && r.position > position)
        .min_by_key(|r| r.position)
        .map(|r| r.name.clone())
}

/// The releases not shipped that a tag names, in ship order: a tag is the release's name, or `v`
/// and the name.
#[must_use]
pub fn tagged(all: &[Release], tags: &[String]) -> Vec<String> {
    unshipped(all)
        .into_iter()
        .filter(|name| {
            tags.iter()
                .any(|t| t == name || t.strip_prefix('v') == Some(name.as_str()))
        })
        .collect()
}

#[cfg(test)]
#[path = "tests/release.rs"]
mod tests;
