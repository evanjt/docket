/** How well a text answers what was typed: 0 for not at all, higher for a closer match. */
export function score(typed: string, text: string): number {
  const t = typed.trim().toLowerCase();
  const s = text.toLowerCase();
  if (!t) return 1;
  if (s === t) return 100;
  if (s.startsWith(t)) return 60;
  const at = s.indexOf(t);
  if (at >= 0) return 40 - Math.min(at, 30) / 10;
  const words = t.split(/\s+/);
  return words.every((w) => s.includes(w)) ? 20 : 0;
}

/** What the palette lists of an item: the board's node, or a row of the server's search. */
export interface Found {
  id: string;
  title: string;
  word: string;
}

/** The server's search over every item of the project, closed ones too, best first. */
export type Search = (typed: string, limit: number) => Promise<Found[]>;

/** An item's id: a key of one to three letters and a number. */
const ID = /^[A-Z]{1,3}\d+$/;

/** The board's items whose id or title answer what was typed, best first, open ones before closed. */
export function boardItems<T extends Found>(typed: string, nodes: Iterable<T>, limit = 8): T[] {
  const t = typed.trim();
  if (!t) return [];
  const scored: [number, T][] = [];
  for (const n of nodes) {
    const s = Math.max(score(t, n.id) * 1.5, score(t, n.title));
    if (s > 0) scored.push([s + (n.word === 'done' || n.word === 'dropped' ? 0 : 5), n]);
  }
  return scored.sort((a, b) => b[0] - a[0]).slice(0, limit).map(([, n]) => n);
}

/**
 * The items answering what was typed. The board holds the open items only, so an id it does not
 * hold, or words it matches nothing to, go to the server's search, whose answer for the id comes
 * first; the board's answer stands alone when the search fails.
 */
export async function findItems(typed: string, nodes: Iterable<Found>, limit: number, search: Search): Promise<Found[]> {
  const near = boardItems(typed, nodes, limit);
  const t = typed.trim();
  const id = t.toUpperCase();
  const missing = ID.test(id) ? !near.some((n) => n.id === id) : near.length === 0;
  if (!t || !missing) return near;
  let far: Found[];
  try {
    far = await search(t, limit);
  } catch {
    return near;
  }
  const exact = far.filter((f) => f.id === id);
  const out: Found[] = [];
  for (const f of [...exact, ...near, ...far]) if (!out.some((o) => o.id === f.id)) out.push(f);
  return out.slice(0, limit);
}
