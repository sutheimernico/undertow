import { useEffect, useRef, useState } from 'react';
import type { Item } from '../chart/layout';
import type { Cell, Column, WeightedRow } from '../engine/types';
import { bytes, cell, count, duration, isId, isNumeric, plural } from '../format';
import { session } from '../session';
import { Info } from './Info';

const show = (value: Cell, column: Column) => (isId(column.name) ? (value ?? '–') : cell(value, column.type));

function Rows({ rows, columns, signed }: { rows: WeightedRow[]; columns: Column[]; signed: boolean }) {
  return (
    <div className="grid-scroll" tabIndex={0} role="region" aria-label="Zeilen">
      <table className={columns.length > 3 ? 'grid cards' : 'grid'}>
        <thead>
          <tr>
            <th className="sign">{signed ? '±' : 'mal'}</th>
            {columns.map((c, i) => (
              <th key={i} className={isNumeric(c.type) && !isId(c.name) ? 'number' : ''}>
                {c.name.replaceAll(' * ', ' × ')}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {rows.map(([weight, cells], i) => (
            <tr key={i} className={signed ? (weight > 0 ? 'plus' : 'minus') : ''}>
              <td className="sign">{signed ? (weight > 0 ? `+${weight}` : `−${-weight}`) : weight}</td>
              {columns.map((c, k) => (
                <td key={k} data-label={c.name} className={isNumeric(c.type) && !isId(c.name) ? 'number' : ''}>
                  {show(cells[k] ?? null, c)}
                </td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

export function Inspector({ item, wave }: { item: Item; wave: number }) {
  const [tab, setTab] = useState<'delta' | 'state'>('delta');
  const frame = useRef<HTMLElement>(null);
  const [kept, setKept] = useState<{ columns: Column[]; rows: WeightedRow[] } | null>(null);
  const { node, relation, view, index, delta } = item;
  const keeps = node !== null && node.state_rows > 0;
  const showing = keeps ? tab : 'delta';

  useEffect(() => {
    if (!view || showing !== 'state') return;
    let current = true;
    void session.inspect(view, index).then((reply) => current && setKept(reply));
    return () => {
      current = false;
    };
  }, [view, index, showing, wave]);

  // On small screens the inspector opens below the chart, possibly out of sight.
  useEffect(() => {
    // Braces, because newer browsers return a promise here and React would take it for a cleanup function.
    void frame.current?.scrollIntoView({ block: 'nearest' });
  }, [item.id]);

  const columns = node?.columns ?? relation?.columns ?? [];
  const total = delta ? delta.plus + delta.minus : 0;
  return (
    <aside className="inspector" ref={frame} aria-label={item.text.title}>
      <button type="button" className="close" aria-label="Schließen" onClick={() => session.select(null)}>
        <svg viewBox="0 0 16 16" aria-hidden="true">
          <path d="m3.500 3.500 9 9m0-9-9 9" />
        </svg>
      </button>
      <header>
        <h2>{item.text.title}</h2>
        <Info label={item.text.title}>{item.text.explain}</Info>
        {item.touched !== null && node && (
          <p className="total">
            <b>{plural(item.touched, 'Zeile', 'Zeilen')} angefasst</b>
            {node.nanos !== undefined && `, ${duration(node.nanos / 1e6)}`}
          </p>
        )}
        {item.text.detail && <p className="detail">{item.text.detail}</p>}
      </header>
      {node && (
        <dl className="facts">
          <div>
            <dt>
              gelesen
              <Info label="gelesen">Zeilen, die der Schritt davor weitergegeben hat.</Info>
            </dt>
            <dd>{count(node.in ?? 0)}</dd>
          </div>
          <div>
            <dt>
              nachgeschlagen
              <Info label="nachgeschlagen">Zeilen, die der Operator im eigenen Bestand oder im Index angesehen hat, um die Änderung auszurechnen.</Info>
            </dt>
            <dd>{count(node.probed ?? 0)}</dd>
          </div>
          <div>
            <dt>
              weitergegeben
              <Info label="weitergegeben">Zeilen, die sich am Ergebnis dieses Schritts geändert haben. Eine Korrektur zählt doppelt: alte Zeile raus, neue rein.</Info>
            </dt>
            {/* An index hands on what came in; the engine books that under the join. */}
            <dd>{count((item.size === 'index' ? node.in : node.out) ?? 0)}</dd>
          </div>
        </dl>
      )}
      {keeps && (
        <div className="tabs" role="tablist">
          <button type="button" role="tab" aria-selected={showing === 'delta'} onClick={() => setTab('delta')}>
            Letzte Änderung
          </button>
          <button type="button" role="tab" aria-selected={showing === 'state'} onClick={() => setTab('state')}>
            Merkt sich
          </button>
        </div>
      )}
      {showing === 'delta' &&
        (delta ? (
          <>
            <Rows rows={delta.rows} columns={columns} signed />
            {total > delta.rows.length && <p className="more">{`${count(delta.rows.length)} von ${count(total)}`}</p>}
          </>
        ) : (
          <p className="quiet">
            {item.touched === null ? 'Die letzte Änderung kam hier nicht vorbei.' : 'Hier endete die letzte Änderung. Am Ergebnis dieses Schritts ändert sie nichts.'}
          </p>
        ))}
      {showing === 'state' && node && (
        <>
          <p className="more">{`${plural(node.state_rows, 'Zeile', 'Zeilen')}, ${bytes(node.state_bytes)} Speicher`}</p>
          {kept && <Rows rows={kept.rows} columns={kept.columns} signed={false} />}
        </>
      )}
    </aside>
  );
}
