//! The pages a screen can be on, each holding what it read and where its pointer stands, so going back
//! restores both.

use std::collections::BTreeSet;

use docket_core::api::LeadState;
use docket_core::machine::Machine;
use docket_core::metrics::ReleaseRow;
use docket_core::pace::Minute;
use docket_core::rows::{Derived, EventRow, ItemRow, ProjectRow, Row, Shown, Status};

use crate::doc::{Cursor, Listing};

#[derive(Clone)]
pub enum Page {
    Home(Home),
    Project(Project),
    Browser(Browser),
    Queue(Queue),
    Plans(Plans),
    Settings(Settings),
    Cadence(Cadence),
    Proposals(Proposals),
    Help(Help),
}

impl Page {
    /// What the crumbs call it.
    #[must_use]
    pub fn title(&self) -> String {
        match self {
            Page::Home(_) => "home".into(),
            Page::Project(p) => p.slug.clone(),
            Page::Browser(b) => b.listing.title(),
            Page::Queue(_) => "yours".into(),
            Page::Plans(_) => "plans".into(),
            Page::Settings(_) => "settings".into(),
            Page::Cadence(_) => "cadence".into(),
            Page::Proposals(_) => "proposals".into(),
            Page::Help(_) => "help".into(),
        }
    }

    /// The rows marked on a list page, none on a page with no list.
    #[must_use]
    pub fn marks(&self) -> Option<&BTreeSet<String>> {
        match self {
            Page::Browser(b) => Some(&b.marks),
            Page::Queue(q) => Some(&q.marks),
            Page::Plans(p) => Some(&p.marks),
            _ => None,
        }
    }

    pub fn marks_mut(&mut self) -> Option<&mut BTreeSet<String>> {
        match self {
            Page::Browser(b) => Some(&mut b.marks),
            Page::Queue(q) => Some(&mut q.marks),
            Page::Plans(p) => Some(&mut p.marks),
            _ => None,
        }
    }

    /// The project the page is in, none for home and help.
    #[must_use]
    pub fn slug(&self) -> Option<&str> {
        match self {
            Page::Home(_) | Page::Help(_) => None,
            Page::Project(p) => Some(&p.slug),
            Page::Browser(b) => Some(&b.slug),
            Page::Queue(q) => Some(&q.slug),
            Page::Plans(p) => Some(&p.slug),
            Page::Settings(s) => Some(&s.slug),
            Page::Cadence(c) => Some(&c.slug),
            Page::Proposals(p) => Some(&p.slug),
        }
    }
}

/// One project on the home page.
#[derive(Clone, Debug, Default)]
pub struct HomeRow {
    pub project: ProjectRow,
    pub status: Option<Status>,
    pub owner: Option<usize>,
    pub error: Option<String>,
}

#[derive(Clone, Default)]
pub struct Home {
    pub rows: Vec<HomeRow>,
    pub cursor: Cursor,
}

/// What a project's page shows beside its board.
#[derive(Clone, Debug, Default)]
pub struct ProjectData {
    pub status: Status,
    pub next: Vec<Row>,
    pub wip: Vec<Row>,
    pub minutes: Vec<Minute>,
    /// The moves shown are the newest ones, outside the window.
    pub stale: bool,
    /// One row per unshipped release, the current first, as the server works them out.
    pub releases: Vec<ReleaseRow>,
    pub now: i64,
    /// Who leads the project; `None` when the route could not be read.
    pub lead: Option<LeadState>,
    pub machines: Vec<Machine>,
    /// The whole project's progress, as the server works it out.
    pub progress: docket_core::metrics::Progress,
    /// Opened and closed per day for the last week, oldest first.
    pub trend: Vec<(u64, u64)>,
    /// The plan counts, the plans under way and the plans due for audit, as the server sends them.
    pub plans: docket_core::api::Summary,
    /// What waits on the owner, as the owner's queue lists it.
    pub yours: Vec<Row>,
    /// The open questions nobody has decided.
    pub questions: usize,
    /// The proposals held, shelved and drifted.
    pub proposals: docket_core::board::ProposalCount,
}

#[derive(Clone)]
pub struct Project {
    pub slug: String,
    pub data: Option<ProjectData>,
    pub cursor: Cursor,
    /// Every move of the window, not the last few.
    pub all_moves: bool,
}

/// One row of a browser's list.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    pub word: String,
    pub title: String,
    /// Why it stands where it does, or what tied it to the list.
    pub note: String,
    /// The release it is in; empty for the backlog.
    pub release: String,
    /// The area it is in; empty when it has none.
    pub area: String,
}

impl Entry {
    #[must_use]
    pub fn of_row(r: &Row) -> Self {
        let note = r
            .snip
            .clone()
            .or_else(|| {
                standing(
                    r.claim_branch.as_ref(),
                    r.claim_on.as_ref().or(r.claim_host.as_ref()),
                )
            })
            .or_else(|| waits(r.wait_on.as_deref(), r.wait_ref.as_deref()))
            .or_else(|| r.turn_note.clone())
            .unwrap_or_default();
        Self {
            id: r.id.clone(),
            word: r.word.clone(),
            title: r.title.clone(),
            note,
            release: r.release.clone().unwrap_or_default(),
            area: r.area.clone().unwrap_or_default(),
        }
    }

    #[must_use]
    pub fn of_item(i: &ItemRow, word: String, release: Option<&str>, area: Option<&str>) -> Self {
        let note = standing(
            i.claim_branch.as_ref(),
            i.claim_on.as_ref().or(i.claim_host.as_ref()),
        )
        .or_else(|| waits(i.wait_on.as_deref(), i.wait_ref.as_deref()))
        .or_else(|| i.turn_note.clone())
        .unwrap_or_default();
        Self {
            id: i.id.clone(),
            word,
            title: i.title.clone(),
            note,
            release: release.unwrap_or_default().to_string(),
            area: area.unwrap_or_default().to_string(),
        }
    }

    #[must_use]
    pub fn of_derived(d: &Derived) -> Self {
        let chose = d.chose.clone().unwrap_or_default();
        Self {
            id: d.id.clone(),
            word: d.state.clone(),
            title: d.title.clone(),
            note: format!("{chose} (from {})", d.basis),
            release: String::new(),
            area: String::new(),
        }
    }
}

fn standing(branch: Option<&String>, host: Option<&String>) -> Option<String> {
    let host = host.map_or("", |h| h.split('.').next().unwrap_or_default());
    branch.map(|b| format!("{b} on {host}"))
}

fn waits(on: Option<&str>, reference: Option<&str>) -> Option<String> {
    match on? {
        "condition" => Some(format!(
            "on {}, for the owner",
            reference.unwrap_or_default()
        )),
        _ => Some(format!("on {}", reference.unwrap_or_default())),
    }
}

/// One item in full, with its log.
#[derive(Clone, Debug, Default)]
pub struct Detail {
    pub shown: Shown,
    pub log: Vec<EventRow>,
}

/// The search being typed, and the list to go back to when it is cancelled.
#[derive(Clone, Debug)]
pub struct Typing {
    pub text: String,
    pub before: Listing,
}

#[derive(Clone)]
pub struct Browser {
    pub slug: String,
    pub listing: Listing,
    pub entries: Vec<Entry>,
    pub sel: usize,
    pub list_top: usize,
    pub detail: Option<Detail>,
    pub cursor: Cursor,
    pub typing: Option<Typing>,
    /// The rows picked for a move on several at once.
    pub marks: BTreeSet<String>,
}

impl Browser {
    #[must_use]
    pub fn new(slug: &str, listing: Listing) -> Self {
        Self {
            slug: slug.to_string(),
            listing,
            entries: Vec::new(),
            sel: 0,
            list_top: 0,
            detail: None,
            cursor: Cursor::default(),
            typing: None,
            marks: BTreeSet::new(),
        }
    }

    #[must_use]
    pub fn selected(&self) -> Option<&Entry> {
        self.entries.get(self.sel)
    }
}

#[derive(Clone)]
pub struct Queue {
    pub slug: String,
    pub rows: Vec<Row>,
    pub at: usize,
    pub cursor: Cursor,
    pub marks: BTreeSet<String>,
}

/// One row of the plans tree: a section heading, or an item at a depth.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlanRow {
    pub heading: Option<String>,
    pub id: String,
    pub depth: usize,
    pub word: String,
    pub title: String,
    pub done: u64,
    pub total: u64,
    pub live: u64,
    pub folded: Option<bool>,
    /// The area this row is, when it is one: it has no item to open.
    pub area: Option<String>,
}

#[derive(Clone)]
pub struct Plans {
    pub slug: String,
    pub rows: Vec<PlanRow>,
    pub open: BTreeSet<String>,
    pub sel: usize,
    pub list_top: usize,
    pub shown: Option<Shown>,
    pub next: Vec<Row>,
    pub cursor: Cursor,
    pub marks: BTreeSet<String>,
}

#[derive(Clone)]
pub struct Settings {
    pub slug: String,
    pub cursor: Cursor,
    /// The fact whose last value the server refused, and its words.
    pub refused: Option<(String, String)>,
}

/// One project's proposals as `/proposals` digests them.
#[derive(Clone)]
pub struct Proposals {
    pub slug: String,
    pub rows: Vec<serde_json::Value>,
    pub cursor: Cursor,
}

impl Proposals {
    #[must_use]
    pub fn new(slug: String) -> Self {
        Self {
            slug,
            rows: Vec::new(),
            cursor: Cursor::default(),
        }
    }
}

/// The series a cadence page draws and when and how they were read.
#[derive(Clone, Debug)]
pub struct CadenceData {
    /// Hour buckets over the last three days.
    pub hours: docket_core::metrics::Cadence,
    /// Day buckets over `days` days.
    pub days: docket_core::metrics::Cadence,
    pub read_at: i64,
}

/// One project's cadence: closes, depth, claim to close, gate time, send-backs and slot use.
#[derive(Clone)]
pub struct Cadence {
    pub slug: String,
    pub data: Option<CadenceData>,
    /// The daily series reaches a year back rather than 90 days.
    pub year: bool,
    pub cursor: Cursor,
}

impl Cadence {
    #[must_use]
    pub fn new(slug: String) -> Self {
        Self {
            slug,
            data: None,
            year: false,
            cursor: Cursor::default(),
        }
    }

    /// The days the daily series reads.
    #[must_use]
    pub fn day_span(&self) -> u32 {
        if self.year { 365 } else { 90 }
    }
}

#[derive(Clone, Default)]
pub struct Help {
    pub cursor: Cursor,
}
