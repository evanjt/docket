//! What every page, state word and key means.

use crate::doc::{Doc, seg};
use crate::style;

const HELP: &str = "What this screen shows

  docket is a work register: every project's tickets, questions, plans and packages, kept by one
  server. This screen reads it through the server and reads again whenever the server says the
  database moved, so what it shows is current. Every write below is one request to the server, as
  the command line makes it; a refusal shows at the foot, in the server's words, and nothing moves.

Pages

  Home        every project: its open tickets, what waits on you (YOURS), its flow. Enter opens one.
  Project     a sidebar, above the rest on a narrow screen:
              PROGRESS      closed of everything in the flow, the release's forecast dates as the
                            server works them out, and the open counts
              CLAIMED NOW   every claim: its branch, the host it was claimed on, how long ago
              YOURS         what waits on you
              AUDITS DUE    plans whose tickets are all closed, for an /audit session to check
              TO GET GOING  work starts with a session per role: /plan, /work or /audit
              LISTS         every list the browser shows
              and beside it:
              NEXT       the first of the queue, most urgent then oldest
              PLANS      plans under way: done of all they opened, and how many are claimed now
              MOVES      the last opens, closes, claims and decisions, a row per minute, newest
                         first; m shows every one of the last day
              Every count, id and list is a hot spot that opens it in the browser.
  Browser     a list beside the selected row in full: its facts, body, ties and log. Every id in it
              is a hot spot; opening one lists that item and everything tied to it.
  Yours (o)   what waits on you, then the open questions, one at a time with its whole body:
              a answers a question, r replies to a parked item, R retries what the loop parked.
  Plans (t)   plans, stories, packages and central ideas with their progress, then the areas. Space opens
              one's children, and the side shows what comes next under the selected one.
  Proposals (P) the plans the owner has not lodged, by area: stage, what hangs under each and the
              drift of its anchor. A proposal and what it holds are left out of Plans and the queues.
  Settings (S) every fact of the project, its value and what it means. Tab or j/k picks a fact,
              Enter edits it in place, and an empty value unsets it. A value the server refuses is
              named under the fact.

State words, each in its colour

  ready            waiting for someone to take it
  in progress      someone is working on it now
  to land          its job reported DONE; the change waits to be merged
  job failed       its job ended with any other report, or none
  under way        a plan whose tickets are open
  audit due        a plan whose tickets are all closed
  blocked          held by a dependency that is not yet satisfied
  waiting on owner waiting on you: something only you can do
  parked           set aside, in no queue
  done             closed, with the commit that fixed it
  dropped          closed without doing

  A verb in MOVES takes the colour of the word it leads to: claimed is the yellow of in progress,
  closed the dim of done.

Keys

  Tab / Shift-Tab        the next or previous id or count
  j / k, Down / Up       the next or previous row of a list; on a page with no list, as Tab
  Enter, l               open the one selected
  Esc, h, Left           back                         f, Right   forward again
  /                      search, the list following each key; Enter keeps it, Esc cancels
  F                      filter the queue: release:7.2.0 priority:high key:B complexity:low under:A7 area:kites
  Space                  open or close a row's children in the plans; in the other lists, as x
  PgUp / PgDn            scroll
  y                      on the cadence page, the daily series over 90 days or a year
  m                      on a project, every move of the last day or the last five
  g home   o yours   t plans   p cadence   S settings   ? this page   . read everything again   q quit

Mouse

  click                  open the id, count or list under the pointer, as Enter does; on the
                         settings page, edit the fact clicked
  click a row            select it in a list; a click on the selected row opens it
  wheel                  scroll the pane under the pointer, 3 lines a notch
  right click            back
  move over an id or row mark it, where the terminal reports the pointer's moves; the cursor stays
  Marking rows stays on the keyboard (x). While the screen has the mouse, most terminals select
  text with Shift held.

Writing

  x                      mark or unmark the row; a move acts on the marked rows, else on the row
  X                      clear the marks
  a                      answer the question; on one an agent decided, answering again overturns it
  r                      reply to a parked item: back to the agents with what happened
  !                      priority: then c critical, h high, n normal, l low
  c                      complexity: then h high, m medium, l low
  L                      link: then related ID, origin ID or parent PLAN
  :                      any verb of the command line, as close T3 abc1234 or priority high; an
                         id left out is the selected row's, ids left out are the marked rows
  Enter                  sends a typed line; Ctrl-E opens it in $EDITOR, and saving sends it;
                         Esc drops it

The same from a terminal

  docket next              the ready queue           docket todo         what is parked on you
  docket show B14          one item in full          docket derived      what agents decided, and why
  docket skills            the project's facts       docket wip          what is claimed, by host
";

#[must_use]
pub fn doc() -> Doc {
    let mut d = Doc::default();
    for line in HELP.lines() {
        let heading = !line.is_empty() && !line.starts_with(' ');
        let tone = if heading {
            style::bold()
        } else {
            ratatui::style::Style::default()
        };
        let mut segs = Vec::new();
        let mut rest = line;
        for w in [
            "ready",
            "waiting on owner",
            "in progress",
            "under way",
            "audit due",
            "done",
            "blocked",
            "proposed",
            "shelved",
            "dropped",
        ] {
            if let Some(tail) = line.strip_prefix(&format!("  {w} ")) {
                segs.push(seg("  ", tone));
                segs.push(seg(w, style::word(w)));
                rest = tail;
                segs.push(seg(" ", tone));
                break;
            }
        }
        segs.push(seg(rest, tone));
        d.line(segs);
    }
    d
}
