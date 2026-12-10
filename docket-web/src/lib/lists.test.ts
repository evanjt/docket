import { describe, expect, it } from 'vitest';
import { board } from './flow';
import { caption, countOf, listQuery, queueNodes, cutToWord, wordList } from './lists';
import type { Filter } from './filter';
import type { GraphNode } from './types';

describe('caption', () => {
  it('reads the rows shown against the total the server counts', () => {
    expect(caption(20, 3752)).toBe('20 of 3752');
  });

  it('is the bare count when everything is shown or the total is unknown', () => {
    expect(caption(12, 12)).toBe('12');
    expect(caption(12, null)).toBe('12');
  });
});

describe('countOf', () => {
  const status = { by_word: { done: 3752, dropped: 40, ready: 5 } };
  it('takes the total of a list from the status counts', () => {
    expect(countOf('done', status)).toBe(3752);
    expect(countOf('dropped', status)).toBe(40);
    expect(countOf('derived', status)).toBeNull();
    expect(countOf('done', undefined)).toBeNull();
  });
});

const none: Filter = { key: '', priority: '', complexity: '', release: '', under: '', area: '', state: '', word: '', sort: '', group: '' };

describe('listQuery', () => {
  it('sends every filter field, the sort and the page offset to a stored list', () => {
    const f = { ...none, key: 'B', area: 'speed', priority: 'high', sort: 'id', release: '2.0', under: 'A1', complexity: 'low' };
    expect(listQuery('done', f, 1)).toEqual({
      key: 'B', area: 'speed', priority: 'high', sort: 'id', release: '2.0', under: 'A1', complexity: 'low', n: 100, offset: 100,
    });
    expect(listQuery('waiting', none, 0)).toEqual({ n: 100, offset: 0 });
  });

  it('leaves the sort to the browser where the server has none', () => {
    expect(listQuery('done', { ...none, sort: 'word' }, 0).sort).toBeUndefined();
  });

  it('sends the area and release to next, which grows its page instead of offsetting', () => {
    const q = listQuery('next', { ...none, area: 'parity', release: '0.3.0' }, 0);
    expect(q).toMatchObject({ area: 'parity', release: '0.3.0' });
    expect(q).not.toHaveProperty('offset');
    expect(q.n).toBeLessThan(5000);
    expect(listQuery('next', none, 3).n).toBe(400);
  });

  it('never asks for 5000 rows', () => {
    for (const list of ['next', 'done', 'dropped', 'waiting', 'todo', 'wip', 'derived', 'questions']) {
      for (const f of [none, { ...none, key: 'B' }]) expect(listQuery(list, f, 0).n).toBeLessThan(5000);
    }
  });
});

describe('wordList', () => {
  it('sends a word to the list route that carries its reasons and priorities', () => {
    expect(wordList('under way')).toBeNull();
    expect(wordList('ready')).toBe('next');
    expect(wordList('blocked')).toBe('waiting');
    expect(wordList('waiting on owner')).toBe('todo');
    expect(wordList('parked')).toBeNull();
    expect(wordList('in progress')).toBe('wip');
    expect(wordList('to land')).toBe('wip');
    expect(wordList('job failed')).toBe('wip');
    expect(wordList('done')).toBe('done');
    expect(wordList('dropped')).toBe('dropped');
    expect(wordList('checking')).toBeNull();
  });
});

describe('queueNodes', () => {
  const node = (id: string, kind: GraphNode['kind'], word: string): GraphNode => ({
    id, rid: 0, key: id.replace(/\d+/, ''), kind, state: 'open', title: id, word,
  });

  it('counts a claimed ticket and leaves out a package whose tickets are open', () => {
    const b = board({
      project: 'o/p',
      nodes: [node('T1', 'work', 'in progress'), node('P1', 'package', 'under way'), node('A1', 'audit', 'under way'), node('ID1', 'idea', 'under way')],
      edges: [],
    });
    expect(queueNodes(b, 'in progress').map((n) => n.id)).toEqual(['T1']);
  });
});

describe('cutToWord', () => {
  const rows = [{ id: 'T1', word: 'in progress' }, { id: 'T2', word: 'to land' }, { id: 'T3', word: 'job failed' }];

  it('keeps the rows of the word on the claimed list, and every row on another list', () => {
    expect(cutToWord(rows, 'to land', 'wip').map((r) => r.id)).toEqual(['T2']);
    expect(cutToWord(rows, 'in progress', 'wip').map((r) => r.id)).toEqual(['T1']);
    expect(cutToWord(rows, 'ready', 'next')).toHaveLength(3);
    expect(cutToWord(rows, null, 'wip')).toHaveLength(3);
  });
});
