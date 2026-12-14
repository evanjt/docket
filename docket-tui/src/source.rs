//! Where the screen reads from: the server through its routes, or fixed rows in a test.

use std::collections::{BTreeMap, HashMap, HashSet};

use docket_client::{Api, Error};
use docket_core::api::{LeadState, Machines, Summary};
use docket_core::member::{Edge, Tie};
use docket_core::metrics::{Cadence, ReleaseRow, Step, Whole};
use docket_core::release::Listed;
use docket_core::rows::{Derived, EventRow, ProjectRow, Row, Shown, Status};
use serde_json::Value;

use docket_core::board::Board;

use crate::filter::Filter;

pub type Result<T> = std::result::Result<T, String>;

/// The event kinds that move an item, which the moves read.
pub const MOVE_KINDS: &[&str] = &[
    "opened",
    "reopened",
    "closed",
    "dropped",
    "claimed",
    "released",
    "claim_lost",
    "asked",
    "replied",
    "decided",
    "waited",
    "resumed",
    "legacy",
];

/// How many of a project's newest moves the screen reads.
pub const RECENT: usize = 400;

pub trait Source: Sync {
    /// # Errors
    /// The words of whatever refused or failed.
    fn projects(&self) -> Result<Vec<ProjectRow>>;
    /// # Errors
    /// As `projects`.
    fn status(&self, slug: &str) -> Result<Status>;
    /// # Errors
    /// As `projects`.
    fn next(&self, slug: &str, n: usize, filter: &Filter) -> Result<Vec<Row>>;
    /// A list route by name: `todo`, `questions`, `groups`, `wip` and the rest.
    ///
    /// # Errors
    /// As `projects`.
    fn list(&self, route: &str, slug: &str) -> Result<Vec<Row>>;
    /// # Errors
    /// As `projects`.
    fn group(&self, slug: &str, name: &str) -> Result<Vec<Row>>;
    /// # Errors
    /// As `projects`.
    fn derived(&self, slug: &str) -> Result<Vec<Derived>>;
    /// # Errors
    /// As `projects`.
    fn search(&self, slug: &str, words: &str) -> Result<Vec<Row>>;
    /// # Errors
    /// As `projects`.
    fn show(&self, slug: &str, id: &str) -> Result<Shown>;
    /// # Errors
    /// As `projects`.
    fn board(&self, slug: &str) -> Result<Board>;
    /// One item's events, oldest first.
    ///
    /// # Errors
    /// As `projects`.
    fn log(&self, rid: i64) -> Result<Vec<EventRow>>;
    /// A project's newest moves, newest first.
    ///
    /// # Errors
    /// As `projects`.
    fn recent(&self, slug: &str) -> Result<Vec<EventRow>>;
    /// Who leads a project.
    ///
    /// # Errors
    /// As `projects`.
    fn lead(&self, slug: &str) -> Result<LeadState>;
    /// The owner-level agent settings, read through a project's facts route.
    ///
    /// # Errors
    /// As `projects`.
    fn owner_facts(&self, slug: &str) -> Result<BTreeMap<String, String>>;
    /// One row per unshipped release, the current first.
    ///
    /// # Errors
    /// As `projects`.
    fn releases(&self, slug: &str) -> Result<Vec<ReleaseRow>>;
    /// The whole project's progress and its days, as the server works them out.
    ///
    /// # Errors
    /// As `projects`.
    fn whole(&self, slug: &str, days: u32) -> Result<Whole>;
    /// The project's cadence series, a bucket per `step` over `days` days.
    ///
    /// # Errors
    /// As `projects`.
    fn cadence(&self, slug: &str, step: Step, days: u32) -> Result<Cadence>;
    /// The integrity problems `check` finds, each with its `kind`.
    ///
    /// # Errors
    /// As `projects`.
    fn problems(&self, slug: &str) -> Result<Vec<Value>>;
    /// The proposals digest: one row each with its area, stage, counts and anchor.
    ///
    /// # Errors
    /// As `projects`.
    fn proposals(&self, slug: &str) -> Result<Vec<Value>>;
    /// The plan counts, plans under way, plans due for audit and problems of a project.
    ///
    /// # Errors
    /// As `projects`.
    fn summary(&self, slug: &str) -> Result<Summary>;
    /// The id of each item with one of the rids, by rid.
    ///
    /// # Errors
    /// As `projects`.
    fn ids_of(&self, slug: &str, rids: &[i64]) -> Result<BTreeMap<i64, String>>;
    /// Every machine jobs run on, with its slots.
    ///
    /// # Errors
    /// As `projects`.
    fn machines(&self) -> Result<Machines>;
    /// A write verb, `POST /do/{verb}`, and the server's answer.
    ///
    /// # Errors
    /// The server's refusal in its own words, or why it could not be reached.
    fn post(&self, verb: &str, body: &Value) -> Result<Value>;
}

pub struct Http(pub Api);

impl Source for Http {
    fn projects(&self) -> Result<Vec<ProjectRow>> {
        self.0.projects().map_err(|e| e.to_string())
    }

    fn status(&self, slug: &str) -> Result<Status> {
        self.0.status(slug).map_err(|e| e.to_string())
    }

    fn next(&self, slug: &str, n: usize, filter: &Filter) -> Result<Vec<Row>> {
        self.0
            .next(slug, n, &filter.query())
            .map_err(|e| e.to_string())
    }

    fn list(&self, route: &str, slug: &str) -> Result<Vec<Row>> {
        self.0.list(route, slug).map_err(|e| e.to_string())
    }

    fn group(&self, slug: &str, name: &str) -> Result<Vec<Row>> {
        self.0.group(slug, name).map_err(|e| e.to_string())
    }

    fn derived(&self, slug: &str) -> Result<Vec<Derived>> {
        self.0.derived(slug).map_err(|e| e.to_string())
    }

    fn search(&self, slug: &str, words: &str) -> Result<Vec<Row>> {
        self.0.search(slug, words, 200).map_err(|e| e.to_string())
    }

    fn show(&self, slug: &str, id: &str) -> Result<Shown> {
        self.0.show(slug, id).map_err(|e| e.to_string())
    }

    fn board(&self, slug: &str) -> Result<Board> {
        board(&self.0, slug).map_err(|e| e.to_string())
    }

    fn log(&self, rid: i64) -> Result<Vec<EventRow>> {
        self.0.log(rid).map_err(|e| e.to_string())
    }

    fn recent(&self, slug: &str) -> Result<Vec<EventRow>> {
        self.0
            .recent(slug, MOVE_KINDS, RECENT)
            .map_err(|e| e.to_string())
    }

    fn lead(&self, slug: &str) -> Result<LeadState> {
        self.0.lead(slug).map_err(|e| e.to_string())
    }

    fn owner_facts(&self, slug: &str) -> Result<BTreeMap<String, String>> {
        Ok(self.0.facts(slug).map_err(|e| e.to_string())?.owner)
    }

    fn releases(&self, slug: &str) -> Result<Vec<ReleaseRow>> {
        self.0.release_rows(slug).map_err(|e| e.to_string())
    }

    fn whole(&self, slug: &str, days: u32) -> Result<Whole> {
        self.0
            .project_metrics(slug, days)
            .map_err(|e| e.to_string())
    }

    fn cadence(&self, slug: &str, step: Step, days: u32) -> Result<Cadence> {
        self.0.cadence(slug, step, days).map_err(|e| e.to_string())
    }

    fn problems(&self, slug: &str) -> Result<Vec<Value>> {
        self.0.check(slug).map_err(|e| e.to_string())
    }

    fn proposals(&self, slug: &str) -> Result<Vec<Value>> {
        self.0.proposals(slug).map_err(|e| e.to_string())
    }

    fn summary(&self, slug: &str) -> Result<Summary> {
        self.0.summary(slug).map_err(|e| e.to_string())
    }

    fn ids_of(&self, slug: &str, rids: &[i64]) -> Result<BTreeMap<i64, String>> {
        Ok(self
            .0
            .items_of(slug, rids)
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|i| (i.rid, i.id))
            .collect())
    }

    fn machines(&self) -> Result<Machines> {
        self.0.machines().map_err(|e| e.to_string())
    }

    fn post(&self, verb: &str, body: &Value) -> Result<Value> {
        self.0.post(verb, body).map_err(|e| match e {
            Error::Refused(_, why) | Error::Failed(why) | Error::Unreadable(why) => why,
        })
    }
}

/// A project's board from the stored lists: its row, its items with their parents, every `origin`
/// tie leaving them.
fn board(api: &Api, slug: &str) -> docket_client::api::Result<Board> {
    let mut project = api
        .projects()?
        .into_iter()
        .find(|p| p.slug == slug)
        .ok_or_else(|| docket_client::Error::Refused(404, format!("no project {slug}")))?;
    let rows = api.releases(slug, true)?;
    project.releases = Listed::new(rows.into_iter().map(|r| (r.id, r.release)).collect());
    let areas = api.areas(slug)?;
    project.areas = docket_core::area::Listed {
        rows: areas.into_iter().map(|r| (r.id, r.area)).collect(),
    };
    let mut items = api.items(slug)?;
    let waiting: HashMap<String, Row> = api
        .list("waiting", slug)?
        .into_iter()
        .map(|w| (w.id.clone(), w))
        .collect();
    for i in &mut items {
        if let Some(w) = waiting.get(&i.id) {
            i.wait_on.clone_from(&w.wait_on);
            i.wait_ref.clone_from(&w.wait_ref);
        }
    }
    let rids: Vec<i64> = items.iter().map(|i| i.rid).collect();
    let links = api.links_from(&rids, "origin")?;
    let mut seen = HashSet::new();
    let ties = links
        .into_iter()
        .filter_map(|l| {
            Some(Tie {
                rid: l.rid,
                edge: Edge::parse(&l.kind)?,
                to: l.to_rid?,
            })
        })
        .filter(|t| seen.insert((t.rid, t.to, t.edge == Edge::Origin)))
        .collect();
    Ok(Board::new(project, items, ties))
}
