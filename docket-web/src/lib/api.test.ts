import { afterEach, describe, expect, it, vi } from 'vitest';
import { api, get } from './api';

function stub() {
  const fetch = vi.fn(async () => new Response(JSON.stringify({ rows: [1, 2] }), { status: 200 }));
  vi.stubGlobal('fetch', fetch);
  return fetch;
}

afterEach(() => vi.unstubAllGlobals());

describe('get', () => {
  it('shares one request between identical reads in flight', async () => {
    const fetch = stub();
    const [a, b] = await Promise.all([
      get('/todo', { project: 'o/p' }),
      get('/todo', { project: 'o/p' }),
    ]);
    expect(fetch).toHaveBeenCalledTimes(1);
    expect(a).toEqual({ rows: [1, 2] });
    expect(b).toEqual({ rows: [1, 2] });
  });

  it('does not share different requests', async () => {
    const fetch = stub();
    await Promise.all([get('/todo', { project: 'o/p' }), get('/todo', { project: 'o/q' })]);
    expect(fetch).toHaveBeenCalledTimes(2);
  });

  it('aborting one reader leaves the others their answer', async () => {
    const fetch = stub();
    const stop = new AbortController();
    const first = get('/todo', { project: 'o/p' }, stop.signal);
    const second = get('/todo', { project: 'o/p' }, undefined);
    stop.abort();
    await expect(first).rejects.toMatchObject({ name: 'AbortError' });
    await expect(second).resolves.toEqual({ rows: [1, 2] });
    expect(fetch).toHaveBeenCalledTimes(1);
  });

  it('fetches again once the earlier reads settled', async () => {
    const fetch = stub();
    await Promise.all([get('/todo', {}), get('/todo', {})]);
    await get('/todo', {});
    expect(fetch).toHaveBeenCalledTimes(2);
  });
});

describe('graph', () => {
  it('reads the open items for the board, every item only when closed ones are asked for', () => {
    expect(api.graph('o/p').key).toBe('/graph?project=o%2Fp&files=false&open=true');
    expect(api.graph('o/p', true).key).toBe('/graph?project=o%2Fp&files=false');
  });
});
