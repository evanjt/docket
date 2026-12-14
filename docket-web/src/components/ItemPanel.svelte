<script lang="ts">
  import { inversionsOf, releaseRow } from '../lib/releases';
  import { api } from '../lib/api';
  import { project } from '../lib/context';
  import { bar, knownId, tally } from '../lib/flow';
  import { resource } from '../lib/live.svelte';
  import { render } from '../lib/markdown';
  import { stageWord } from '../lib/proposals';
  import { ITEM_KEYS, kindOfType } from '../lib/newitem';
  import { href } from '../lib/route';
  import { ago, stamp } from '../lib/time';
  import type { Kind, Row } from '../lib/types';
  import Actions from './Actions.svelte';
  import Bar from './Bar.svelte';
  import Word from './Word.svelte';

  let { id, onclose }: { id: string; onclose?: () => void } = $props();

  /** An item tied to this one: its word and title once read. */
  type Tie = { id: string; word?: string; title?: string };

  const ctx = project();
  const shown = resource(() => api.show(ctx.slug, id));
  const offers = resource(() => api.offers(ctx.slug, id));
  const deps = resource(() => api.deps(ctx.slug, id));
  const log = resource(() => api.log(ctx.slug, id));
  const about = resource(() => api.context(ctx.slug, id));

  const item = $derived(shown.data?.id === id ? shown.data : undefined);
  const node = $derived(ctx.board?.nodes.get(id));
  const kind = $derived<Kind>(node?.kind ?? kindOfType(item?.type));
  const meaning = $derived(ITEM_KEYS.find((t) => t.type === item?.type)?.meaning);
  const links = $derived({ known: (x: string) => knownId(x, ctx.board, ctx.keys), item: (x: string) => ctx.item(x) });
  const body = $derived(item ? render(item.body, links) : '');
  const dep = $derived(item ? deps.data : undefined);
  /** The items tied one way: the rows `/deps` reads, closed ones too; the board's open ones until it answers. */
  const tied = (rows: Row[] | undefined, ids: string[] | undefined): Tie[] =>
    rows ?? (ids ?? []).map((other) => ctx.board?.nodes.get(other) ?? { id: other });
  const parents = $derived(tied(dep?.parent, ctx.board?.parents.get(id)));
  const children = $derived(tied(dep?.children, ctx.board?.children.get(id)));
  const origins = $derived(tied(dep?.origin, ctx.board?.origins.get(id)));
  const spawned = $derived(tied(dep?.spawned, ctx.board?.spawned.get(id)));
  const related = $derived(tied(dep?.related, ctx.board?.related.get(id) ?? item?.related));
  const cites = $derived((item?.cites ?? []).filter((c) => c.path));
  const t = $derived(ctx.board && node ? tally(ctx.board, id) : item?.progress ? bar(item.progress) : null);
  const holds = $derived(dep?.holds ?? []);
  const groupMates = $derived(dep?.group ?? []);
  const mentions = $derived(dep?.mentions ?? []);
  const sameFiles = $derived(dep?.same_files ?? []);
  const check = resource(() => api.check(ctx.slug));
  const inversions = $derived(inversionsOf(check.data ?? [], id));
  const rel = $derived(item ? releaseRow(item.release, ctx.releases) : null);
  const more = $derived(about.data && item ? about.data : undefined);
  const stage = $derived(more?.proposal ?? null);
  const heldBy = $derived(more?.held_by ?? null);
  const anchors = $derived(more?.anchors ?? []);
  const host = (h: string | null | undefined) => (h ?? '').split('.')[0];
</script>

<article class="panel" aria-label={id}>
  {#if shown.error && !item}
    <header class="top"><span class="id">{id}</span>{#if onclose}<button class="x" onclick={onclose} aria-label="Hide {id}" title="Hide">×</button>{/if}</header>
    <p class="error">{shown.error}</p>
  {:else if !item}
    <header class="top"><span class="id">{id}</span></header>
    <p class="faint">Reading {id}</p>
  {:else}
    <header class="top">
      <span class="id big">{item.id}</span>
      <Word word={item.word} />
      {#if item.priority !== 'normal'}<span class="tag pri-{item.priority}">{item.priority}</span>{/if}
      {#if item.complexity}<span class="tag">{item.complexity} effort</span>{/if}
      {#if meaning}<span class="faint kind" title={meaning}>{meaning}</span>{/if}
      {#if onclose}<button class="x" onclick={onclose} aria-label="Hide {id}" title="Hide">×</button>{/if}
    </header>
    <h2>{item.title}</h2>

    <dl class="meta">
      <div><dt>Opened</dt><dd title={item.opened_at}>{stamp(item.opened_at)}</dd></div>
      <div><dt>Moved</dt><dd title={item.updated_at}>{ago(item.updated_at)}</dd></div>
      {#if item.group}<div><dt>Group</dt><dd>{item.group}</dd></div>{/if}
      {#if rel}
        <div><dt>Release</dt><dd>{rel.name}{rel.current ? ' (current)' : ''}</dd></div>
      {/if}
      {#if item.area}<div><dt>Area</dt><dd><a href={href(ctx.slug, 'work', { area: item.area })}>{item.area}</a></dd></div>{/if}
      {#if item.labels?.length}<div><dt>Labels</dt><dd>{item.labels.join(', ')}</dd></div>{/if}
      {#if item.claim_branch}
        <div><dt>Claimed</dt><dd><span class="id">{item.claim_branch}</span> on {host(item.claim_on ?? item.claim_host)}, {ago(item.claim_since)}{#if item.claim_job}, job <span class="id">{item.claim_job}</span>{/if}</dd></div>
      {/if}
      {#if t && t.total > 0}<div><dt>Opened items</dt><dd><Bar tally={t} /></dd></div>{/if}
    </dl>

    {#if item.wait_on || item.turn_note || item.decision || item.resolution}
      <div class="standing" style="--c: var(--w-{item.word.replace(/ /g, '-')}, var(--accent))">
        {#if item.wait_on}
          <p><strong>Waits on</strong>
            {#if item.wait_ref}<a class="id ref" href={ctx.item(item.wait_ref)}>{item.wait_ref}</a>{/if}
            {#if item.wait_on === 'condition'}<span class="faint">a task for the owner</span>{/if}
            {#if item.wait_since}<span class="faint">since {ago(item.wait_since)}</span>{/if}
          </p>
        {/if}
        {#if item.turn_note}<p><strong>{item.word === 'waiting on owner' ? 'Asks you' : 'Note'}</strong> {item.turn_note}</p>{/if}
        {#if item.decision}<p><strong>Decided</strong> {item.decision} {#if item.decided_at}<span class="faint">{ago(item.decided_at)}</span>{/if}</p>{/if}
        {#if item.resolution}<p><strong>{item.state === 'dropped' ? 'Dropped' : 'Resolution'}</strong> {item.resolution}
          {#if item.superseded_by}, superseded by <a class="id ref" href={ctx.item(item.superseded_by)}>{item.superseded_by}</a>{/if}</p>{/if}
      </div>
    {/if}

    {#if inversions.length}
      <div class="standing inversion" style="--c: var(--w-blocked)">
        {#each inversions as p (`${p.id}${p.by}`)}
          <p>
            <strong>Out of release order</strong>
            <a class="id ref" href={ctx.item(p.id ?? '')}>{p.id}</a> in {p.release} is held by
            <a class="id ref" href={ctx.item(p.by ?? '')}>{p.by}</a> in {p.later}.
          </p>
        {/each}
      </div>
    {/if}

    {#if stage}
      <div class="standing" style="--c: var(--w-{item.word.replace(/ /g, '-')}, var(--w-proposed))">
        <p><strong>Proposal</strong> <span class="tag" title={stageWord(stage.stage)}>{stage.stage}</span>
          <span class="faint">{stageWord(stage.stage)}</span></p>
        {#each anchors as a (a.repo)}
          {@const found = a.drift?.length ?? 0}
          <p><strong>Anchor</strong> <span class="id">{a.repo}@{a.sha.slice(0, 8)}</span>
            <span class="faint">taken {ago(a.at)}</span>
            {#if a.checked_at}<span class="faint">, checked {ago(a.checked_at)}</span>{/if}
            {#if found > 0}<span class="tag drift">{found} drifted</span>{:else if a.checked_at}<span class="faint">no drift</span>{/if}
          </p>
        {/each}
      </div>
    {:else if heldBy}
      <div class="standing" style="--c: var(--w-proposed)">
        <p><strong>Held by</strong> <a class="id ref" href={ctx.item(heldBy)}>{heldBy}</a>
          <span class="faint">out of every queue until the owner lodges it</span></p>
      </div>
    {/if}

    <Actions {item} {kind} offers={offers.data?.id === id ? offers.data : undefined} slug={ctx.slug} />

    {#if body}
      <div class="prose body">{@html body}</div>
    {:else}
      <p class="faint">No body.</p>
    {/if}

    {#if stage?.tree.length}
      <section>
        <h3>Held tree</h3>
        <ul class="ties">
          {#each stage.tree as h (h.id)}
            <li style="padding-left: {h.depth * 14}px">
              <a class="id" href={ctx.item(h.id)}>{h.id}</a>
              <Word word={h.word} plain />
              <span class="title">{h.title}</span>
              {#if h.waits_on.length}<span class="faint">waits on {h.waits_on.join(', ')}</span>{/if}
            </li>
          {/each}
        </ul>
      </section>
    {/if}

    {#if parents.length || origins.length || related.length || children.length || spawned.length}
      <section>
        <h3>Ties</h3>
        <ul class="ties">
          {#each parents as p (p.id)}{@render tie(p, 'its plan')}{/each}
          {#each origins as o (o.id)}{@render tie(o, 'spawned it')}{/each}
          {#each related as r (r.id)}{@render tie(r, 'related')}{/each}
          {#each children as c (c.id)}{@render tie(c, 'under it')}{/each}
          {#each spawned as c (c.id)}{@render tie(c, 'it spawned')}{/each}
        </ul>
      </section>
    {/if}

    {#if holds.length}
      <section>
        <h3>Holds</h3>
        <ul class="ties">{#each holds as h (h.id)}{@render row(h)}{/each}</ul>
      </section>
    {/if}

    {#if groupMates.length}
      <section>
        <h3>Group {item.group}</h3>
        <ul class="ties">{#each groupMates as g (g.id)}{@render row(g)}{/each}</ul>
      </section>
    {/if}

    {#if mentions.length}
      <section>
        <details>
          <summary>Mentions ({mentions.length})</summary>
          <ul class="ties">{#each mentions as m (m.id)}{@render row(m)}{/each}</ul>
        </details>
      </section>
    {/if}

    {#if sameFiles.length}
      <section>
        <details>
          <summary>Same files ({sameFiles.length})</summary>
          <ul class="ties">{#each sameFiles as f (f.id)}{@render row(f, `${f.shared ?? 0} shared`)}{/each}</ul>
        </details>
      </section>
    {/if}

    {#if cites.length}
      <section>
        <h3>Cites</h3>
        <ul class="cites">
          {#each cites as c, i (i)}<li><code>{c.path}{c.line ? `:${c.line}` : ''}</code></li>{/each}
        </ul>
      </section>
    {/if}

    <section>
      <h3>Log</h3>
      {#if log.data}
        <ol class="log">
          {#each [...log.data].reverse() as e (e.seq)}
            <li>
              <span class="when" title={e.at}>{stamp(e.at)}</span>
              <span class="what" >{e.kind}</span>
              <span class="note">{e.note ?? ''}</span>
              <span class="faint where">{host(e.host)}{e.branch ? ` ${e.branch}` : ''}</span>
            </li>
          {/each}
        </ol>
      {:else if log.error}
        <p class="error">{log.error}</p>
      {/if}
    </section>
  {/if}
</article>

{#snippet row(r: { id: string; word: string; title: string }, how = '')}
  <li>
    <span class="how faint">{how}</span>
    <a class="id" href={ctx.item(r.id)}>{r.id}</a>
    <Word word={r.word} plain /><span class="title">{r.title}</span>
  </li>
{/snippet}

{#snippet tie(n: Tie, how: string)}
  <li>
    <span class="how faint">{how}</span>
    <a class="id" href={ctx.item(n.id)}>{n.id}</a>
    {#if n.word !== undefined}<Word word={n.word} plain /><span class="title">{n.title}</span>{/if}
  </li>
{/snippet}

<style>
  .panel {
    display: flex;
    flex-direction: column;
    gap: 14px;
    padding: 20px 24px 40px;
  }

  .top {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 10px;
  }

  .big {
    font-size: 15px;
  }

  .kind {
    font-size: 12.5px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    max-width: 36ch;
  }

  .tag {
    font-size: 12px;
    padding: 1px 7px;
    border-radius: 10px;
    border: 1px solid var(--rule-strong);
    color: var(--muted);
  }

  .drift {
    border-color: var(--w-blocked);
    color: var(--w-blocked);
  }

  .pri-critical {
    border-color: var(--danger);
    color: var(--danger);
    font-weight: 600;
  }

  .pri-high {
    border-color: var(--w-under-way);
    color: var(--w-under-way);
  }

  .x {
    margin-left: auto;
    width: 30px;
    height: 30px;
    border: 0;
    border-radius: var(--radius);
    background: none;
    font-size: 22px;
    line-height: 1;
    color: var(--muted);
    cursor: pointer;
  }

  .x:hover {
    background: var(--sunk);
    color: var(--ink);
  }

  h2 {
    font-size: 21px;
    line-height: 1.3;
    max-width: 60ch;
    text-wrap: pretty;
  }

  .meta {
    display: flex;
    flex-wrap: wrap;
    gap: 6px 26px;
    margin: 0;
    font-size: 13px;
  }

  .meta div {
    display: flex;
    flex-direction: column;
    gap: 1px;
  }

  dt {
    font-size: 12px;
    color: var(--faint);
  }

  dd {
    margin: 0;
  }

  .standing {
    padding: 10px 14px;
    border-left: 3px solid var(--c);
    border-radius: 0 var(--radius) var(--radius) 0;
    background: var(--surface);
    font-size: 13.5px;
  }

  .standing p {
    margin: 0;
  }

  .standing p + p {
    margin-top: 6px;
  }

  .ref {
    color: var(--accent);
  }

  .body {
    padding-top: 4px;
  }

  section {
    padding-top: 12px;
    border-top: 1px solid var(--rule);
  }

  h3 {
    font-size: 13px;
    margin-bottom: 8px;
    color: var(--muted);
  }

  ul,
  ol {
    margin: 0;
    padding: 0;
    list-style: none;
  }

  .ties li {
    display: grid;
    grid-template-columns: 76px 56px 92px 1fr;
    align-items: baseline;
    gap: 8px;
    padding: 3px 0;
    font-size: 13px;
  }

  .ties .title {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .how {
    font-size: 12px;
  }

  .cites {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }

  .cites code {
    font-family: var(--mono);
    font-size: 12px;
    padding: 2px 6px;
    border-radius: 4px;
    background: var(--sunk);
  }

  .log li {
    display: grid;
    grid-template-columns: 112px 74px 1fr auto;
    gap: 10px;
    padding: 4px 0;
    font-size: 12.5px;
    border-bottom: 1px solid var(--rule);
  }

  .log li:last-child {
    border-bottom: 0;
  }

  .when {
    color: var(--muted);
  }

  .what {
    color: var(--c);
    font-weight: 600;
  }

  .note {
    overflow-wrap: anywhere;
  }

  .where {
    font-size: 12px;
    white-space: nowrap;
  }

  .error {
    color: var(--danger);
  }

  @media (max-width: 640px) {
    .panel {
      padding: 16px;
    }

    .log li {
      grid-template-columns: 1fr auto;
    }

    .log .note {
      grid-column: 1 / -1;
    }

    .ties li {
      grid-template-columns: 70px 50px 1fr;
    }

    .ties .title {
      grid-column: 1 / -1;
    }
  }
</style>
