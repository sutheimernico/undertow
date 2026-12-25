import { useEffect, useMemo, useState } from 'react';
import { WAVE_MS } from '../chart/Chart';
import type { Cell, Delta, Page } from '../engine/types';
import { cell, isId, isNumeric, plural } from '../format';
import type { State } from '../session';
import { lookup, pair, turnover } from './diff';

interface Shown {
  page: Page;
  delta: Delta | null;
  wave: number;
}

/** The view on show. New values appear when the wave on the chart arrives. */
export function ResultPane({ state }: { state: State }) {
  const { result, items, wave, pace } = state;
  const [shown, setShown] = useState<Shown | null>(null);
  const delta = items.at(-1)?.delta ?? null;

  useEffect(() => {
    if (!result) return setShown(null);
    const next = { page: result, delta, wave };
    const quick = pace === 'max' || matchMedia('(prefers-reduced-motion: reduce)').matches;
    const timer = setTimeout(() => setShown(next), quick ? 0 : WAVE_MS[pace]);
    // A view that was just built has nothing to wait for.
    if (wave === 0 || shown?.page.name !== result.name) setShown(next);
    return () => clearTimeout(timer);
    // `shown` only matters for the first page of a new view.
    // oxlint-disable-next-line react-hooks/exhaustive-deps
  }, [result, delta, wave, pace]);

  const changes = useMemo(() => pair(shown?.wave ? shown.delta : null), [shown]);
  if (!shown) {
    return (
      <section className="pane result" aria-label="Ergebnis">
        <div className="skeleton" aria-hidden="true" />
      </section>
    );
  }
  const { page } = shown;
  // Rows are named by their first text column, or the first column if there is none.
  const label = Math.max(0, page.columns.findIndex((c) => c.type === 'TEXT'));
  const names = (rows: Cell[][]) => rows.map((r) => r[label] ?? '–').join(', ');
  const news = turnover(shown.wave ? shown.delta : null);
  const short = news && news.entered.length <= 2 && news.left.length <= 2 ? news : null;
  return (
    <section className="pane result" aria-label="Ergebnis">
      <div className="pane-head">
        <h2>{page.name}</h2>
        <span className="total">
          {plural(page.total, 'Zeile', 'Zeilen')}
          {page.total > page.rows.length && `, die ersten ${page.rows.length} sind zu sehen`}
        </span>
        {short && short.entered.length + short.left.length > 0 && (
          <span className="turnover" data-testid="turnover">
            {short.entered.length > 0 && <>Neu: {names(short.entered)}</>}
            {short.entered.length > 0 && short.left.length > 0 && '. '}
            {short.left.length > 0 && <>Raus: {names(short.left)}</>}
          </span>
        )}
      </div>
      {page.rows.length === 0 ? (
        <p className="quiet">Das Ergebnis ist leer. Sobald eine Zeile passt, steht sie hier.</p>
      ) : (
        <div className="grid-scroll">
          <table className={page.columns.length > 3 ? 'grid cards' : 'grid'} data-testid="result">
            <thead>
              <tr>
                {page.columns.map((c, i) => (
                  <th key={i} className={isNumeric(c.type) && !isId(c.name) ? 'number' : ''}>
                    {c.name}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {page.rows.map((cells, r) => {
                const change = lookup(changes, cells);
                return (
                  <tr key={`${r}${change ? `:${shown.wave}` : ''}`} className={change?.isNew ? 'fresh' : ''}>
                    {page.columns.map((c, i) => {
                      const old = change?.before.get(i);
                      const number = isNumeric(c.type) && !isId(c.name);
                      return (
                        <td key={i} data-label={c.name} className={number ? 'number' : ''} data-changed={old === undefined ? undefined : true} title={old === undefined ? undefined : `vorher ${cell(old, c.type)}`}>
                          {old !== undefined && <s>{cell(old, c.type)}</s>}
                          {isId(c.name) ? (cells[i] ?? '–') : cell(cells[i] ?? null, c.type)}
                        </td>
                      );
                    })}
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      )}
    </section>
  );
}
