---
name: squash
description: Squash the work branch of the project you are in, in place, into grouped commits above the remote ref the owner pushes it to. Runs docket squash to see the proposed groups, writes one terse line per group in the project's commit style, checks them for private names, writes them with docket squash --messages, and names the push command without running it. Use when asked to squash, publish the history, or write the published messages, and when docket next offers a squash.
---

# squash

Run `docket skills` first. It prints the facts for the project this directory
belongs to: `work` is the branch builds land on and the owner pushes, `publish`
names the remote ref it is pushed to (such as `origin/main`). Run from the
project root.

Each landed build leaves one commit on the work branch. A squash rewrites the
work branch's commits above the remote ref in place, one commit per group,
with the same final tree. It keeps the old tip under `refs/docket/squashed/`,
moves each done item's close sha onto its group's commit, and never pushes. It
may run whatever is claimed or queued: it waits for a gate batch in progress to
end, queued builds wait for it, and a build dispatched before it lands on the
squashed head as one commit. Each submodule the project names is squashed the
same way on its own branch, and the parent's commits pin the new ones. Every
commit it replaced, the submodules' too, is recorded on the server with the
commit that replaced it, so `docket show` and `docket audit` follow an old sha
on any machine. A squash run before that map existed is recorded with
`docket squash --index`, run in the checkout that kept its old tip.

## 1. See the groups

    docket squash

It prints each proposed commit: the landings it covers, oldest first, and the
items they closed. `--cap N` merges adjacent proposals until at most N remain.
When it prints nothing to publish, stop. When it refuses, the reason is in its
line (a remote ref this checkout lacks, a pinned submodule commit it does not
hold): report it to the owner and stop.

## 2. Write one line per group

One line per proposed commit, oldest first, in the project's commit style, the
rules of the job's commit line: imperative, the first word capitalised, at most
72 characters, no articles, no trailing punctuation, no prefix such as `feat:`,
compound actions joined with commas (`Add squash command, guard messages`).
Describe what the code does. When a group finishes several plans, join them into
one line. A line never carries an item id, a plan id, a branch name, a round or
phase label, or the name of any tool or assistant. Write the lines to a file
outside the repository.

## 3. Check them

    docket private check

Run it over the tracked files, and read each line against the same rule. A line
that names an item, project, person or machine is rewritten before it is used.

## 4. Write the squashed commits

    docket squash --messages FILE

It rewrites the work branch from the lines, one commit per proposal, and refuses
a line count that does not match. Run `docket squash` again: it offers nothing
more to publish.

A submodule's commits describe its own changes, not the parent's. `docket squash`
lists each submodule's proposed commits under `[path]`, with the commits each
holds. Write its lines from those commits, after the parent's lines, under a line
`[path]`, oldest first, one per commit listed. A submodule with no section takes
the parent's lines; a section whose count differs is refused.

## 5. Never push

End with the push lines it prints, which the push ask carries, for the owner to
run, each submodule's first:

    git -C lib push origin main:main
    git push origin main:main

The pre-push hook `docket private hook` installs refuses a push of the work
branch that adds a commit no squash wrote. Never push yourself, and never move
the work branch by hand.

On a project still on two refs (a landing branch such as `land` beside `main`),
the first squash builds the groups onto the remote ref and moves the local
`main` onto them; it prints the step left for the owner: `docket skills set
work main`, then deleting the old landing branch.
