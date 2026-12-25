import type { Cell, Column, Delta } from '../engine/types';
import { cell, plural } from '../format';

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

/** Rows that entered or left a result without a counterpart on the other side. Null if the sample is incomplete. */
export function turnover(delta: Delta | null): { entered: Cell[][]; left: Cell[][] } | null {
  if (!delta || delta.plus + delta.minus > delta.rows.length) return null;
  const changes = pair(delta);
  const entered = delta.rows.flatMap(([w, cells]) => (w > 0 && lookup(changes, cells)?.isNew ? [cells] : []));
  const swapped: Delta = { ...delta, rows: delta.rows.map(([w, cells]) => [-w, cells]) };
  const gone = pair(swapped);
  const left = swapped.rows.flatMap(([w, cells]) => (w > 0 && lookup(gone, cells)?.isNew ? [cells] : []));
  return { entered, left };
}

/** What the last change did to the result, in one line. For screens where the result itself is out of sight. */
export function answer(delta: Delta | null, columns: Column[]): string {
  if (!delta) return 'Das Ergebnis bleibt gleich.';
  const label = Math.max(0, columns.findIndex((c) => c.type === 'TEXT'));
  const names = (rows: Cell[][]) => rows.map((r) => r[label] ?? '–').join(', ');
  const moved = turnover(delta);
  if (moved && moved.entered.length + moved.left.length > 0 && moved.entered.length <= 2 && moved.left.length <= 2) {
    return [moved.entered.length > 0 && `Neu: ${names(moved.entered)}`, moved.left.length > 0 && `Raus: ${names(moved.left)}`].filter(Boolean).join('. ');
  }
  const added = delta.rows.filter(([w]) => w > 0);
  const row = added[0]?.[1];
  const first = moved && added.length === 1 && row ? [...(lookup(pair(delta), row)?.before ?? [])][0] : undefined;
  if (row && first) {
    const [k, old] = first;
    const type = columns[k]?.type ?? 'TEXT';
    return `${row[label] ?? '–'}: ${cell(old, type)} → ${cell(row[k] ?? null, type)}`;
  }
  return `Im Ergebnis: ${plural(Math.max(delta.plus, delta.minus), 'Zeile', 'Zeilen')} geändert.`;
}
