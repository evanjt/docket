<script lang="ts">
  import { api } from '../lib/api';
  import { project } from '../lib/context';
  import { resource } from '../lib/live.svelte';
  import { byArea, countsText, driftCount, stageWord, STAGES } from '../lib/proposals';
  import { at, go, withParams } from '../lib/router.svelte';
  import { ago } from '../lib/time';
  import Word from '../components/Word.svelte';

  const ctx = project();

  const VIEWS = ['open', 'declined', 'lodged'] as const;
  type View = (typeof VIEWS)[number];
  const LABELS: Record<View, string> = { open: 'Waiting', declined: 'Declined', lodged: 'Lodged' };

  const view = $derived<View>((VIEWS as readonly string[]).includes(at.params.get('view') ?? '') ? (at.params.get('view') as View) : 'open');
  const stage = $derived(at.params.get('stage') ?? '');
  const drifted = $derived(at.params.get('drifted') === 'true');

  const rows = resource(() =>
    api.proposals(ctx.slug, view, { stage: view === 'open' && stage ? stage : undefined, drifted: drifted ? 'true' : undefined }),
  );
  const groups = $derived(byArea(rows.data ?? []));

  const set = (k: string, v: string | undefined) => go(withParams({ [k]: v, i: undefined }), true);
</script>

<div class="proposals">
  <div class="filters">
    <div class="views" role="tablist" aria-label="Proposals">
      {#each VIEWS as v (v)}
        <button role="tab" class="btn small" class:on={view === v} aria-selected={view === v}
          onclick={() => set('view', v === 'open' ? undefined : v)}>{LABELS[v]}</button>
      {/each}
    </div>
    {#if view === 'open'}
      <label class="pick"><span class="faint">Stage</span>
        <select value={stage} onchange={(e) => set('stage', e.currentTarget.value || undefined)}>
          <option value="">any</option>
          {#each STAGES as s (s)}<option value={s}>{s}</option>{/each}
        </select>
      </label>
      <label class="pick"><input type="checkbox" checked={drifted} onchange={(e) => set('drifted', e.currentTarget.checked ? 'true' : undefined)} /> Drifted only</label>
    {/if}
  </div>

  {#if rows.error && !rows.data}
    <p class="error">{rows.error}</p>
  {:else if !rows.data}
    <p class="faint">Reading the proposals</p>
  {:else if groups.length === 0}
    <div class="empty">
      <h2>No proposal here</h2>
      <p class="muted">A proposal is an idea held from every agent until you lodge it. File one with <span class="id">docket propose</span>.</p>
    </div>
  {:else}
    {#each groups as g (g.area)}
      <section>
        <h3>{g.area}</h3>
        <ul>
          {#each g.rows as r (r.id)}
            {@const drift = driftCount(r.anchor)}
            <li>
              <a class="id" href={ctx.item(r.id)}>{r.id}</a>
              <span class="title">{r.title}</span>
              {#if r.state === 'dropped'}
                <Word word="dropped" />
              {:else if r.lodged_at}
                <span class="tag">lodged{r.release ? ` in ${r.release}` : ''} {ago(r.lodged_at)}</span>
              {:else}
                <span class="stage tag" title={stageWord(r.stage)}>{r.stage}</span>
              {/if}
              {#if drift > 0}<span class="tag drift" title="citations changed since the anchor">{drift} drifted</span>{/if}
              <span class="faint counts">{countsText(r.counts)}</span>
              {#if r.explored.open + r.explored.closed > 0}
                <span class="faint">{r.explored.closed}/{r.explored.open + r.explored.closed} explored</span>
              {/if}
              {#if r.shelved_until}<span class="faint">until {r.shelved_until}</span>{/if}
              {#if r.reason}<span class="muted reason">{r.reason}</span>{:else if r.value}<span class="muted reason">{r.value}</span>{/if}
            </li>
          {/each}
        </ul>
      </section>
    {/each}
  {/if}
</div>

<style>
  .proposals {
    padding: 22px 28px 48px;
    max-width: 1200px;
  }

  .filters {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 14px;
    margin-bottom: 16px;
  }

  .views {
    display: flex;
    gap: 6px;
  }

  .btn.on {
    border-color: var(--accent);
    color: var(--accent);
    background: var(--accent-soft);
  }

  .pick {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    font-size: 12.5px;
  }

  h3 {
    margin: 18px 0 6px;
    font-size: 13px;
    color: var(--muted);
  }

  ul {
    list-style: none;
    margin: 0;
    padding: 0;
  }

  li {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 4px 10px;
    padding: 8px 4px;
    border-bottom: 1px solid var(--rule);
  }

  .title {
    font-weight: 600;
  }

  .stage {
    color: var(--w-proposed);
  }

  .drift {
    color: var(--w-blocked);
  }

  .reason {
    flex-basis: 100%;
    font-size: 12.5px;
  }
</style>
