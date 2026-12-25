import { useEffect, useMemo, useState } from 'react';
import { WAVE_MS } from '../chart/Chart';
import type { Delta, Page } from '../engine/types';
import { cell, isId, isNumeric, plural } from '../format';
import type { State } from '../session';
import { lookup, pair } from './diff';

interface Shown {
  page: Page;
  delta: Delta | null;
  wave: number;
}

/** The view on show. New values appear when the wave on the chart arrives. */
export function ResultPane({ state }: { state: State }) {
  const { result, items, wave, running } = state;
  const [shown, setShown] = useState<Shown | null>(null);
  const delta = items.at(-1)?.delta ?? null;

  useEffect(() => {
    if (!result) return setShown(null);
    const next = { page: result, delta, wave };
    const quick = running === 'max' || matchMedia('(prefers-reduced-motion: reduce)').matches;
    const timer = setTimeout(() => setShown(next), quick ? 0 : WAVE_MS[running ?? 'manual']);
    // A view that was just built has nothing to wait for.
    if (wave === 0 || shown?.page.name !== result.name) setShown(next);
    return () => clearTimeout(timer);
    // `shown` only matters for the first page of a new view.
    // oxlint-disable-next-line react-hooks/exhaustive-deps
  }, [result, delta, wave, running]);

  const changes = useMemo(() => pair(shown?.wave ? shown.delta : null), [shown]);
  if (!shown) {
    return (
      <section className="pane result" aria-label="Ergebnis">
        <div className="skeleton" aria-hidden="true" />
      </section>
    );
  }
  const { page } = shown;
  return (
    <section className="pane result" aria-label="Ergebnis">
      <div className="pane-head">
        <h2>{page.name}</h2>
      </div>
      <div className="pane-note">
        <span>
          {plural(page.total, 'Zeile', 'Zeilen')}
          {page.total > page.rows.length && `, die ersten ${page.rows.length} sind zu sehen`}
        </span>
      </div>
      {page.rows.length === 0 ? (
        <p className="quiet">Das Ergebnis ist leer. Sobald eine Zeile passt, steht sie hier.</p>
      ) : (
        <div className="grid-scroll">
          <table className="grid" data-testid="result">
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
                        <td key={i} className={number ? 'number' : ''} data-changed={old === undefined ? undefined : true} title={old === undefined ? undefined : `vorher ${cell(old, c.type)}`}>
                          {old !== undefined && page.columns.length <= 3 && <s>{cell(old, c.type)}</s>}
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
