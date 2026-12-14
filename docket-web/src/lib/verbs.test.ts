import { describe, expect, it } from 'vitest';
import { WORDING, editRequest, filled, lodgeRequest, moveRequest, releaseActions, releaseRequest, shelveRequest, verbs, wording } from './verbs';
import type { Offers } from './types';

const offers = (over: Partial<Offers>): Offers => ({
  id: 'T1', verbs: [], priorities: ['critical', 'high', 'normal', 'low'], levels: ['high', 'medium', 'low'], ...over,
});

describe('verbs', () => {
  it('offers what the server names, in its order, and nothing before it answers', () => {
    const o = offers({
      verbs: [
        { verb: 'start', needs: [] },
        { verb: 'ask', needs: ['note'], branch: 'audit/t1-1' },
        { verb: 'drop', needs: ['why'], branch: 'audit/t1-1' },
      ],
    });
    expect(verbs(o).map((v) => v.verb)).toEqual(['start', 'ask', 'drop']);
    expect(verbs(o)[1].branch).toBe('audit/t1-1');
    expect(verbs(undefined)).toEqual([]);
  });

  it('leaves out a verb this page has no form for', () => {
    expect(verbs(offers({ verbs: [{ verb: 'kill', needs: [] }, { verb: 'reply', needs: ['note'] }] })).map((v) => v.verb)).toEqual(['reply']);
  });
});

describe('filled', () => {
  it('holds a verb back until its needs are written', () => {
    const drop = { verb: 'drop', needs: ['why'] };
    expect(filled(drop, '')).toBe(false);
    expect(filled(drop, '  ')).toBe(false);
    expect(filled(drop, 'replaced')).toBe(true);
  });

  it('lets a verb with no needs go with an empty form', () => {
    expect(filled({ verb: 'release', needs: [] }, '')).toBe(true);
  });
});

describe('editRequest', () => {
  const opened = { title: 'Old', body: 'first', updated_at: 'u1' };
  const common = { project: 'o/p', branch: null };

  it('sends no body on a title-only edit after the item changed under the form', () => {
    expect(editRequest(opened, 'New', 'first', 'T1', common)).toEqual({
      ...common, id: 'T1', set: [{ field: 'title', value: 'New' }], body: null, expect_updated_at: null,
    });
  });

  it('sends the edited body with the stamp the form opened on', () => {
    expect(editRequest(opened, 'Old', 'second', 'T1', common)).toEqual({
      ...common, id: 'T1', set: [], body: 'second', expect_updated_at: 'u1',
    });
  });

  it('sends nothing when nothing changed', () => {
    expect(editRequest(opened, 'Old', 'first', 'T1', common)).toBeNull();
  });
});

describe('moveRequest', () => {
  const common = { project: 'o/p', branch: null };
  it('is the edit verb naming the release, with no field set and nothing carried', () => {
    expect(moveRequest('T1', '1.1', common)).toEqual({ ...common, id: 'T1', release: '1.1', set: [], carry: false });
  });
});

describe('releaseRequest', () => {
  const common = { project: 'o/p', branch: null };
  it('names the release and carries only what the action reads', () => {
    expect(releaseRequest('rename', '1.1.0', { to: '1.2.0' }, common)).toEqual({ ...common, action: 'rename', name: '1.1.0', rename: '1.2.0' });
    expect(releaseRequest('merge', '1.1.0', { to: '1.2.0' }, common)).toEqual({ ...common, action: 'merge', name: '1.1.0', to: '1.2.0' });
    expect(releaseRequest('rm', '1.1.0', { to: 'x' }, common)).toEqual({ ...common, action: 'rm', name: '1.1.0' });
    expect(releaseRequest('add', '2.0.0', { targetDate: '2027-01-01' }, common)).toEqual({ ...common, action: 'add', name: '2.0.0', target_date: '2027-01-01' });
  });
});

describe('releaseActions', () => {
  it('offers remove only for an empty release and ship only for one with nothing open', () => {
    expect(releaseActions({ open: 0, closed: 0 })).toEqual({ rm: true, ship: true });
    expect(releaseActions({ open: 0, closed: 3 })).toEqual({ rm: false, ship: true });
    expect(releaseActions({ open: 2, closed: 3 })).toEqual({ rm: false, ship: false });
  });
});

/** Every verb `docket-core/src/offers.rs` can offer. */
const SERVER_OFFERS = [
  'answer', 'reply', 'start', 'lodge', 'explore', 'unshelve', 'shelve', 'resume', 'close', 'release', 'ask', 'wait', 'drop', 'reopen',
];

describe('wording', () => {
  it('labels every verb the server offers', () => {
    for (const v of SERVER_OFFERS) expect(WORDING[v as keyof typeof WORDING]?.label, v).toBeTruthy();
    expect(verbs(offers({ verbs: SERVER_OFFERS.map((verb) => ({ verb, needs: [] })) })).map((o) => o.verb)).toEqual(SERVER_OFFERS);
  });

  it('calls dropping a proposal declining it', () => {
    expect(wording('drop', true).label).toBe('Decline');
    expect(wording('drop', false).label).toBe('Drop');
    expect(wording('lodge', true).label).toBe('Lodge');
  });
});

describe('lodgeRequest', () => {
  const common = { project: 'o/p', branch: null };
  it('names the release, and none when the current one is wanted', () => {
    expect(lodgeRequest('A1', '1.1.0', common)).toEqual({ ...common, id: 'A1', release: '1.1.0' });
    expect(lodgeRequest('A1', '', common)).toEqual({ ...common, id: 'A1', release: null });
  });
});

describe('shelveRequest', () => {
  const common = { project: 'o/p', branch: null };
  it('carries the date or condition and an optional note', () => {
    expect(shelveRequest('A1', ' after the freeze ', ' ', common)).toEqual({ ...common, id: 'A1', until: 'after the freeze', note: null });
    expect(shelveRequest('A1', '2027-02-01', 'later', common)).toEqual({ ...common, id: 'A1', until: '2027-02-01', note: 'later' });
  });
});
