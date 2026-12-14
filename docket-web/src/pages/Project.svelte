<script lang="ts">
  import { untrack } from 'svelte';
  import { api } from '../lib/api';
  import { provide } from '../lib/context';
  import { board } from '../lib/flow';
  import { kindOfType } from '../lib/newitem';
  import { escapeTo, fieldText, searchOrigin } from '../lib/searchbox';
  import { releaseList } from '../lib/releases';
  import { parseFilter, searchHref } from '../lib/filter';
  import { live, resource } from '../lib/live.svelte';
  import { href, type Tab } from '../lib/route';
  import { at, go, withParams } from '../lib/router.svelte';
  import { here } from '../lib/here.svelte';
  import { project, session } from '../lib/session.svelte';
  import NewItem from '../components/NewItem.svelte';
  import ItemPanel from '../components/ItemPanel.svelte';
  import Overview from './Overview.svelte';
  import Work from './Work.svelte';
  import Plans from './Plans.svelte';
  import Proposals from './Proposals.svelte';
  import Areas from './Areas.svelte';
  import Yours from './Yours.svelte';
  import Activity from './Activity.svelte';
  import Settings from './Settings.svelte';

  let { slug, tab }: { slug: string; tab: Tab } = $props();
  let creating = $state(false);
  let searchBox: HTMLInputElement | undefined = $state();
  let typed = $state(at.params.get('q') ?? '');
  let timer: ReturnType<typeof setTimeout> | undefined;
  /** The page a search was typed on, which Escape on its results returns to. */
  let origin: string | null = null;
  const urlQuery = $derived(at.params.get('q') ?? '');

  $effect(() => {
    const q = urlQuery;
    typed = fieldText(untrack(() => typed), q);
  });

  /** Typing goes to the Work tab's results, keeping the filter in the query string. */
  function search(text: string) {
    clearTimeout(timer);
    timer = setTimeout(() => {
      const t = text.trim();
      origin = searchOrigin(origin, tab, location.pathname + location.search);
      if (tab === 'work') go(withParams({ q: t || undefined, i: undefined }), true);
      else go(searchHref(slug, t, parseFilter(at.params, { priorities, levels })));
    }, 220);
  }

  /** Leaves the search results for the page the search was typed on. */
  function leaveSearch() {
    clearTimeout(timer);
    typed = '';
    searchBox?.blur();
    go(escapeTo(origin, href(slug, 'overview')));
    origin = null;
  }

  function onkey(e: KeyboardEvent) {
    const t = e.target as HTMLElement;
    const searching = tab === 'work' && (typed.trim() !== '' || urlQuery !== '');
    if (t.closest('input, textarea, select, [contenteditable]')) {
      if (e.key === 'Escape' && t === searchBox) {
        e.preventDefault();
        if (searching) leaveSearch();
        else searchBox?.blur();
      }
      return;
    }
    if (e.key === 'Escape' && searching && !e.metaKey && !e.ctrlKey && !e.altKey) {
      e.preventDefault();
      leaveSearch();
      return;
    }
    if (e.key === '/' && !e.metaKey && !e.ctrlKey && !e.altKey) {
      e.preventDefault();
      searchBox?.focus();
    }
  }

  const graph = resource(
    () => api.graph(slug),
    () => live.graph,
  );
  const todo = resource(() => api.list('todo', slug));
  const questions = resource(() => api.list('questions', slug));
  const facts = resource(() => api.facts(slug));
  const status = resource(
    () => api.status(slug),
    () => live.graph,
  );
  const areaRows = resource(
    () => api.areas(slug),
    () => live.graph,
  );
  const areas = $derived(areaRows.data ?? []);
  const releases = $derived(facts.data?.project === slug ? releaseList(facts.data.skills) : []);
  const priorities = $derived(facts.data?.project === slug ? facts.data.priorities : []);
  const levels = $derived(facts.data?.project === slug ? facts.data.levels : []);
  const b = $derived(graph.data?.project === slug ? board(graph.data) : undefined);
  const keys = $derived(status.data?.project === slug ? Object.keys(status.data.by_key).sort() : []);
  const yours = $derived(new Set([...(todo.data ?? []), ...(questions.data ?? [])].map((r) => r.id)).size);
  const open = $derived(at.params.get('i'));
  /** The item open beside the page when the board leaves it out, closed, read for a new item's defaults. */
  const openShown = resource(() => (creating && open && b && !b.nodes.has(open) ? api.show(slug, open) : null));
  const from = $derived.by(() => {
    if (!open) return undefined;
    const n = b?.nodes.get(open);
    if (n) return n;
    const s = openShown.data;
    return s?.id === open ? { id: s.id, release: s.release, kind: kindOfType(s.type) } : undefined;
  });

  provide({
    get slug() {
      return slug;
    },
    get row() {
      return project(slug);
    },
    get board() {
      return b;
    },
    get areas() {
      return areas;
    },
    get releases() {
      return releases;
    },
    get priorities() {
      return priorities;
    },
    get levels() {
      return levels;
    },
    get keys() {
      return keys;
    },
    item(id: string) {
      const q = new URLSearchParams(at.params);
      q.set('i', id);
      return `${at.path}?${q}`;
    },
  });

  const TABS: { tab: Tab; label: string; key: string }[] = [
    { tab: 'overview', label: 'Overview', key: 'o' },
    { tab: 'work', label: 'Work', key: 'w' },
    { tab: 'plans', label: 'Plans', key: 'p' },
    { tab: 'proposals', label: 'Proposals', key: 'l' },
    { tab: 'areas', label: 'Areas', key: 'r' },
    { tab: 'yours', label: 'Yours', key: 'y' },
    { tab: 'activity', label: 'Activity', key: 'a' },
    { tab: 'settings', label: 'Settings', key: 's' },
  ];

  $effect(() => {
    here.slug = slug;
    here.board = b;
    return () => {
      here.slug = null;
      here.board = undefined;
    };
  });

  const owner = $derived(slug.includes('/') ? slug.slice(0, slug.indexOf('/') + 1) : '');
  const name = $derived(slug.slice(owner.length));

  function closeItem() {
    go(withParams({ i: undefined }));
  }
</script>

<svelte:window onkeydown={onkey} />

<div class="project">
  <header class="head">
    <div class="name">
      <h1><span class="owner">{owner}</span>{name}</h1>
      {#if session.me?.owner}<button class="btn small" onclick={() => (creating = true)}>New item</button>{/if}
    </div>
    <input
      bind:this={searchBox}
      class="field search"
      type="search"
      placeholder="Search ids, titles, files and bodies"
      bind:value={typed}
      oninput={() => search(typed)}
      aria-label="Search"
    />
    <nav class="tabs" aria-label="Pages of {slug}">
      {#each TABS as t (t.tab)}
        <a href={href(slug, t.tab)} class:active={tab === t.tab} aria-current={tab === t.tab ? 'page' : undefined}
          title="g then {t.key}">
          {t.label}
          {#if t.tab === 'yours' && yours > 0}<span class="badge">{yours}</span>{/if}
        </a>
      {/each}
    </nav>
  </header>

  {#if graph.error && !b}
    <p class="error">{graph.error}</p>
  {/if}

  <div class="page" class:split={tab === 'work'}>
    {#key slug}
      {#if tab === 'overview'}<Overview />
      {:else if tab === 'work'}<Work />
      {:else if tab === 'plans'}<Plans />
      {:else if tab === 'proposals'}<Proposals />
      {:else if tab === 'areas'}<Areas />
      {:else if tab === 'yours'}<Yours />
      {:else if tab === 'activity'}<Activity />
      {:else if tab === 'settings'}<Settings />
      {/if}
    {/key}
  </div>

  <NewItem bind:open={creating} {from} />

  {#if open && tab !== 'work'}
    <div class="scrim" role="presentation" onclick={closeItem}></div>
    <aside class="drawer" aria-label="Item {open}">
      {#key open}<ItemPanel id={open} onclose={closeItem} />{/key}
    </aside>
  {/if}
</div>

<style>
  .project {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-width: 0;
  }

  .head {
    display: flex;
    flex-wrap: wrap;
    align-items: flex-end;
    justify-content: space-between;
    gap: 10px 24px;
    padding: 18px 28px 0;
    border-bottom: 1px solid var(--rule);
    background: var(--surface);
  }

  .name {
    display: flex;
    align-items: center;
    gap: 14px;
    min-width: 0;
    padding-bottom: 12px;
  }

  h1 {
    font-size: 22px;
    letter-spacing: -0.025em;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .owner {
    color: var(--faint);
    font-weight: 500;
  }

  .search {
    flex: 1 1 220px;
    max-width: 360px;
    margin-bottom: 10px;
  }

  .tabs {
    display: flex;
    gap: 2px;
    overflow-x: auto;
    scrollbar-width: none;
  }

  .tabs a {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 8px 12px 11px;
    border-bottom: 2px solid transparent;
    color: var(--muted);
    font-weight: 500;
    white-space: nowrap;
  }

  .tabs a:hover {
    color: var(--ink);
  }

  .tabs a.active {
    border-bottom-color: var(--accent);
    color: var(--ink);
    font-weight: 600;
  }

  .badge {
    min-width: 18px;
    padding: 0 5px;
    border-radius: 9px;
    background: var(--w-waiting-on-owner);
    color: #fff;
    font-size: 11.5px;
    font-weight: 700;
    text-align: center;
  }

  .page {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
  }

  .page.split {
    overflow: hidden;
  }

  .error {
    margin: 16px 28px 0;
    color: var(--danger);
  }

  .scrim {
    position: fixed;
    inset: 0;
    z-index: 20;
    background: rgb(10 15 30 / 0.28);
  }

  .drawer {
    position: fixed;
    top: 0;
    right: 0;
    bottom: 0;
    z-index: 21;
    width: min(760px, 100vw);
    overflow-y: auto;
    background: var(--paper);
    border-left: 1px solid var(--rule);
    box-shadow: -12px 0 40px rgb(10 15 30 / 0.18);
    animation: slide 0.16s ease-out;
  }

  @keyframes slide {
    from {
      transform: translateX(24px);
      opacity: 0.6;
    }
  }

  @media (max-width: 860px) {
    .head {
      padding: 12px 16px 0 56px;
    }
  }
</style>
