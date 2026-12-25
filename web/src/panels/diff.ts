import type { Cell, Delta } from '../engine/types';

export interface Change {
  /** Old values by column; empty for a row that is new. */
  before: Map<number, Cell>;
  isNew: boolean;
}

const key = (cells: Cell[]) => JSON.stringify(cells);

/**
 * Pairs removed with added rows of a result, so that "−(Nord, 10) +(Nord, 12)" reads as one changed cell. Rows pair up
 * if they share more than half of their cells or the first one.
 */
export function pair(delta: Delta | null): Map<string, Change> {
  const out = new Map<string, Change>();
  if (!delta) return out;
  const gone = delta.rows.flatMap(([w, cells]) => (w < 0 ? [cells] : []));
  for (const [w, cells] of delta.rows) {
    if (w <= 0) continue;
    let best = -1;
    let score = 0;
    gone.forEach((old, i) => {
      const equal = old.filter((c, k) => c === cells[k]).length + (old[0] === cells[0] ? cells.length : 0);
      if (equal > score) [best, score] = [i, equal];
    });
    const old = score * 2 > cells.length ? gone.splice(best, 1)[0] : undefined;
    const before = new Map(old ? cells.flatMap((c, k): [number, Cell][] => (old[k] === c ? [] : [[k, old[k] ?? null]])) : []);
    out.set(key(cells), { before, isNew: !old });
  }
  return out;
}

export const lookup = (changes: Map<string, Change>, cells: Cell[]) => changes.get(key(cells));
