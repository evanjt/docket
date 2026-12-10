import { describe, expect, it } from 'vitest';
import { boardItems, findItems, score, type Found } from './palette';
import type { GraphNode } from './types';

const n = (id: string, title: string, word = 'ready'): GraphNode => ({
  id, title, word, key: 'T', kind: 'work', state: 'open',
});

describe('score', () => {
  it('ranks an exact match over a prefix over a substring over scattered words', () => {
    const s = [score('t5', 'T5'), score('t5', 'T56'), score('web', 'a web client'), score('client web', 'web page client')];
    expect(s[0]).toBeGreaterThan(s[1]);
    expect(s[1]).toBeGreaterThan(s[2]);
    expect(s[2]).toBeGreaterThan(s[3]);
    expect(s[3]).toBeGreaterThan(0);
  });

  it('finds nothing in an unrelated text', () => {
    expect(score('zebra', 'web client')).toBe(0);
  });
});

describe('boardItems', () => {
  const nodes = [n('T5', 'Search the bodies', 'done'), n('T56', 'TUI follows the simple model'), n('A8', 'Web client')];

  it('puts the id typed first', () => {
    expect(boardItems('t5', nodes).map((x) => x.id)).toEqual(['T5', 'T56']);
  });

  it('matches titles', () => {
    expect(boardItems('client', nodes).map((x) => x.id)).toEqual(['A8']);
  });

  it('answers nothing to nothing', () => {
    expect(boardItems(' ', nodes)).toEqual([]);
  });
});

describe('findItems', () => {
  const nodes = [n('T56', 'Kite lines'), n('A8', 'Kite festival')];
  const asked: string[] = [];
  const search = async (q: string): Promise<Found[]> => {
    asked.push(q);
    return q.toUpperCase() === 'T5' ? [{ id: 'T5', title: 'Glue the spars', word: 'done' }] : [];
  };

  it('hands an id the board does not hold to the server, and puts it first', async () => {
    asked.length = 0;
    expect((await findItems('t5', nodes, 8, search)).map((x) => x.id)).toEqual(['T5', 'T56']);
    expect(asked).toEqual(['t5']);
  });

  it('hands words the board does not match to the server', async () => {
    asked.length = 0;
    expect(await findItems('spars', nodes, 8, search)).toEqual([]);
    expect(asked).toEqual(['spars']);
  });

  it('answers from the board alone when it holds the match', async () => {
    asked.length = 0;
    expect((await findItems('kite', nodes, 8, search)).map((x) => x.id)).toEqual(['T56', 'A8']);
    expect((await findItems('T56', nodes, 8, search)).map((x) => x.id)).toEqual(['T56']);
    expect(asked).toEqual([]);
  });

  it('keeps the board answer when the server read fails', async () => {
    const failing = async (): Promise<Found[]> => {
      throw new Error('offline');
    };
    expect((await findItems('t5', nodes, 8, failing)).map((x) => x.id)).toEqual(['T56']);
  });
});
