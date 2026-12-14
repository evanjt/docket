---
name: ideate
description: Scan the project for ideas, check each against the docket, file the ones worth holding as proposals in full with their held tree of tickets, investigations and questions, and review them with the owner one at a time when asked. Never builds, lodges or explores without the owner's word. Use when asked to ideate, look for gaps in an area, scan the product for ideas, draft the sketches, refresh the proposals, or review the proposals.
---

# ideate

An idea is held from every agent until the owner lodges it. This skill finds ideas, files each as a
proposal with its whole tree held under it, and reviews them with the owner when asked. It never
builds, never lodges or explores a proposal without the owner's word, and never asks a held
question outside the review.

## 1. Start

Run `docket skills` first. It prints the facts for the project this directory belongs to: the
owner's name, the releases, where a real number comes from. Then read what is already known:

    docket proposals
    docket proposals --declined
    docket areas

and the plans under way. Read the project's own `AGENTS.md` rules on naming and privacy and follow
them in every body. Run `docket private check` before any text that may reach a public repository.

## 2. Intake, one of four

- **A theme from the owner** ("look for gaps in recording"): scan that area.
- **A sketch.** `docket proposals --stage sketch` lists each one-line `propose` the owner made in
  passing. Draft it.
- **A whole-product scan.** Split the product by area (`docket areas`), one sub-agent per area,
  started in parallel in one message with the Agent tool. Each gets a brief: the area; what to read
  in the docket and the tree; to check every idea against `docket search`, `docket similar`,
  `docket dropped` and the decided questions before suggesting it; to cite `file:line`; to rank by
  value to the product's user; and to mark effort.
- **A refresh.** `docket anchors check --all`, then each drifted proposal is re-read against the
  tree, its body corrected and re-anchored.

## 3. Check before filing

For every idea:

- A proposal, plan or ticket that already covers it is linked, not filed again.
- One the owner declined, or a decision settled, is left out, unless there is a new reason. That
  reason gets its own **Why raise it again** section naming the decision.
- Every claim a sub-agent made that the proposal rests on is spot-checked by reading the cited
  lines. A sub-agent's report is a lead, not a fact.

## 4. File the proposal

    docket propose "the goal, in one line" --area NAME --repo PATH --source "ideate, DATE" --body -

The body, in sections:

- **Value.** Who gains and what they would notice, in one or two sentences. The digest prints the
  first.
- **Now.** What exists, `file:line` read from the tree at the anchor.
- **Gap.** What is missing.
- **Proposal.** What changes, as the user sees it.
- **Changes.** Each file or module that would change and how, cited at the anchor; a new file named
  where it would go.
- **Prior decisions.** The ids that bear on it and why this one differs.
- **Questions.** The owner's choices it raises, each also filed as a `Q` under it.
- **Investigations.** What must be measured first, each also filed as an `I` under it.
- **Principles** and **Done when**, as a plan's.
- **Effort and risk.** Effort S, M or L, complexity rated as the plan skill rates it, and what could
  go wrong.

## 5. Its tree, all held

Under the proposal, with `--parent`:

- each ticket in the work skill's shape: Evidence, Fix, Failing case, plus Changes;
- each investigation with what it measures and the source of the number;
- each question in full: every option, its evidence, what is ruled out, the fact that settles it.

Dependencies go in with `docket wait`. Nothing takes a release. The client anchors each one.

## 6. Review with the owner, when asked

One proposal at a time, in prose, never an option-card tool, ordered by area so the subject does not
jump. Give the progress bar as the ask-questions skill gives it: in a fenced block, the bar,
`n/total`, the percentage, counted against the total when the review began.

Under 200 words per proposal: what the user would get, what it costs, what it rests on. Then the
owner's choices:

- **lodge**, and into which plan or theme it goes;
- **explore**, which investigations run first;
- **shelve**, until when;
- **refine**, what to change;
- **decline**, and why;
- or **leave it**.

Not deciding is an answer: record nothing and move on. A question the owner answers in passing is
recorded with `docket answer`.

## 7. End

Say `stop`. The docket holds what was filed; give no summary.
