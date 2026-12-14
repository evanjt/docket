import { aborted, current } from './reads';
import type {
  Offers, Context, ProposalRow,
  Area, Count, Deps, Derived, EventRow, Move, MoveRow, Facts, Graph, LeadState, Machine, Problem, ProjectRow, ReleaseCounts, ReleaseRowOut, Row, Shown, Status, Summary, Whole, Whoami,
} from './types';

const KEY = 'docket.key';
/** The API's root: the dev server proxies /api to the server, a build is served by the server itself. */
export const BASE = import.meta.env.DEV ? '/api' : '';

export class Refused extends Error {
  constructor(public status: number, message: string) {
    super(message);
  }
}

export function storedKey(): string | null {
  try {
    return localStorage.getItem(KEY);
  } catch {
    return null;
  }
}

export function storeKey(key: string | null) {
  try {
    if (key) localStorage.setItem(KEY, key);
    else localStorage.removeItem(KEY);
  } catch {
    // A browser refusing storage keeps the key for this tab only.
  }
}

let key = storedKey();

export function setKey(k: string | null) {
  key = k;
  storeKey(k);
}

export function headers(): Record<string, string> {
  return key ? { Authorization: `Bearer ${key}` } : {};
}

/** The words of a refusal: `refused` on a 409, `error` on the rest. */
export function reason(status: number, text: string): string {
  try {
    const body = JSON.parse(text);
    if (typeof body?.refused === 'string') return body.refused;
    if (typeof body?.error === 'string') return body.error;
  } catch {
    // Not JSON: the text itself.
  }
  if (status === 401) return 'the server does not know this key';
  return text.trim() || `the server answered ${status}`;
}

async function answer<T>(resp: Response): Promise<T> {
  const text = await resp.text();
  if (!resp.ok) throw new Refused(resp.status, reason(resp.status, text));
  return JSON.parse(text) as T;
}

export function query(params: Record<string, string | number | undefined | null>): string {
  const q = new URLSearchParams();
  for (const [k, v] of Object.entries(params)) {
    if (v !== undefined && v !== null && v !== '') q.set(k, String(v));
  }
  const s = q.toString();
  return s ? `?${s}` : '';
}

/** The reads in flight by URL: the status and text of the response each will settle with. */
const flying = new Map<string, Promise<{ ok: boolean; status: number; text: string }>>();

function share(url: string) {
  let read = flying.get(url);
  if (!read) {
    read = (async () => {
      try {
        const resp = await fetch(url, { headers: headers() });
        return { ok: resp.ok, status: resp.status, text: await resp.text() };
      } catch {
        throw new Refused(0, 'the server could not be reached');
      }
    })();
    flying.set(url, read);
    const leave = () => {
      if (flying.get(url) === read) flying.delete(url);
    };
    read.then(leave, leave);
  }
  return read;
}

/** Rejects with an AbortError when `signal` aborts, leaving `read` to the other readers. */
function racing<T>(read: Promise<T>, signal: AbortSignal | undefined): Promise<T> {
  if (!signal) return read;
  return new Promise<T>((resolve, reject) => {
    const stop = () => reject(new DOMException('aborted', 'AbortError'));
    if (signal.aborted) return stop();
    signal.addEventListener('abort', stop, { once: true });
    read.then(resolve, reject).finally(() => signal.removeEventListener('abort', stop));
  });
}

/** A read; identical reads in flight share one request, each stopping on its own `signal`. */
export async function get<T>(
  path: string,
  params: Record<string, string | number | undefined | null> = {},
  signal: AbortSignal | undefined = current(),
): Promise<T> {
  const done = await racing(share(`${BASE}${path}${query(params)}`), signal);
  if (!done.ok) throw new Refused(done.status, reason(done.status, done.text));
  return JSON.parse(done.text) as T;
}

/** A write verb, `POST /do/{verb}`. */
export async function post<T = unknown>(verb: string, body: object): Promise<T> {
  let resp: Response;
  try {
    resp = await fetch(`${BASE}/do/${verb}`, {
      method: 'POST',
      headers: { ...headers(), 'Content-Type': 'application/json' },
      body: JSON.stringify(body),
    });
  } catch {
    throw new Refused(0, 'the server could not be reached');
  }
  return answer<T>(resp);
}

type Params = Record<string, string | undefined>;

/**
 * A read that has not started. `key` names the request (path and params), so a reader can tell two reads
 * of the same request apart from two of different ones without making either. Awaiting it makes the read.
 */
export class Ask<T> implements PromiseLike<T> {
  constructor(
    readonly key: string,
    private start: () => Promise<T>,
  ) {}

  run(): Promise<T> {
    return this.start();
  }

  then<A = T, B = never>(
    ok?: ((v: T) => A | PromiseLike<A>) | null,
    no?: ((e: unknown) => B | PromiseLike<B>) | null,
  ): Promise<A | B> {
    return this.run().then(ok, no);
  }

  catch<B = never>(no: (e: unknown) => B | PromiseLike<B>): Promise<T | B> {
    return this.run().catch(no);
  }

  /** The same request answering `fallback` when it fails. */
  or<U>(fallback: U): Ask<T | U> {
    return new Ask<T | U>(this.key, () => this.run().catch(() => fallback));
  }

  /** The same request answering `f` of its rows: the key is the request's, so `f` must be pure. */
  map<U>(f: (v: T) => U): Ask<U> {
    return new Ask(this.key, () => this.run().then(f));
  }
}

/** Reads of several requests as one: its key is theirs together. */
export function asks<T, U>(parts: Ask<T>[], join: (all: T[]) => U): Ask<U> {
  return new Ask(JSON.stringify(parts.map((p) => p.key)), () => Promise.all(parts.map((p) => p.run())).then(join));
}

const read = <T>(path: string, params: Record<string, string | number | undefined | null> = {}) =>
  new Ask<T>(`${path}${query(params)}`, () => get<T>(path, params));

const of = (project: string) => ({ project });

/** The most rows one page of a stored list carries. */
const PAGE = 1000;

/** Every row of a stored list matching a filter, a page at a time: the list routes page by default. */
export function all<T>(path: string, filter: object, sort: string, most = Infinity): Ask<T[]> {
  return new Ask(`${path} ${JSON.stringify(filter)} ${sort} ${most}`, () => pages<T>(path, filter, sort, most));
}

async function pages<T>(path: string, filter: object, sort: string, most: number): Promise<T[]> {
  const out: T[] = [];
  const signal = current();
  while (out.length < most) {
    const page = await get<T[]>(
      path,
      {
        filter: JSON.stringify(filter),
        sort,
        range: `[${out.length},${out.length + PAGE - 1}]`,
      },
      signal,
    );
    out.push(...page);
    if (page.length < PAGE) return out;
  }
  return out;
}

export const api = {
  whoami: () => read<Whoami>('/whoami'),
  projects: () => all<ProjectRow>('/projects', {}, '["slug","ASC"]'),
  counts: () => read<Count[]>('/counts'),
  status: (p: string) => read<Status>('/status', of(p)),
  releases: (p: string) => read<{ releases: ReleaseCounts[] }>('/metrics', { project: p, scope: 'releases' }).map((b) => b.releases),
  releaseRows: (p: string) => read<ReleaseRowOut[]>('/releases', { project: p, all: 'true' }),
  next: (p: string, n = 100, filter: Params = {}) => read<Row[]>('/next', { project: p, n, ...filter }),
  list: (route: string, p: string, n?: number, filter: Params = {}) => read<Row[]>(`/${route}`, { project: p, n, ...filter }),
  derived: (p: string, n?: number, filter: Params = {}) => read<Derived[]>('/derived', { project: p, n, ...filter }),
  search: (p: string, q: string, n = 200, filter: Params = {}) => read<Row[]>('/search', { project: p, q, n, state: 'any', ...filter }),
  show: (p: string, id: string) => read<Shown>(`/show/${encodeURIComponent(id)}`, of(p)),
  proposals: (p: string, view: 'open' | 'declined' | 'lodged', filter: Params = {}) =>
    read<ProposalRow[]>('/proposals', { project: p, declined: view === 'declined' ? 'true' : undefined, lodged: view === 'lodged' ? 'true' : undefined, ...filter }),
  context: (p: string, id: string) => read<Context>(`/context/${encodeURIComponent(id)}`, of(p)),
  offers: (p: string, id: string) => read<Offers>(`/offers/${encodeURIComponent(id)}`, of(p)),
  log: (p: string, id: string) => read<EventRow[]>(`/log/${encodeURIComponent(id)}`, of(p)),
  deps: (p: string, id: string) => read<Deps>(`/deps/${encodeURIComponent(id)}`, of(p)),
  summary: (p: string) => read<Summary>('/summary', of(p)),
  check: (p: string) => read<Problem[]>('/check', of(p)),
  /** The board: the open items and the edges between them, every item with `closed`. A closed item is
   * otherwise read where it is shown. */
  graph: (p: string, closed = false) => read<Graph>('/graph', { project: p, files: 'false', open: closed ? null : 'true' }),
  whole: (p: string, days: number) => read<Whole>('/metrics', { project: p, scope: 'project', days: String(days) }),
  areas: (p: string) => read<Area[]>('/areas', of(p)),
  facts: (p: string) => read<Facts>('/facts', of(p)),
  machines: () => read<{ machines: Machine[] }>('/machines').map((m) => m.machines),
  lead: (p: string) => read<LeadState>('/lead', of(p)),
  events: (p: string, n: number, kinds?: string[]) =>
    read<EventRow[]>('/events', {
      filter: JSON.stringify(kinds ? { project: p, kind: kinds } : { project: p }),
      sort: '["seq","DESC"]',
      range: `[0,${Math.max(n, 1) - 1}]`,
    }),
  /** The newest `groups` minutes of a project's moves, each verb with the ids it moved. */
  moveGroups: (p: string, groups: number, kinds: string[]) =>
    read<Move[]>('/moves', { project: p, kinds: kinds.join(','), groups: String(groups) }),
  /** A project's moves newest first, each with its item's id, title and word. */
  moves: (p: string, n: number, kinds?: string[]) =>
    read<MoveRow[]>('/moves', { project: p, n: String(n), ...(kinds ? { kinds: kinds.join(',') } : {}) }),
  /** A project's events of some kinds at or after a stamp, newest first, `most` at the outside. */
  since: (p: string, at: string, kinds: string[], most: number) =>
    all<EventRow>('/events', { project: p, kind: kinds, at_gte: at }, '["seq","DESC"]', most),
};
