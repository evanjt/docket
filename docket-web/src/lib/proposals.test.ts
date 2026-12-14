import { describe, expect, it } from 'vitest';
import { byArea, driftCount, countsText, STAGES, stageWord } from './proposals';
import type { ProposalRow } from './types';

const row = (id: string, area: string | null, over: Partial<ProposalRow> = {}): ProposalRow => ({
  id, title: id, state: 'open', stage: 'drafted', shelved_until: null, lodged_at: null, counts: [],
  explored: { open: 0, closed: 0 }, anchor: null, value: null, reason: null, opened_at: '2026-01-01', tree: [], area, release: null, ...over,
});

describe('byArea', () => {
  it('groups rows under their area in the server order, the unplaced last', () => {
    const groups = byArea([row('A1', 'Alpha'), row('A2', null), row('A3', 'Alpha'), row('A4', 'Beta')]);
    expect(groups.map((g) => [g.area, g.rows.map((r) => r.id)])).toEqual([
      ['Alpha', ['A1', 'A3']],
      ['Beta', ['A4']],
      ['No area', ['A2']],
    ]);
  });
});

describe('driftCount', () => {
  it('sums the drift an anchor found, none without an anchor', () => {
    expect(driftCount(null)).toBe(0);
    expect(driftCount({ repo: '.', sha: 'abc', at: 'x', drift: {} })).toBe(0);
    expect(driftCount({ repo: '.', sha: 'abc', at: 'x', drift: { moved: 2, gone: 1 } })).toBe(3);
  });
});

describe('countsText', () => {
  it('reads the counts as "2 T, 1 Q"', () => {
    expect(countsText([{ key: 'T', n: 2 }, { key: 'Q', n: 1 }])).toBe('2 T, 1 Q');
    expect(countsText([])).toBe('nothing under it');
  });
});

describe('stages', () => {
  it('lists the stages the server filters on and words each', () => {
    expect(STAGES).toEqual(['sketch', 'drafted', 'exploring', 'explored', 'shelved']);
    expect(stageWord('shelved')).toBeTruthy();
  });
});
