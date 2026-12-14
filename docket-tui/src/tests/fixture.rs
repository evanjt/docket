//! A fixed project for the tests: a plan waiting on its work, a plan due for audit, a package half
//! done, tickets in each word, a question, a concept, and a second project.

use std::collections::BTreeMap;
use std::sync::Mutex;

use docket_core::api::{DuePlan, LeadState, Machines, PlanTally, PlanUnderWay, Summary};
use docket_core::flow::tally;
use docket_core::machine::Machine;
use docket_core::member::{Edge, Tie};
use docket_core::metrics::{Cadence, ReleaseRow, Step, Whole};
use docket_core::release::{Listed, Release};
use docket_core::rows::{Derived, EventRow, ItemRow, Progress, ProjectRow, Row, Shown, Status};
use docket_core::word::Kind;
use serde_json::Value;

use crate::filter::Filter;
use crate::source::{Result, Source};
use docket_core::board::Board;

fn project(slug: &str, skills: &[(&str, &str)]) -> ProjectRow {
    ProjectRow {
        slug: slug.into(),
        skills: skills
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect(),
        updated_at: String::new(),
        releases: Listed::new(vec![(1, release("4.2.0", 1)), (2, release("4.3.0", 2))]),
        areas: docket_core::area::Listed {
            rows: vec![(1, area("lanterns", 1)), (2, area("kites", 2))],
        },
    }
}

fn area(name: &str, position: i64) -> docket_core::area::Area {
    docket_core::area::Area {
        name: name.into(),
        position,
        ..docket_core::area::Area::default()
    }
}

fn release(name: &str, position: i64) -> Release {
    Release {
        name: name.into(),
        position,
        ..Release::default()
    }
}

fn item(rid: i64, id: &str, title: &str, state: &str) -> ItemRow {
    let key: String = id.chars().take_while(char::is_ascii_uppercase).collect();
    let item_type = match key.as_str() {
        "Q" => "question",
        "A" | "PK" => "plan",
        "B" => "bug",
        _ => "task",
    };
    ItemRow {
        rid,
        project: "o/p".into(),
        num: id[key.len()..].parse().unwrap(),
        item_type: item_type.into(),
        key,
        id: id.into(),
        title: title.into(),
        state: state.into(),
        turn: Some("agent".into()),
        opened_at: "2026-09-30T08:00:00Z".into(),
        updated_at: "2026-10-01T08:00:00Z".into(),
        ..ItemRow::default()
    }
}

/// The group an item's labels name: the blocked bug alone is in one.
fn group_of(rid: i64) -> Option<String> {
    (rid == 7).then(|| "loaves".to_string())
}

fn items() -> Vec<ItemRow> {
    let mut claimed = item(2, "T2", "Second member being built", "open");
    claimed.claim_branch = Some("audit/t2-1".into());
    claimed.claim_host = Some("devbox.lan".into());
    claimed.claim_job = Some("t2-b1".into());
    claimed.claim_on = Some("rack".into());
    claimed.claim_since = Some("2026-10-01T09:00:00Z".into());
    let mut question = item(5, "Q1", "Which shelf holds the loaves", "open");
    question.turn = Some("user".into());
    question.turn_note = Some("pick one".into());
    let mut blocked = item(7, "B1", "Loaves vanish after a restock", "open");
    blocked.wait_on = Some("item".into());
    blocked.wait_ref = Some("Q1".into());
    let plan = item(8, "A1", "Loaves stay put", "open");
    let mut out = vec![
        item(1, "T1", "First member, done", "done"),
        claimed,
        item(3, "T3", "Fix the loaf count", "open"),
        item(4, "PK1", "Loaf count has one owner", "open"),
        question,
        item(6, "CON1", "Crusts", "dropped"),
        blocked,
        plan,
        item(9, "A2", "Orders print at the till", "open"),
        item(10, "T4", "Print the order slips", "done"),
    ];
    for (rid, release) in [(1, 1), (2, 1), (3, 1), (10, 2)] {
        if let Some(i) = out.iter_mut().find(|i| i.rid == rid) {
            i.release_id = Some(release);
        }
    }
    for (rid, area) in [(2, 2), (3, 1), (4, 1), (7, 1)] {
        if let Some(i) = out.iter_mut().find(|i| i.rid == rid) {
            i.area_id = Some(area);
        }
    }
    for (rid, parent) in [(1, 4), (2, 4), (4, 8), (3, 8), (10, 9)] {
        if let Some(i) = out.iter_mut().find(|i| i.rid == rid) {
            i.parent_rid = Some(parent);
        }
    }
    out
}

fn ties() -> Vec<Tie> {
    vec![Tie {
        rid: 3,
        edge: Edge::Related,
        to: 6,
    }]
}

fn body(id: &str) -> String {
    match id {
        "T3" => "The cache in PK1 forgets T1's fix.\n\n- Needs Q1 answered first, not X9.".into(),
        "Q1" => "Two shelves could hold the loaves.\nThe owner picks one; B1 waits on it.".into(),
        _ => format!("Body of {id}."),
    }
}

pub struct Fixture {
    pub items: Mutex<Vec<ItemRow>>,
    pub ties: Vec<Tie>,
    /// Every write asked for, in order: the verb and its body.
    pub posts: Mutex<Vec<(String, Value)>>,
    /// The server's words for refusing every write, when set.
    pub refuse: Mutex<Option<String>>,
    /// The facts of o/p, which a `fact` write changes.
    pub facts: Mutex<Vec<(String, String)>>,
    /// The lead claim of every project, when one is held.
    pub lead: Mutex<Option<docket_core::lead::Lead>>,
    /// Whether that lead claim went unrenewed past the lapse.
    pub lapsed: Mutex<bool>,
    /// The release rows the server answers for every project.
    pub releases: Mutex<Vec<ReleaseRow>>,
    /// The owner-level agent settings every project reads.
    pub owner: Mutex<Vec<(String, String)>>,
    /// How many reads of projects and boards were asked for.
    pub reads: std::sync::atomic::AtomicUsize,
    /// How many whole boards were read.
    pub boards: std::sync::atomic::AtomicUsize,
    /// How long each read of a project page waits before it answers.
    pub delay: Mutex<std::time::Duration>,
    /// How many `status` reads were asked for.
    pub statuses: std::sync::atomic::AtomicUsize,
    /// Every cadence read asked for, in order: the step and the days.
    pub cadences: Mutex<Vec<(Step, u32)>>,
}

impl Default for Fixture {
    fn default() -> Self {
        Self {
            items: Mutex::new(items()),
            ties: ties(),
            posts: Mutex::new(Vec::new()),
            refuse: Mutex::new(None),
            facts: Mutex::new(Vec::new()),
            lead: Mutex::new(None),
            lapsed: Mutex::new(false),
            releases: Mutex::new(vec![
                ReleaseRow {
                    name: "4.2.0".into(),
                    closed: 1,
                    open: 2,
                    ready: 1,
                    held_later: 1,
                    ..ReleaseRow::default()
                },
                ReleaseRow {
                    name: "4.3.0".into(),
                    closed: 1,
                    ..ReleaseRow::default()
                },
            ]),
            owner: Mutex::new(Vec::new()),
            reads: std::sync::atomic::AtomicUsize::new(0),
            boards: std::sync::atomic::AtomicUsize::new(0),
            delay: Mutex::new(std::time::Duration::ZERO),
            statuses: std::sync::atomic::AtomicUsize::new(0),
            cadences: Mutex::new(Vec::new()),
        }
    }
}

impl Fixture {
    /// Files the plan as a proposal not lodged: it and what hangs under it are held.
    pub fn hold(&self, id: &str) {
        let mut items = self.items.lock().unwrap();
        let Some(root) = items.iter().find(|i| i.id == id).map(|i| i.rid) else {
            return;
        };
        for i in items.iter_mut() {
            if i.rid == root {
                i.area_id = Some(1);
            }
            if i.rid == root || i.parent_rid == Some(root) {
                i.held_by = Some(docket_core::proposal::Hold {
                    proposal: root,
                    shelved: false,
                });
            }
        }
    }

    fn proposal_of(b: &Board, i: &ItemRow) -> Option<Value> {
        let held = i.held_by.filter(|h| h.proposal == i.rid)?;
        let area = b.project.areas.name(i.area_id).unwrap_or("no area");
        let under = b.children(held.proposal);
        Some(serde_json::json!({
            "id": i.id, "title": i.title, "state": i.state, "area": area,
            "stage": "ready", "shelved_until": null, "lodged_at": null,
            "counts": [{ "key": "T", "n": under.len() }],
            "anchor": { "repo": "r", "sha": "abc1234", "at": "2026-10-01T08:00:00Z",
                        "drift": { "changed": 2 } },
        }))
    }

    fn nap(&self) {
        let delay = *self.delay.lock().unwrap();
        std::thread::sleep(delay);
    }

    pub fn board_now(&self) -> Board {
        Board::new(
            project("o/p", &[]),
            self.items.lock().unwrap().clone(),
            self.ties.clone(),
        )
    }

    fn row(b: &Board, i: &ItemRow) -> Row {
        Row {
            id: i.id.clone(),
            key: i.key.clone(),
            num: i.num,
            project: i.project.clone(),
            title: i.title.clone(),
            state: i.state.clone(),
            word: b.word(i),
            priority: "normal".into(),
            group: group_of(i.rid),
            turn: i.turn.clone(),
            turn_note: i.turn_note.clone(),
            claim_branch: i.claim_branch.clone(),
            claim_host: i.claim_host.clone(),
            claim_since: i.claim_since.clone(),
            claim_job: i.claim_job.clone(),
            claim_on: i.claim_on.clone(),
            claim_runner: i.claim_job.as_ref().map(|_| "claude".to_string()),
            wait_on: i.wait_on.clone(),
            wait_ref: i.wait_ref.clone(),
            body: body(&i.id),
            opened_at: i.opened_at.clone(),
            updated_at: i.updated_at.clone(),
            ..Row::default()
        }
    }

    fn rows(&self, keep: impl Fn(&Board, &ItemRow) -> bool) -> Vec<Row> {
        let b = self.board_now();
        b.items
            .iter()
            .filter(|i| keep(&b, i))
            .map(|i| Self::row(&b, i))
            .collect()
    }
}

impl Fixture {
    /// The writes asked for so far.
    pub fn sent(&self) -> Vec<(String, Value)> {
        self.posts.lock().unwrap().clone()
    }
}

impl Source for Fixture {
    fn lead(&self, slug: &str) -> Result<LeadState> {
        self.nap();
        Ok(LeadState {
            project: slug.into(),
            lead: self.lead.lock().unwrap().clone(),
            lapsed: *self.lapsed.lock().unwrap(),
            ..LeadState::default()
        })
    }

    fn owner_facts(&self, _slug: &str) -> Result<BTreeMap<String, String>> {
        Ok(self.owner.lock().unwrap().iter().cloned().collect())
    }

    fn whole(&self, _slug: &str, _days: u32) -> Result<Whole> {
        self.nap();
        Ok(Whole {
            progress: Progress {
                done: 2,
                total: 9,
                counted: 9,
                remaining: 7,
                ..Progress::default()
            },
            ..Whole::default()
        })
    }

    fn cadence(&self, _slug: &str, step: Step, days: u32) -> Result<Cadence> {
        self.cadences.lock().unwrap().push((step, days));
        let buckets = match step {
            Step::Hour => (days.min(31) * 24) as usize,
            Step::Day => days as usize,
        };
        let mut closed = vec![0; buckets];
        closed[buckets - 1] = 7;
        closed[buckets - 2] = 3;
        let mut running = vec![0; buckets];
        running[buckets - 1] = 2;
        let mut by_machine = BTreeMap::new();
        by_machine.insert("kiln".to_string(), running.clone());
        Ok(Cadence {
            step: step.word().into(),
            closed,
            open: vec![11; buckets],
            ready: vec![4; buckets],
            waiting: vec![2; buckets],
            claimed: vec![1; buckets],
            landed: vec![5; buckets],
            sent_back: vec![1; buckets],
            failed: vec![0; buckets],
            claim_close_p50: vec![1800; buckets],
            claim_close_p90: vec![5400; buckets],
            gate_p50: vec![600; buckets],
            running,
            running_by_machine: by_machine,
            ..Cadence::default()
        })
    }

    fn releases(&self, _slug: &str) -> Result<Vec<ReleaseRow>> {
        self.nap();
        Ok(self.releases.lock().unwrap().clone())
    }

    fn proposals(&self, _slug: &str) -> Result<Vec<Value>> {
        let b = self.board_now();
        Ok(b.items
            .iter()
            .filter_map(|i| Self::proposal_of(&b, i))
            .collect())
    }

    fn problems(&self, _slug: &str) -> Result<Vec<Value>> {
        Ok(vec![serde_json::json!({ "kind": "cycle", "id": "B1" })])
    }

    fn summary(&self, _slug: &str) -> Result<Summary> {
        self.nap();
        let b = self.board_now();
        let count = b.plan_count();
        Ok(Summary {
            plan_count: PlanTally {
                open: count.open,
                audit_due: count.audit_due,
            },
            plans: b
                .plans_under_way()
                .into_iter()
                .map(|(p, g)| PlanUnderWay {
                    id: p.id.clone(),
                    title: p.title.clone(),
                    done: g.done,
                    total: g.counted,
                    live: g.live,
                })
                .collect(),
            due: b
                .due_audits()
                .into_iter()
                .map(|p| DuePlan {
                    id: p.id.clone(),
                    title: p.title.clone(),
                })
                .collect(),
            problems: self.problems("")?,
        })
    }

    fn ids_of(&self, _slug: &str, rids: &[i64]) -> Result<std::collections::BTreeMap<i64, String>> {
        Ok(self
            .board_now()
            .items
            .iter()
            .filter(|i| rids.contains(&i.rid))
            .map(|i| (i.rid, i.id.clone()))
            .collect())
    }

    fn machines(&self) -> Result<Machines> {
        self.nap();
        let machine = |name: &str, slots: i64| Machine {
            name: name.into(),
            slots,
            runners: vec!["claude".into()],
            ..Machine::default()
        };
        Ok(Machines {
            machines: vec![machine("rack", 2), machine("shed", 1)],
        })
    }

    fn post(&self, verb: &str, body: &Value) -> Result<Value> {
        self.posts
            .lock()
            .unwrap()
            .push((verb.to_string(), body.clone()));
        if let Some(why) = self.refuse.lock().unwrap().clone() {
            return Err(why);
        }
        if verb == "fact" {
            let key = body["key"].as_str().unwrap_or_default().to_string();
            let value = body["value"].as_str().unwrap_or_default().to_string();
            let mut facts = self.facts.lock().unwrap();
            facts.retain(|(k, _)| *k != key);
            if !value.is_empty() {
                facts.push((key, value));
            }
        }
        Ok(Value::Null)
    }

    fn projects(&self) -> Result<Vec<ProjectRow>> {
        self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let run = [("mode", "run"), ("models", "medium=claude:m lead=claude:m")];
        let facts = self.facts.lock().unwrap().clone();
        let facts: Vec<(&str, &str)> = facts
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        Ok(vec![project("o/p", &facts), project("o/q", &run)])
    }

    fn status(&self, slug: &str) -> Result<Status> {
        self.nap();
        self.statuses
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let b = self.board_now();
        let words: Vec<(String, Kind, String)> = b
            .items
            .iter()
            .map(|i| (i.key.clone(), b.kind(i), b.word(i)))
            .collect();
        let (by_word, by_key) = tally(
            words
                .iter()
                .map(|(k, kind, w)| (k.as_str(), *kind, w.as_str())),
        );
        Ok(Status {
            project: slug.into(),
            host: "devbox".into(),
            total: by_word.values().sum(),
            by_word,
            by_key,
        })
    }

    fn next(&self, _: &str, n: usize, filter: &Filter) -> Result<Vec<Row>> {
        self.nap();
        let b = self.board_now();
        let held = filter
            .under
            .as_deref()
            .and_then(|id| b.get(id))
            .map(|i| b.holds(i));
        let mut out = self.rows(|b, i| {
            b.word(i) == "ready"
                && b.kind(i) == Kind::Work
                && held.as_ref().is_none_or(|h| h.contains(&i.rid))
                && filter
                    .key
                    .as_ref()
                    .is_none_or(|k| k.eq_ignore_ascii_case(&i.key))
        });
        out.truncate(n);
        Ok(out)
    }

    fn list(&self, route: &str, _: &str) -> Result<Vec<Row>> {
        self.nap();
        Ok(match route {
            "todo" => self.rows(|_, i| i.state == "open" && i.turn.as_deref() == Some("user")),
            "questions" => self.rows(|b, i| b.kind(i) == Kind::Decision && i.state == "open"),
            "wip" => self.rows(|_, i| i.claim_branch.is_some()),
            "groups" => self.rows(|_, i| group_of(i.rid).is_some()),
            _ => Vec::new(),
        })
    }

    fn group(&self, _: &str, name: &str) -> Result<Vec<Row>> {
        Ok(self.rows(|_, i| group_of(i.rid).as_deref() == Some(name)))
    }

    fn derived(&self, _: &str) -> Result<Vec<Derived>> {
        Ok(Vec::new())
    }

    fn search(&self, _: &str, words: &str) -> Result<Vec<Row>> {
        let words = words.to_lowercase();
        Ok(self.rows(|_, i| i.title.to_lowercase().contains(&words)))
    }

    fn show(&self, _: &str, id: &str) -> Result<Shown> {
        let b = self.board_now();
        let Some(i) = b.get(id) else {
            return Err(format!("404: no item {id} in o/p"));
        };
        let parent = i.parent_rid.and_then(|p| b.by_rid(p)).map(|p| p.id.clone());
        let origin = b
            .ties
            .iter()
            .filter(|t| t.edge == Edge::Origin && t.rid == i.rid)
            .filter_map(|t| b.by_rid(t.to).map(|p| p.id.clone()))
            .collect();
        let related = b
            .ties
            .iter()
            .filter(|t| t.edge == Edge::Related && (t.rid == i.rid || t.to == i.rid))
            .filter_map(|t| {
                b.by_rid(if t.rid == i.rid { t.to } else { t.rid })
                    .map(|p| p.id.clone())
            })
            .collect();
        let children = b.children(i.rid).iter().map(|c| c.id.clone()).collect();
        let progress: Option<Progress> = (b.kind(i) == Kind::Package).then(|| b.held_progress(i));
        Ok(Shown {
            row: Self::row(&b, i),
            related,
            parent,
            origin,
            children,
            cites: Vec::new(),
            progress,
            proposal: Self::proposal_of(&b, i),
        })
    }

    fn board(&self, slug: &str) -> Result<Board> {
        self.boards
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut b = self.board_now();
        b.project = self
            .projects()?
            .into_iter()
            .find(|p| p.slug == slug)
            .ok_or_else(|| format!("404: no project {slug}"))?;
        Ok(b)
    }

    fn log(&self, rid: i64) -> Result<Vec<EventRow>> {
        Ok(vec![EventRow {
            seq: rid,
            project: "o/p".into(),
            rid: Some(rid),
            at: "2026-09-30T08:00:00Z".into(),
            host: "devbox".into(),
            kind: "opened".into(),
            note: Some("filed beside T1".into()),
            ..EventRow::default()
        }])
    }

    fn recent(&self, _: &str) -> Result<Vec<EventRow>> {
        self.nap();
        let event = |seq: i64, rid: i64, at: &str, kind: &str| EventRow {
            seq,
            project: "o/p".into(),
            rid: Some(rid),
            at: at.into(),
            host: "devbox".into(),
            kind: kind.into(),
            ..EventRow::default()
        };
        Ok(vec![
            event(9, 2, "2026-10-01T09:00:00Z", "claimed"),
            event(8, 1, "2026-10-01T08:30:00Z", "closed"),
            event(7, 10, "2026-10-01T08:20:00Z", "closed"),
            event(6, 10, "2026-10-01T08:10:00Z", "claimed"),
            event(5, 9, "2026-10-01T08:00:00Z", "opened"),
            event(4, 10, "2026-09-30T09:00:00Z", "opened"),
            event(1, 3, "2026-09-30T08:00:00Z", "opened"),
        ])
    }
}
