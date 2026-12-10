import { beforeEach, describe, expect, it, vi } from 'vitest';

const calls: string[] = [];
let whoami: () => Promise<unknown>;
let projects: () => Promise<unknown[]>;

vi.mock('./api', () => {
  class Refused extends Error {
    constructor(public status: number, message = 'refused') {
      super(message);
    }
  }
  return {
    Refused,
    setKey: vi.fn(),
    storedKey: () => null,
    post: vi.fn(),
    api: {
      whoami: () => {
        calls.push('whoami');
        return whoami();
      },
      projects: () => {
        calls.push('projects');
        return projects();
      },
    },
  };
});
vi.mock('./live.svelte', () => ({ refresh: vi.fn() }));

import { Refused } from './api';
import { session, signIn } from './session.svelte';

describe('signIn', () => {
  beforeEach(() => {
    calls.length = 0;
    session.key = null;
    session.me = null;
    session.projects = [];
  });

  it('requests the project list before the identity read answers', async () => {
    let release!: (v: unknown) => void;
    whoami = () => new Promise((r) => (release = r));
    projects = async () => [];
    const done = signIn('k');
    await Promise.resolve();
    expect(calls).toEqual(['whoami', 'projects']);
    release({ name: 'x' });
    expect(await done).toBe(true);
    expect(session.key).toBe('k');
  });

  it('clears the key when the identity read is refused with 401', async () => {
    whoami = async () => {
      throw new Refused(401, "unknown key");
    };
    projects = async () => [];
    expect(await signIn('k')).toBe(false);
    expect(session.key).toBeNull();
  });
});
