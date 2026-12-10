import type { Board } from './flow';
import type { Filter } from './filter';
import type { GraphNode, Kind, Status } from './types';

/** The rows one page of a list carries. */
export const STEP = 100;

/** The rows read of a list that is bounded by the open items and filtered in the browser. */
const OPEN_READ = 1000;

/** The lists whose routes filter on every field, sort and page by offset. */
const PAGED = ['done', 'dropped', 'waiting'];

/** The sorts the stored list routes apply; the others are left to the browser. */
const SERVER_SORTS = ['id', 'priority', 'updated', 'opened'];

/** Whether a list is read a page at a time by offset, its filter and sort applied by the server. */
export function pagedByOffset(list: string): boolean {
  return PAGED.includes(list);
}

/** Whether the server has cut the rows to the sort, which the browser then leaves in the order given. */
export function sortedByServer(list: string, sort: string): boolean {
  return pagedByOffset(list) && (!sort || SERVER_SORTS.includes(sort));
}

const set = (v: string) => v || undefined;

/**
 * The query one page of a list is read with. `next` takes every filter field and grows its `n`
 * with the page; done, dropped and waiting take every field and the sort and read the page at
 * `offset`; the other lists are bounded by the open items, read whole and filtered in the browser.
 */
export function listQuery(list: string, f: Filter, page: number): Record<string, string | number | undefined> {
  if (list === 'next') {
    return {
      key: set(f.key), priority: set(f.priority), complexity: set(f.complexity), under: set(f.under), area: set(f.area), release: set(f.release),
      n: Math.max(2 * STEP, STEP * (page + 1)),
    };
  }
  if (pagedByOffset(list)) {
    return {
      key: set(f.key), priority: set(f.priority), complexity: set(f.complexity), under: set(f.under), area: set(f.area), release: set(f.release),
      sort: SERVER_SORTS.includes(f.sort) ? f.sort : undefined,
      n: STEP,
      offset: STEP * page,
    };
  }
  return { release: set(f.release), under: set(f.under), n: OPEN_READ };
}

/** The total a list holds, where the status counts it; null where they do not. */
export function countOf(list: string, status?: Pick<Status, 'by_word'>): number | null {
  if (list !== 'done' && list !== 'dropped') return null;
  return status?.by_word[list] ?? null;
}

/** "N of M" when the rows shown are a cut of a known total, "N, more" when a page came back full, else the bare count. */
export function caption(shown: number, total: number | null, more = false): string {
  if (total !== null && total > shown) return `${shown} of ${total}`;
  return more ? `${shown}, more` : `${shown}`;
}

const WORD_LISTS: Record<string, string> = {
  'in progress': 'wip',
  'to land': 'wip',
  'job failed': 'wip',
  ready: 'next',
  blocked: 'waiting',
  'waiting on owner': 'todo',
  done: 'done',
  dropped: 'dropped',
};

/** The list route whose rows carry the reasons and priorities of one word; null where no list covers it. */
export function wordList(word: string): string | null {
  return WORD_LISTS[word] ?? null;
}

/** The rows of one word on a list route that holds several words, as the claimed list does; every row elsewhere. */
export function cutToWord<T extends { word: string }>(rows: T[], word: string | null, route: string | null): T[] {
  return word && route === 'wip' ? rows.filter((r) => r.word === word) : rows;
}

const GROUPING_KINDS: Kind[] = ['audit', 'story', 'package', 'idea'];

/** The graph nodes of one word that are queue items: plans and packages are shown on the Plans page. */
export function queueNodes(b: Board, word: string): GraphNode[] {
  return [...b.nodes.values()].filter((n) => n.word === word && !GROUPING_KINDS.includes(n.kind));
}
