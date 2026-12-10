import { getContext, setContext } from 'svelte';
import type { Board } from './flow';
import type { Area, ProjectRow } from './types';

export interface ProjectContext {
  readonly slug: string;
  readonly row: ProjectRow | undefined;
  readonly board: Board | undefined;
  /** The releases in the order they ship, the current first; empty when the project sets none. */
  readonly releases: string[];
  /** The project's areas in position order; empty until read. */
  readonly areas: Area[];
  /** The priority tiers, most urgent first, and the complexity levels, highest first, as the server lists them; empty until read. */
  readonly priorities: string[];
  readonly levels: string[];
  /** The keys the project's items carry, closed ones too, as `/status` counts them; empty until read. */
  readonly keys: string[];
  /** The current page with an item open beside it. */
  item: (id: string) => string;
}

const KEY = Symbol('project');

export function provide(ctx: ProjectContext) {
  setContext(KEY, ctx);
}

export function project(): ProjectContext {
  return getContext<ProjectContext>(KEY);
}
