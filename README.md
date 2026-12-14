# docket

**A work register for a fleet of coding agents, served from one database.**

docket keeps every project's tickets, questions, plans and decisions in one Postgres database behind
an HTTP API. Agents claim, close and file items through it from any machine, and the server is the
one place a claim is decided, so two machines never take the same item.

## Crates

| Crate | What |
|---|---|
| `docket-core` | the rules: status words, claims, refusals, the queue order and the API types |
| `docket-migration` | the schema as migrations, applied by the server before it listens |
| `docket-server` | axum and sea-orm over the database: read routes, the write verbs under `/do` and key auth |
| `docket` | the command line: every verb as a request to the server, printed as the text an agent reads |
| `docket-dump` | the database written one way into a git checkout, and rebuilt from one |

`docket-web` is the web client, a Svelte page the server serves.

## Quick Start

```bash
docker run -d --name docket-pg -e POSTGRES_PASSWORD=docket -p 127.0.0.1:5432:5432 postgres:18
echo "laptop owner $(openssl rand -hex 32)" > keys
DATABASE_URL=postgres://postgres:docket@127.0.0.1:5432/postgres DOCKET_KEYS=keys cargo run -p docket-server
```

The server applies any migration the database lacks, then listens on `127.0.0.1:7878` (set
`DOCKET_LISTEN` to change it). Every route but `/health` needs a key:

```bash
curl -H "Authorization: Bearer $KEY" http://127.0.0.1:7878/projects
```

## Client

`docket` reads the server's address and its key from `~/.config/docket/client`, or from
`DOCKET_SERVER` and `DOCKET_KEY` over it:

```bash
printf 'server = http://127.0.0.1:7878\nkey = %s\n' "$KEY" > ~/.config/docket/client
cargo run -p docket -- status
```

A command works out its project from `-p SLUG`, then `DOCKET_PROJECT`, then the directories bound
on this machine (`~/.config/docket/roots`, written by `docket bind` and by the first command run in
a checkout), then the outermost git repository, matched to a project by its remote's slug, a shared
remote or its directory name, or created.

## Web

`docket-web` does in the browser what the screen does: every project, a project's flow with what is running and what
waits on you, the lists beside an item in full, the plans with their progress, the log and the facts. Every verb is a
button on the item, and the page reads again whenever the database moves. `Ctrl K` goes to an item, a page or a
project, and `?` lists the keys.

The server serves it at `/ui/` from the directory `DOCKET_WEB` names, and sends `/` there. The Docker image builds it
and sets `DOCKET_WEB`. The page asks for a key once and keeps it in the browser:

```bash
cd docket-web && npm ci && npm run build
DOCKET_WEB=$PWD/dist DATABASE_URL=postgres://... DOCKET_KEYS=keys cargo run -p docket-server
```

`npm run dev` serves it at `http://localhost:5190/ui/` and passes `/api` on to the server `DOCKET_SERVER` names
(`http://docket.localhost` by default), so writes made there land in that server's database.

## Skills

Work is done by sessions, each taking one role with its skill, for Claude Code or Codex, as many at
once as wanted:

| Skill | What |
|---|---|
| `/plan` | a goal into a plan and its tickets; investigations and decided questions into tickets |
| `/work` | the next ticket: a worktree off the branch the session started from, the failing test first, merged back and closed |
| `/audit` | a plan whose tickets are all closed, checked once against what it asked; gaps filed as tickets |
| `/lead` | the project's one lead: every ticket, plan and due audit dispatched as a job on a machine with a free slot, on the model its complexity gives, then merged and closed |
| `/ideate` | a scan of the project for ideas, each checked against the docket and filed as a held proposal with its tree; reviewed with the owner one at a time |

The templates are in `skills/` and the client carries them. A skill names no project: each reads
the project's facts with `docket skills`. `docket skills install` writes them to `~/.claude/skills`
and `~/.agents/skills` and removes the skills they replace, after listing each change and asking
(`--yes` with no terminal; `docket skills diff` only lists). `docket instructions install` puts the
short docket block, `skills/docket-block.md`, into the AGENTS.md at the project's root the same way.

## Proposals

A proposal holds an idea from every agent until the owner lodges it. It is a plan item with a tree of
tickets and investigations under it, all held: `docket next`, `start` and the lead's queue skip them.
`docket proposals` lists them by area and stage (sketch, drafted, exploring, explored, shelved), the
owner's digest; `--drifted` keeps those whose anchor reported drift, `--dropped` shows the dropped
ones with the reason and `--lodged` the lodged ones with release and date. Every item under a proposal
is anchored to the commit and cited text it was written against.

```bash
docket propose "Cache the overview" --area server --body plan.md   # file an idea, or turn an open plan into one: docket propose A12
docket explore A31         # let a held investigation, or every one under the proposal, into the plan role's queue
docket lodge A31 --release current   # release the whole tree into a release; --drifted-ok lodges past changed citations
docket shelve A31 --until "after 1.2.0 ships" --note "waits on the move"   # out of the review; unshelve brings it back
docket drop A31 "not wanted"   # takes the tree with it; reopen A31 "reason" brings it back
docket anchors check --all # each citation unchanged, shifted, relocated, changed or gone; --fix rewrites shifted lines, --record posts what was found
```

`explore`, `lodge`, `shelve` and `unshelve` are the owner's: `docket` refuses them on an agent's key.
The `/ideate` skill scans the project for ideas, checks each against the docket, files the ones that
hold as proposals in full with their trees, and reviews them with the owner one at a time.

## Jobs

A lead claims an item and starts a job for it on a machine, locally or over ssh, once the job's
branch is in that machine's checkout of the project:

```bash
docket -p OWNER/REPO --branch lead/t14-123 job run --id T14 --runner claude --model MODEL --effort high --role build --timeout 120
docket job status            # every job here: running, done, failed or lost, and its report
docket job log lead-t14-123  # the last lines of its event stream
docket job kill lead-t14-123 # stops its whole process group
```

`run` adds a worktree beside the checkout on that branch, writes the role's brief from `skills/job/`
(build, audit or plan) and starts `claude -p` or `codex exec` headless in a process group of its own,
then returns. The job's directory under `$XDG_STATE_HOME/docket/jobs` (or `DOCKET_JOB_STATE`) holds
`meta.json`, the brief, the event stream, the pid and the exit code. A job builds and commits on its
branch and ends its final message with `DONE <sha>`, `WAITING Q<n>` or `FAILED <reason>`; `docket`
refuses `start`, `release`, `close`, `drop`, `reopen` and `land` inside one (`DOCKET_JOB` set),
which are the lead's. `DOCKET_JOB_RUNNER_CLAUDE` and `DOCKET_JOB_RUNNER_CODEX` replace the program
run.

`--timeout` is the job's budget in minutes, which `dispatch` passes from the `job_timeout` fact (240
when none is given). A Claude session starts with `BASH_MAX_TIMEOUT_MS` at that budget and
`BASH_DEFAULT_TIMEOUT_MS` at 30 minutes, so a native build or a measurement runs in the foreground
as long as the job may. A value already set in the environment of `job run` is kept. Codex gets
neither.

## Dispatch

A lead moves work with three commands, run in its checkout on the branch the work merges into:

```bash
docket dispatch T14 [--on NAME] [--runner R --model M --effort E] [--role build|audit|plan]
docket jobs [--wait] [--timeout 300] [--all]   # every machine's jobs, read where they run
docket collect T14 [--discard]                 # the job's change committed here, the job cleared
```

`dispatch` claims the item on a fresh `lead/` branch, recording the runner, job, model, machine and
role on the claim, pushes this checkout's head to the machine's checkout as that branch, and starts
the job there with `docket job run`. The model comes from the project's `models` fact by the item's
complexity unless given; the machine is the one with the runner and the most free slots, this one
first among equals, unless `--on` names it. A failed push or start gives the claim back. Another
machine is reached over ssh at its recorded address (`DOCKET_SSH` replaces the program), running
the `docket` on its path. Code moves only by git from the lead's machine, and commits are made
there only: the base is pushed to the job's machine as its branch, the job leaves its change
uncommitted and ends with a `MESSAGE` line, and `collect` takes the change (`docket job diff` on
that machine), commits it on the lead's machine with that message, and clears the job. A change
inside a submodule becomes a commit in the lead's own clone of that submodule, on a branch named
for the job and pushed nowhere, and the job's commit points at it. A change that cannot be
committed leaves the job where it ran, to collect again. `jobs --wait` returns once one of the running jobs ends.

A job runs in a slot worktree beside the machine's checkout (`<project>-slot1`, `-slot2`). Clearing
the job parks the slot, its head detached and its ignored files kept, and the next job there starts
with a warm build. Two facts keep those builds from filling the disk:

```bash
docket skills set job_clean "rm -rf target"   # run in a slot once collect clears its job
docket skills set job_clean_below 100         # only while the slot's disk has under 100 GB free
```

`collect` clears the job as soon as its change is committed here, before `land` queues it, and
`collect --discard` clears a failed or lost job the same way: the gate builds in its own worktree,
so the slot's output is not needed past that point. A discard first commits any change the job left onto `kept/<id>-<job>` in the lead's checkout; `docket stale` lists those branches and `--prune` removes them after 14 days. With `job_clean` alone, every slot a cleared
job frees is cleaned. With `job_clean_below` as well, a
slot is cleaned only while its disk is that short, whether it is being freed or reused, and the
gate run's kept worktree is cleaned between batches on the same terms. A watermark keeps the caches
warm while space is ample and gives it back before a job runs out. A failing command fails nothing:
its outcome goes to `clean.log` beside the project's jobs.

```bash
docket land [T14 ...]                # queue finished builds; default: every claim reading to land
docket land --back T14 "why"         # give one build of a failed gate run back, requeue the rest
docket land --log [T14]              # a gate run's whole log: the build's last run, or the newest
docket land --first T14              # put one build at the front of the queue, queuing it if need be
docket rebase T14 [--in ../fix-T14]  # carry a build onto the work branch's head as one commit
```

`land` runs in the project checkout on the branch the work lands on. It collects an ended job's
change first, records `land queue` on each item, and starts one gate run for the checkout in the
background unless one holds its lock, then returns. The gate run takes up to `land_batch` queued
builds at a time (6 by default), by item priority then oldest first, any put `--first` ahead of
them, and carries each onto the work branch's head in a
worktree as one commit under its commit's subject: the build's change from its base, replayed as a
three-way merge with that base, with the head as the commit's only parent, so nothing of the build
branch's history reaches the work branch and a base a squash rewrote still lands. The base is
recorded at dispatch and at collect under `refs/docket/base/<branch>`; a build with none is taken
from where it left the head. A submodule the build moved is replayed the same way in its own
repository onto the commit the head pins, the parent's commit pins the result, and the
submodule's branch moves to it once the batch lands. A build that conflicts is handed to
`land_resolve`, with the cherry-pick in progress, or left out with its files named. It runs the
`gate` fact's command there, with `DOCKET_LAND_BASE` naming the head and `DOCKET_LAND_PATHS` the
paths the batch changes, one per line; on exit 0 it fast-forwards the work branch, closes each item with the
sha of the commit that brought it in, and removes the branches and the worktree. A failed gate
of more than one build splits the batch in two halves, each gated in turn on the work branch's head
under a batch named from the one it came from (`land gating` events): a passing half lands, a
failing half is split again, until one build fails alone, which stays claimed as failed, with the gate's summary
or the log's last lines on its item, for `sendback_grace` minutes (30 by default); the other builds land.
In that period a new commit on its branch and `docket land ID` queue it again with nothing counted;
`docket land --back ID` gives it back at once, and past the period with no new commit it goes back and
counts toward `sendback_limit`. A batch of one fails the same way. With
`land_bisect` off, a failed gate keeps its builds out with the gate's summary or the log's last lines on each and the rest of
the queue goes on. Before a failing batch is split or kept out, and before a lone failing build is sent back,
the head is gated alone on the paths those builds change, its verdict kept per head and path set.
A head that fails is red: its builds go back in the queue with no send-back, so nothing counts
toward `sendback_limit`, and one critical item is filed for it, linked to them, which `docket next`
and `docket jobs` name on a `Red:` line. While the head is red, builds are gated one at a time and
none twice on one head; when a head passes on the red paths, the red state clears, the item is
dropped if nobody holds it, and batching resumes. With a `canary` fact, a command run on the work
branch's head after each landed batch in a worktree of its own, not the gate's: at most one runs, a
newer head replaces a queued one, it shows in `docket jobs` as `canary` with its head, and its whole
log is kept with the gate runs'. A failing canary marks the head red as above, with one critical item
and the same `Red:` line, and only a passing canary on a later head clears it. With a `suite_budget` fact, minutes, a passing canary that ran longer files one normal item and no other while it is open, and `docket status` shows the median canary run time of the last seven days against the seven days ending four weeks ago. With a `sweep` fact, a command for style, lint and format checks, a landing starts a sweep run when none has run for `sweep_every` hours (24 by default); it waits for a running canary, runs the command on the head in a worktree of its own, shows in `docket jobs` as `sweep`, and never touches the red state or holds a landing. One normal item, `style sweep of WORK`, keeps the findings: filed on the first failure, its body replaced while it is open, filed anew after it closes, and dropped by a passing sweep while nobody holds it. Style checks go in `sweep`, never in `gate`, `gates` or `canary`. It never pushes. With no `gate` fact, `land` refuses. The gate run's directory sits beside the project's
jobs, as `.land-` and the checkout's path: its lock, pid, exit code, stderr and `logs/<batch>.log`, the whole log of every gate run, the head's own runs among them (the last 50 runs or 14 days, whichever keeps more). The gate gets `DOCKET_LAND_SUMMARY`, a file path; a gate that writes its failing blocks there has the first 300 lines carried on a failed item in place of the log's last `land_log_lines` lines (80 by default), and the item names the whole log as `MACHINE:PATH`.

Each landed batch's head is pushed to every machine's checkout as `refs/docket/head/<work>`, forced
since a squash rewrites it, with the commits it pins in each submodule. A build's DONE stands only
once its change passes the gate on that head: when its session ends, the job's wrapper runs `docket
job settle` before it records the exit, and `docket jobs` shows the job as `settling`. A DONE with a
change is carried onto the newest head the machine holds, as a three-way merge from the job's base
that leaves the change uncommitted on that head and records the head as the job's base, so collect
commits onto it. The `gate` fact runs in the job's worktree with `DOCKET_LAND_BASE`,
`DOCKET_LAND_PATHS`, `DOCKET_LAND_SUMMARY` and `DOCKET_JOB_GATE=1`, so a gate that scopes its lanes
at landing may run its whole suites there. A pass reports `DONE gated <sha>`. A failed gate, a
conflict with the head, or a DONE with a change and no MESSAGE line resumes the same session with
what failed, at most `job_gate_tries` times (2 by default) inside `job_timeout`; a head that fails
the gate alone on the change's paths spends no resume and the report stays DONE with that note.
When the tries run out, the report is `FAILED the gate fails on <sha>: <first failing line>`, and
the change stays in the slot. A project with no `gate` fact settles nothing.

A build branch that holds the work branch's commits after its base, as a merge of the work branch
into it leaves, is refused at `land`. `docket rebase T14` carries the build's change onto the work
branch's head as one commit on its branch and records that head as its base; a conflict leaves the
branch as it was, and with `--in DIR` it is left in that worktree to settle, `git cherry-pick
--continue` and land. `collect --onto` does the same after committing.

## Private names

A repository may be public while its docket is private. `docket private check` reads the private
names from the server on the owner's key (`GET /private`: project slugs, owners, machines and their
addresses, the hosts on keys, events and claims, and every item title long enough to be its own),
adds this machine's user name, home and ssh host aliases, and searches the tracked files, the staged
change (`--staged`), a commit message (`--message FILE`) or every commit of a range (`--range
origin/main..HEAD`, `--range --all`). It also finds an address on a private network and an access
token by their shape. A name in lower case is matched in any case, one with a capital as written. A
hit prints `file:line: name` and exits 1. `--ids` also lists the docket item ids that code comments
cite, for a person to read.

The names are never written into the repository. A name that is public (a product's name, a public
dependency) is listed one a line in `$XDG_CONFIG_HOME/docket/public`, outside it; the owner and name
of `origin` are public already. A private name the docket cannot know (another machine's alias for
this one) is listed the same way in `$XDG_CONFIG_HOME/docket/private`. A licence, which names its holder by design, is not searched.
`docket private hook` installs a pre-commit hook (the staged change), a commit-msg hook and a
pre-push hook (every commit the push adds, then the tree). `docket private terms` prints the names,
for a history rewrite's replace file kept outside the repository.

## Keys

The keys file has one line per key, `host role key`, where role is `owner` or `agent`. The host is
what the server records on every event made with that key, so a client cannot claim to be another
machine. An agent key opens items with `new` or `add` only while its branch holds an open claim on an
item, of any kind, and each item it opens records that one as its origin. A branch with no open claim
files nothing and reports what it saw under Observations.

A machine that runs jobs names an agent key as `job_key = KEY` in its client file. `docket job run`
hands that key to the job and refuses to start one without it, or with an owner key, so no job can
answer as the owner.

## Machines and the lead

The machines jobs run on are rows on the server, so every machine reads the same list and none of
them is named in a repository or a skill. Each has a name, which is the host on its key, the ssh
address the other machines reach it at (`user@host`, or `ssh://user@host:port` for another port), its job slots (1 to 64) and the runners it has (`claude`,
`codex`). The owner's key sets them:

```bash
docket machine set NAME --ssh ADDRESS --slots 4 --runners claude,codex [--note "..."]
docket machine set NAME --slots 8      # a set changes only the fields it names
docket machine remove NAME
docket machines                        # every machine, * against the one this client runs on
```

A project has at most one lead: a session that takes the project's lead claim and renews it while it
runs. `docket lead take` takes it, `renew` keeps it, `give` hands it back and `show` (the default)
says who holds it. The holder is the key's host and a session name, the branch acting unless
`--session` names one. A take while another holder renewed within the project's `lead_lapse`
(minutes, 10 by default) is refused and names the holder; once the claim lapses, the next take takes
it over. A take, a takeover and a give each write a `lead` event on the project; a renewal does not.

## Routes

| Route | What |
|---|---|
| `GET /next`, `/todo`, `/questions`, `/research`, `/waiting`, `/derived`, `/wip`, `/groups`, `/done`, `/dropped` | the lists, with `project=SLUG` |
| `GET /proposals` | the proposals by area and stage, with `area`, `stage`, `drifted`, `dropped` and `lodged` filters |
| `GET /anchors` | the anchors of the items asked for, by `ids` or `under` a proposal |
| `GET /status` | the flow counts and the summary |
| `GET /show/{id}`, `/search`, `/similar/{id}` | one item, full-text search over Postgres `tsvector` |
| `GET /context/{id}`, `/log/{id}`, `/deps/{id}` | what `show` prints beside an item, its events, its ties |
| `GET /summary`, `/check`, `/audit`, `/graph`, `/files`, `/citations`, `/shares` | a project's status, integrity, audits, graph, cited files, claims sharing files |
| `GET /private` | the names private to the owner's docket, for `docket private check`; owner key only |
| `GET /counts`, `/whoami` | every project's counts; the host and role of the key presented |
| `GET /projects`, `/items`, `/events`, `/links` | the stored rows, filtered and paged |
| `GET /dump` | the rows changed after an event `seq` (`since=N`), or every row (`since=0`), for `docket-dump` |
| `GET /machines`, `POST /do/machine` | every machine; one set or removed (`remove: true`), on the owner's key |
| `GET /lead`, `POST /do/lead` | a project's lead claim; `act` take, renew or give, with the holder's `session` |
| `GET /publications`, `POST /do/publication` | a project's publications newest first; one recorded with its `published` and `work` shas and the `plans` it covers |
| `GET /squashed`, `POST /do/squashed` | where each `sha` (one or several, comma-separated, seven digits or more) a squash replaced went in `repo` (`.` for the work branch), followed through every later squash, `exact` or `behind` commits inside its group; a backfill's pairs recorded where the map holds none |
| `GET /ui/` | the web client when `DOCKET_WEB` is set, with `/` sent to it; neither asks for a key |
| `POST /do/{verb}` | `new`, `add`, `start`, `close`, `release`, `drop`, `reopen`, `propose`, `lodge`, `explore`, `shelve`, `unshelve`, `anchor`, `anchor-check`, `wait`, `resume`, `ask`, `reply`, `answer`, `decide`, `priority`, `rate`, `edit`, `link`, `parent`, `key`, `project`, `reindex` |

A refused write answers `409` with the reason, and nothing is written.

## Dump

`docket squash` records the map of each commit it replaced on the server (`/squashed`), so a sha a squash removed is traced to where it went.

`docket-dump` writes the database into a git checkout, one way: a file per item, and an event log,
a project file and, once a squash has run, a squash map file (`squash_map.jsonl`) per project. An item's file carries its release, area, type, priority, labels,
parent, origins, dependencies and every assignment row beside its title, state and body, so a
restore rebuilds each of them from the file. It reads the server and key from `DOCKET_SERVER` and `DOCKET_KEY`,
or `~/.config/docket/client`.

```bash
docket-dump --repo ~/dump                          # the rows changed since the last pass, committed and pushed
docket-dump --repo ~/dump --every 300              # a pass every five minutes
docket-dump --repo ~/dump --full --no-push         # every row, committed only
docket-dump --repo ~/dump --restore --database-url postgres://...   # an empty database rebuilt from the checkout
```

The checkout keeps its cursor (the last event it holds) in its own git config as
`docket.dumpedseq`, never committed. A push that fails leaves its commits for the next pass. A
checkout written before item files carried the assignment rows keeps its cursor under the earlier
`docket.dumpcursor`, so its next pass is a full one, and a restore refuses its older files until
then.

## Recovery

Two copies can rebuild a server: a `pg_dump` of the database, and the git checkout `docket-dump`
writes. Restore from the `pg_dump` when there is one; the git checkout is the fallback.

From a custom-format `pg_dump` file (`restore.dump` here), into an empty database owned by `docket`:

```bash
psql -U postgres -c 'create role docket' -c 'create database docket owner docket'
pg_restore -U postgres -d docket -j 4 --no-owner --role=docket --exit-on-error restore.dump
DATABASE_URL=postgres://postgres@localhost/docket DOCKET_KEYS=keys DOCKET_LISTEN=127.0.0.1:8080 docket-server
curl -f http://127.0.0.1:8080/health
```

The server applies any migration the restored schema lacks when it starts, so no separate step
follows the restore. A 56 MB dump restores in about 20 s (14 s with `-j 4`).

From the git checkout, when no `pg_dump` is left:

```bash
psql -U postgres -c 'create database docket owner docket'
docket-dump --repo ~/dump --restore --database-url postgres://postgres@localhost/docket
```

This takes about two minutes for the same data, and the checkout lacks what it does not write: the
machines, and the areas of history items, which a restore from git brings back as open ones.
Start the server on the result as above.

To check a restore, compare `docket status` and the newest event of each project against a
running copy or the last known counts: rows after the newest event the copy holds are the ones the
restore lacks.

`measure/restore-drill.sh` rehearses the whole procedure against a throwaway container and prints
the timings and row counts; run it before trusting a backup:

```bash
DUMP=restore.dump SERVER=target/release/docket-server JOBS=4 measure/restore-drill.sh
```

Set `GIT_DUMP` to a `docket-dump` binary to rehearse the git restore too, and `REFERENCE` to the URL
of a newer copy to see which rows the restore lacks.

## The move onto the core

The move onto the core (releases as rows, dependencies, one parent plan, an origin link, areas,
labels, a priority column and assignment rows) is planned by one function, `docket_core::migrate::plan`, over
the rows as they stood before the drop below; `docket admin migrate` reads the full dump in that
shape, each claim and turn from the item's open assignment. `docket admin migrate --dry-run` prints every change it makes to the
bound project (`--all` for every project), then each risky case and what is done about it: a plan
held by work in a later release, the edge that closes a cycle (kept as `related`), an item under two
plans (the earliest open one is its parent), a dependency in a later release (pulled into its
dependant's), a theme that is not a release, and the change to the dump's item files. An item whose theme is not a
release takes its parent plan's release, and the backlog without one or when the plan has none;
`--themes backlog` sends them all to the backlog. Each concept item becomes an area, named by its
title before the first colon in lower case, and is dropped; each item takes the area of its nearest
plan up the parent edges that has one, else its own concept's, the oldest tie when it has several. An
item tied to a concept other than its plan's, or to several with no plan, is a risky case, and the
items neither places wait on the rule for them. The dry run prints each area with its member count.
A case whose repair turns on an undecided rule
waits on it, and nothing is written while one does. A plan held by later
work always pulls that work into its own release.

```bash
docket admin migrate --dry-run
docket admin migrate --dry-run --all --themes backlog
```

The parent slice is applied when the server migrates: each item's `opened` links split as the plan
splits them, into one parent plan (`items.parent_rid`, set with `docket parent T1 A3`) and `origin`
links (`docket link T1 origin Q2`), which record what spawned an item and add no structure.

The area slice is applied the same way: each concept item becomes an `areas` row and is dropped
with "became area NAME", and each item the plan places takes it in `items.area_id`, unless it carries
an area already. An item neither its plan nor a concept places keeps no area.

Once every slice is applied, one migration drops the columns the core replaced: an item's claim
and turn, wait, scope, group, theme, rank, tags and sync conflict mark, and a project's key list and
themes. It refuses while an item still carries a sync conflict, naming each.

## Docker

```bash
docker build -t docket-server .
docker run -e DATABASE_URL=postgres://... -v "$PWD/keys:/etc/docket/keys:ro" -p 7878:7878 docket-server
```

The keys file must be readable by uid 10001.

## Docker Compose

`compose.yaml` runs the server and Postgres behind Traefik at `http://docket.localhost`, on port 80 of
this machine only, with the web client at `http://docket.localhost/ui/`. Postgres keeps its data in the
named volume `postgres` and is not published.
Set the database password and the keys file in a `.env` file beside it:

```bash
POSTGRES_PASSWORD=$(openssl rand -hex 24)
DOCKET_KEYS_FILE=/path/to/keys
DOCKET_UID=1000
DOCKET_GID=1000
```

Then `docker compose up -d --build`. The server waits for Postgres to be healthy and migrates it on
its first start.

## Tests

The tests need a Postgres on which they can create databases, named by `DATABASE_URL`. Each test makes
a database of its own and drops it when done:

```bash
docker run -d --name docket-test-pg -e POSTGRES_PASSWORD=pg -p 127.0.0.1:55433:5432 postgres:18
DATABASE_URL=postgres://postgres:pg@127.0.0.1:55433/postgres cargo test
```

The web client's tests need no server:

```bash
cd docket-web && npm test && npm run check
```

## Caveats

- The web client keeps its key in the browser's local storage until you sign out, so sign out on a machine you share.
- Writes take one advisory lock for their transaction, so they commit one at a time and their events
  become visible in `seq` order, which the dump's cursor relies on. Reads run side by side.
- Search ranks with Postgres `ts_rank` over title, id, cited paths and body, weighted in that order,
  and cuts its snippets with `ts_headline`.

## License

MIT
