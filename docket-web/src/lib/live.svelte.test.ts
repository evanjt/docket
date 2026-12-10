import { flushSync } from 'svelte';
import { describe, expect, it } from 'vitest';
import { Ask } from './api';
import { live, resource } from './live.svelte';

describe('resource', () => {
  it('reads again only when its key or its version moves', () => {
    const cleanup = $effect.root(() => {
      let reads = 0;
      let route = $state({ slug: 'a' });
      const r = resource(() => new Ask(`/x?p=${route.slug}`, async () => ++reads));
      flushSync();
      expect(reads).toBe(1);

      route = { slug: 'a' };
      flushSync();
      expect(reads).toBe(1);

      route = { slug: 'b' };
      flushSync();
      expect(reads).toBe(2);

      live.version++;
      flushSync();
      expect(reads).toBe(3);
      void r;
    });
    cleanup();
  });
});
