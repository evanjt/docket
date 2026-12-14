---
name: work
description: Work the docket of the project you are in, one ticket at a time, alongside other sessions on the same queue. Claims the most urgent ticket on a branch only this session knows, works it in a worktree off the branch the session started from with the failing test first, merges it back and closes it. Records a choice a prior decision settles, and files a question only the owner can answer and works another ticket while it waits. Use when asked to work the queue, take the next ticket, or run docket next.
---

# work

Every tool call resends this whole conversation, so what you read and print is
paid for again on every later step. Work one ticket at a time and keep output
small.

`next` gives the current release only; when it is empty, say so and stop. It reaches a later release only when the owner names one (`--release NAME` or `--any-release`). A release ships on the owner's word or its pushed tag (`docket releases ship NAME`, from an owner session), and its open items move to the next release. Never file a release gate: never file a release ticket, a release-candidate checklist or a runtime proof as something a release waits on. A runtime check an agent cannot run is an observation in the close note.

## Before anything

    docket skills

It prints this project's facts: owner, worktree and merge commands, traps,
where a real number comes from, what only the owner can do. That output and
`AGENTS.md`, already loaded, are the orientation you need. Read a long file by
section: list its headings with `rg -n '^#{1,3} ' FILE` and read one with
`sed -n 'A,Bp' FILE`. A refused docket command says why.

Run from the project root. Note the branch the session started on (`git branch
--show-current`): worktrees start from it and merges go back into it.

## The loop

1. `docket next 10 --role work`: tickets nobody holds, by release, then priority, then oldest.
2. Claim on a branch nobody can guess:

       n=$RANDOM
       docket --branch audit/t14-$n start T14

   A refusal means another session holds it, it waits, or it is the owner's
   turn: take another. Never `--force` a live claim, never `unclaim` one you
   did not make. A group on the row is one session's work: claim each member
   as you reach it. Then `docket similar T14`, so work landed under another id
   is not repeated.
3. `docket skills worktree` prints the worktree command; run it with your id
   and `$n`, from the branch the session started on. `docket skills traps`
   says what breaks in a fresh worktree. Write the failing test first, see it
   fail, then name the one owner of the fact or its full inventory (every write
   site, caller and copy), then fix through it. Put the failing case in the test file that already covers the unit, and make a new file only when none does; a change with no behaviour (copy, layout, a rename) adds no test. Never `git stash`. Run the gates `AGENTS.md` names.
4. Where the `gate` fact is set (`docket skills gate`), do not merge or gate
   here: hand the branch to the gate queue with `docket land T14` and take the
   next ticket while the gate runs. Before claiming another, look after your
   own: a build of yours that reads gate failed or conflict in `docket wip` is
   fixed first (`docket land --log` prints the failure; queue it again with
   `docket land T14`). Where `gate` is unset, `docket skills merge` prints the merge; run it and read git's exit code.
   If another session merged first, rebase and merge again. Check content:
   `git show HEAD:<file> | grep <symbol>`. Never push. Then
   `docket close T14 <sha>`. A plan it names as unblocked is due for an audit,
   another session's work.
5. Repeat until `docket next --role work` offers nothing you can claim, or the
   number you were asked for is reached.

Close a ticket to its full fix. A part left undone is its own ticket under the
same plan before the close: `docket new T "..." --body -`, `docket parent T22
A3`, `docket link T22 origin T14`, `docket edit T14 --append "Closed short of
its fix: ..."`.

Name every repository an item changes with `--repo PATH`, once for each: `docket new T "..." --repo PATH`.
Use `--repo @OWNER/NAME` for another project's root, and `docket edit ID --repo PATH` to change them
later. An item naming none takes its plan's repositories when it has a parent, else the `checkout`
fact; an item filed with no parent names its own.

## Choices

A routine choice of implementation is a line in the close note, never a
question: a question is for a choice the owner will see in the product. One a
decided question or ordinary practice settles is recorded, carried by the
ticket in hand, and the work goes on:

    docket new Q "the decision" --body -
    docket answer Q<n> "the choice" --derived "the basis" --carried-by T14

A choice nothing settles (product direction, money, legal, the owner's devices
and accounts) is a question for the owner: `docket new Q "..." --body -` with
every option, its `file:line` evidence, what is ruled out and the fact that
would settle it, then `docket wait T14 --on Q<n>` and take another ticket. A
measurement nobody has taken is `docket new I`. Work only the owner can do is
`docket ask T14 "what is needed" --need hold|access|act|judge` (a device or thing in hand, an
account or store, an action from their machine, a judgement). The owner holds at most
`owner_limit` open asks; past it `ask` is refused: derive the choice, depend on an ask
already open, or wait.

A side finding is filed only when it is critical or high, or the docket block
puts it in the current release (`docket new B "..." --body - --release current
--priority high --complexity medium`); anything else is an observation on the ticket: `docket edit
T14 --append "Observed: ..."`. Never weaken a test to avoid a question. Cite `file:line` from the working tree, not
a document.

The repository may be public while the docket is private. Code, tests,
comments and commit messages never name a docket item, project, person or
machine: a comment states the rule itself, and tests use invented names.
`docket private check --staged` finds what slipped in, and the hooks
`docket private hook` installs run it on every commit and push.

## Under a lead

A lead may run the same queue, claiming each ticket and starting a job for it
with `docket job run`. A job follows its brief, not this skill: it leaves its
change uncommitted for the lead, never claims, merges or closes, and ends with
its report.
`docket` refuses `start`, `unclaim`, `close`, `drop` and `reopen` inside a
job. Beside a lead, take only what `docket next --role work` still offers.

Say `stop` when done. No summary.

## Held items

An item under a proposal is held until the owner lodges it: never start it, dispatch it or file around it. `docket proposals` lists them.
