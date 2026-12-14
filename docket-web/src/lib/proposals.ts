import type { AnchorBrief, ProposalRow } from './types';

/** The stages `/proposals` filters on, in the order a proposal reaches them. */
export const STAGES = ['sketch', 'drafted', 'exploring', 'explored', 'shelved'] as const;

const STAGE_WORDS: Record<string, string> = {
  sketch: 'a title and a body, nothing under it yet',
  drafted: 'items filed under it, none explored',
  exploring: 'an investigation under it is open',
  explored: 'its investigations are closed',
  shelved: 'out of the review until a date or a condition',
};

/** What a stage means, in a phrase. */
export function stageWord(stage: string): string {
  return STAGE_WORDS[stage] ?? stage;
}

/** The area a row without one is listed under. */
export const NO_AREA = 'No area';

/** The rows grouped by area in the server's order, those with no area last. */
export function byArea(rows: ProposalRow[]): { area: string; rows: ProposalRow[] }[] {
  const groups: { area: string; rows: ProposalRow[] }[] = [];
  for (const r of rows) {
    const area = r.area ?? NO_AREA;
    const g = groups.find((x) => x.area === area);
    if (g) g.rows.push(r);
    else groups.push({ area, rows: [r] });
  }
  return groups.sort((a, z) => Number(a.area === NO_AREA) - Number(z.area === NO_AREA));
}

/** The citations the last check found changed, over every kind of drift. */
export function driftCount(anchor: AnchorBrief | null): number {
  return Object.values(anchor?.drift ?? {}).reduce((a, n) => a + n, 0);
}

/** What is under a proposal, as "2 T, 1 Q". */
export function countsText(counts: { key: string; n: number }[]): string {
  return counts.length ? counts.map((c) => `${c.n} ${c.key}`).join(', ') : 'nothing under it';
}
