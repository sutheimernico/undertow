import { expect, test } from 'vitest';
import type { Cell, Column, Delta } from '../engine/types';
import { answer, pair, turnover } from './diff';

const delta = (...rows: [number, Cell[]][]): Delta => ({
  plus: rows.filter(([w]) => w > 0).length,
  minus: rows.filter(([w]) => w < 0).length,
  rows,
});

test('a changed cell is neither a new nor a removed row', () => {
  const change = delta([-1, ['Nord', '10']], [1, ['Nord', '12']]);
  expect([...pair(change).values()]).toEqual([{ before: new Map([[1, '10']]), isNew: false }]);
  expect(turnover(change)).toEqual({ entered: [], left: [] });
});

test('one row leaves the ranking and another one moves up', () => {
  const change = delta([-1, ['0', 'Ahrens', '90']], [1, ['110', 'Janssen', '40']]);
  expect(turnover(change)).toEqual({ entered: [['110', 'Janssen', '40']], left: [['0', 'Ahrens', '90']] });
});

test('nothing is claimed from an incomplete sample', () => {
  expect(turnover({ ...delta([-1, ['0', 'Ahrens']]), minus: 41 })).toBeNull();
  expect(turnover(null)).toBeNull();
});

test('the answer names what happened to the result', () => {
  const columns = [{ name: 'region', type: 'TEXT' }, { name: 'anzahl', type: 'INT' }] as Column[];
  expect(answer(null, columns)).toBe('Das Ergebnis bleibt gleich.');
  expect(answer(delta([-1, ['Nord', '10']], [1, ['Nord', '12']]), columns)).toBe('Nord: 10 → 12');
  expect(answer(delta([-1, ['Nord', '10']], [1, ['Mond', '99']]), columns)).toBe('Neu: Mond. Raus: Nord');
  expect(answer({ ...delta([-1, ['Nord', '10']], [1, ['Nord', '12']]), plus: 5, minus: 5 }, columns)).toBe('Im Ergebnis: 5 Zeilen geändert.');
});
