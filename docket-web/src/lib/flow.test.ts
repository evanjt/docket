import { describe, expect, it } from 'vitest';
import { ASIDE, FLOW, MEANING, board, byId, knownId, planCount, planWord, plans, tally, wordVar } from './flow';
import type { Graph, GraphNode, Progress } from './types';

/** Progress as the server serves it, with `dropped` of the `total` not counted. */
const served = (done: number, total: number, live: number, dropped = 0): Progress => ({ done, dropped, total, counted: total - dropped, remaining: total - dropped - done, live });

const node = (id: string, kind: GraphNode['kind'], word: string, rid = 0): GraphNode => ({
  id, rid, key: id.replace(/\d+/, ''), kind, state: word === 'done' ? 'done' : 'open', title: id, word,
});

const GRAPH: Graph = {
  project: 'o/p',
  nodes: [
    { ...node('A1', 'audit', 'under way', 1), progress: served(1, 2, 1), due: false },
    { ...node('A2', 'audit', 'ready', 2), progress: served(1, 1, 0), due: true },
    node('T1', 'work', 'done', 3),
    node('T2', 'work', 'under way', 4),
    node('T3', 'work', 'done', 5),
  ],
  edges: [
    { from: 'T1', kind: 'parent', to: 'A1' },
    { from: 'T2', kind: 'parent', to: 'A1' },
    { from: 'T3', kind: 'parent', to: 'A2' },
    { from: 'T3', kind: 'origin', to: 'T1' },
    { from: 'T2', kind: 'related', to: 'T3' },
    { from: 'T1', kind: 'cites', to: 'src/a.rs' },
  ],
};

describe('board', () => {
  const b = board(GRAPH);

  it('reads parent edges from the plan', () => {
    expect(b.children.get('A1')).toEqual(['T1', 'T2']);
    expect(b.parents.get('T3')).toEqual(['A2']);
  });

  it('reads origin edges both ways and leaves them out of the children', () => {
    expect(b.origins.get('T3')).toEqual(['T1']);
    expect(b.spawned.get('T1')).toEqual(['T3']);
    expect(b.children.get('T1')).toBeUndefined();
  });

  it('reads related both ways', () => {
    expect(b.related.get('T3')).toEqual(['T2']);
    expect(b.related.get('T2')).toEqual(['T3']);
  });

  it('reads what an item holds from the served progress', () => {
    expect(tally(b, 'A1')).toEqual({ done: 1, total: 2, live: 1 });
    expect(tally(b, 'T1')).toEqual({ done: 0, total: 0, live: 0 });
    expect(tally(board({ project: 'p', nodes: [{ ...node('A4', 'audit', 'under way', 4), progress: served(1, 3, 0, 1) }], edges: [] }), 'A4')).toEqual({ done: 1, total: 2, live: 0 });
  });

  it('lists a plan the server holds due first', () => {
    const rows = plans(b, 'audit');
    expect(rows.map((r) => [r.node.id, r.due])).toEqual([
      ['A2', true],
      ['A1', false],
    ]);
  });

  it('finds an item by the rid its events name', () => {
    expect(b.byRid.get(4)?.id).toBe('T2');
  });
});

describe('plans', () => {
  // A1 holds T1 and plan A2, both done; A2 holds T3, still open. The server counts all three.
  const deep: Graph = {
    project: 'o/p',
    nodes: [
      { ...node('A1', 'audit', 'under way', 1), progress: served(2, 3, 0), due: false },
      node('T1', 'work', 'done', 2),
      node('A2', 'audit', 'done', 3),
      node('T3', 'work', 'ready', 4),
    ],
    edges: [
      { from: 'T1', kind: 'parent', to: 'A1' },
      { from: 'A2', kind: 'parent', to: 'A1' },
      { from: 'T3', kind: 'parent', to: 'A2' },
    ],
  };

  it('reads the progress and due of a plan as the server serves them', () => {
    const [row] = plans(board(deep), 'audit');
    expect(row.tally).toEqual({ done: 2, total: 3, live: 0 });
    expect(row.due).toBe(false);
  });
});

describe('planWord', () => {
  it('draws a plan with open tickets as its tally, with no word beside it', () => {
    const b = board(GRAPH);
    const a1 = b.nodes.get('A1')!;
    expect(a1.word).toBe('under way');
    expect(planWord({ node: a1, tally: tally(b, 'A1'), due: false })).toBeNull();
  });

  it('keeps the badge of a plan due for its audit and the word of a held plan', () => {
    const held = { ...node('A3', 'audit', 'blocked', 7), progress: served(0, 0, 0) };
    expect(planWord({ node: held, tally: { done: 0, total: 0, live: 0 }, due: false })).toBe('blocked');
    const due = { ...node('A2', 'audit', 'audit due', 2), progress: served(1, 1, 0) };
    expect(planWord({ node: due, tally: due.progress, due: true })).toBe('audit due');
  });
});

describe('wordVar', () => {
  it('names the colour of a word with spaces as one custom property', () => {
    expect(wordVar('waiting on owner')).toBe('var(--w-waiting-on-owner)');
    expect(wordVar('ready')).toBe('var(--w-ready)');
  });
});

describe('byId', () => {
  it('orders by key, then by number', () => {
    expect(['T10', 'B2', 'T9'].sort(byId)).toEqual(['B2', 'T9', 'T10']);
  });
});

describe('FLOW', () => {
  it('holds to land after in progress, and job failed beside it', () => {
    expect([...FLOW]).toEqual(['ready', 'in progress', 'to land']);
    expect([...ASIDE]).toContain('job failed');
    expect(MEANING['to land']).toBeTruthy();
    expect(MEANING['job failed']).toBeTruthy();
  });

  it('holds item words only, with no plan word', () => {
    expect([...FLOW]).not.toContain('under way');
    expect([...FLOW]).not.toContain('audit due');
  });
});

describe('planCount', () => {
  it('counts plans under way and plans due apart from ready ones', () => {
    expect(planCount(board(GRAPH))).toEqual({ open: 1, auditDue: 0 });
  });
});

describe('knownId', () => {
  const b = board({ project: 'o/p', nodes: [node('T3', 'work', 'ready')], edges: [] });

  it('knows an id the board holds', () => {
    expect(knownId('T3', b, [])).toBe(true);
  });

  it('knows an id of a key the project carries, which the board leaves out once closed', () => {
    expect(knownId('T9', b, ['A', 'T'])).toBe(true);
  });

  it('leaves a word of capitals and digits of no key unlinked', () => {
    expect(knownId('UTF8', b, ['A', 'T'])).toBe(false);
    expect(knownId('T9', undefined, [])).toBe(false);
  });
});

describe('plans held by a proposal', () => {
  it('leaves out a plan the owner has not lodged or has shelved', () => {
    const held: Graph = {
      project: 'o/p',
      nodes: [
        { ...node('A1', 'audit', 'under way', 1), progress: served(0, 1, 0) },
        { ...node('A2', 'audit', 'proposed', 2), progress: served(0, 1, 0) },
        { ...node('A3', 'audit', 'shelved', 3), progress: served(0, 1, 0) },
      ],
      edges: [],
    };
    expect(plans(board(held), 'audit').map((r) => r.node.id)).toEqual(['A1']);
  });
});
