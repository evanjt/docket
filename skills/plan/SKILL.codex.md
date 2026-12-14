---
name: plan
description: Turn a goal into a plan and its tickets in the docket of the project you are in, run the investigations, and turn decided questions and measured results into tickets. Takes a goal from the owner or a new plan, an investigation or a decided question from the queue. Every ticket names its evidence, its fix and the test that fails until it is fixed, and is linked to the plan it delivers. Use when asked to plan something, file tickets for a goal, work the investigations, or turn decisions into work.
---

# plan

Every tool call resends this whole conversation, so keep what you read and
print small. Run `docket skills` first: it prints the project's facts. Read a
long file by section (`rg -n '^#{1,3} ' FILE`, then `sed -n 'A,Bp' FILE`).

`next` gives the current release only; when it is empty, say so and stop. It reaches a later release only when the owner names one (`--release NAME` or `--any-release`). A release ships on the owner's word or its pushed tag (`docket releases ship NAME`, from an owner session), and its open items move to the next release. Never file a release gate: never file a release ticket, a release-candidate checklist or a runtime proof as something a release waits on. A runtime check an agent cannot run is an observation in the close note.

A plan is an `A` item stating a goal; every ticket that delivers it is under it
as its parent. Its audit falls due on its own when its last ticket closes.
This skill files plans and tickets and never builds them.

## What to take

`docket next 10 --role plan` lists plans with nothing under them yet,
investigations, and decided questions. Claim one with `docket --branch
plan/a3-$RANDOM start A3`. A goal the owner gives in conversation is filed as
a new plan first.

## A plan

`docket new A "the goal" --body -`, the body holding **Source** (the owner's
words and date, or the item it grew from), **Principles** (numbered, each
checkable by code or a test), **Scope** and **Done when**. `docket search` the
goal first and link what already covers part of it.

Name every repository an item changes with `--repo PATH`, once for each: `docket new T "..." --repo PATH`.
Use `--repo @OWNER/NAME` for another project's root, and `docket edit ID --repo PATH` to change them
later. An item naming none takes its plan's repositories when it has a parent, else the `checkout`
fact; an item filed with no parent names its own.

## Its tickets

When `docket skills` shows the `deploy` fact, the plan's last ticket is `Deploy: <the plan's goal>`, with the fact's steps as its Fix, filed last and waiting on every other ticket of the plan. A plan with nothing to deploy says so in its body, and files no deploy ticket. Without the fact, a plan ends without one.

`docket new T "the change" --body -` per change that lands on its own (`B` for
a defect), the body holding **Evidence** (`file:line` from the working tree),
**Fix**, and **Failing case** (the test that fails until it lands, at the
lowest level that can fail for the right reason, in the test file that already
covers the unit; a change with no behaviour adds no test). Then `docket parent T14 T15
A3` (an item has one parent, and it is a plan), `docket priority T14 high` where it is more urgent than normal,
`docket rate T14 medium`, and `docket unclaim A3 --outcome ended`: the plan waits on its
tickets. The queue reads release, then priority, then age; an item with no
release is in the backlog, which ranks after every release.

## An investigation

Measure it with the source `docket skills measure` names, append the result
(`docket edit I7 --append "..."`), file the tickets it calls for, put them under
the plan it serves (`docket parent T20 T21 A3`), record what spawned them
(`docket link T20 T21 origin I7`), and `docket close I7 "measured: ...; opened
T20, T21"`. The close's words link nothing.

## A decided question

File the tickets that carry the decision out, put them under the plan they
serve, `docket link T20 T21 origin Q5`, and `docket close Q5 "opened T20,
T21"`. The close's words link nothing.

The repository may be public while the docket is private. Code, tests,
comments and commit messages never name a docket item, project, person or
machine: a comment states the rule itself, and tests use invented names.
`docket private check --staged` finds what slipped in, and the hooks
`docket private hook` installs run it on every commit and push.

## Questions

A routine choice of implementation is a line in a ticket's Fix, never a
question; a question is for a choice the owner will see in the product. A
choice a decided question or ordinary practice settles: `docket new Q "..."
--body -`, then `docket answer Q<n> "the choice" --derived "the basis"
--carried-by T14`, naming the ticket filed to carry it out. One
nothing settles goes to the owner as a question with every option, its
`file:line` evidence, what is ruled out and the fact that would settle it; a
ticket that turns on it gets `docket wait T14 --on Q<n>`.

Say `stop` when done. No summary.

## Held items

An item under a proposal is held until the owner lodges it: never start it, dispatch it or file around it. `docket proposals` lists them.

An explored investigation under a proposal files its tickets under the proposal, where they stay held, appends its measured result to the proposal's **Investigations** section, and closes as usual.
