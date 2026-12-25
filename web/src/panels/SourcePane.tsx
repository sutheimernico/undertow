import { type FormEvent, useState } from 'react';
import type { Column } from '../engine/types';
import { cell, count, duration, isId, isNumeric, plural } from '../format';
import { type State, type TableRow, session } from '../session';
import { literal } from './input';

const editText = (value: string | null, column: Column) => (value === null ? '' : cell(value, column.type).replace('−', '-'));

function EditableCell({ row, column, index, table, keyName }: { row: TableRow; column: Column; index: number; table: string; keyName: string }) {
  const [draft, setDraft] = useState<string | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const value = row.cells[index] ?? null;
  const text = isId(column.name) ? (value ?? '–') : cell(value, column.type);
  const old = row.changed.get(index);

  const save = async () => {
    if (draft === null || draft === editText(value, column)) return setDraft(null);
    const sql = literal(draft, column.type);
    if (sql === null) return setProblem(column.type === 'DATE' ? 'Datum wie 24.12.2026' : 'Hier passt nur eine Zahl');
    const error = await session.change(`${column.name} geändert`, `UPDATE ${table} SET "${column.name}" = ${sql} WHERE "${keyName}" = ${row.id}`);
    if (error) return setProblem(error.message);
    setDraft(null);
  };

  if (draft !== null) {
    return (
      <td className={isNumeric(column.type) && !isId(column.name) ? 'editing number' : 'editing'}>
        <input
          // biome-ignore lint: the field appears because the person just asked to edit this cell
          autoFocus
          aria-label={`${column.name} in Zeile ${row.id}`}
          aria-invalid={problem !== null}
          inputMode={isNumeric(column.type) ? 'decimal' : 'text'}
          value={draft}
          onFocus={(e) => e.target.select()}
          onChange={(e) => {
            setDraft(e.target.value);
            setProblem(null);
          }}
          onBlur={() => (problem ? (setDraft(null), setProblem(null)) : void save())}
          onKeyDown={(e) => {
            if (e.key === 'Enter') void save();
            if (e.key === 'Escape') {
              setDraft(null);
              setProblem(null);
            }
          }}
        />
        {problem && (
          <span className="cell-problem" role="alert">
            {problem}
          </span>
        )}
      </td>
    );
  }
  return (
    <td className={isNumeric(column.type) && !isId(column.name) ? 'number' : ''} data-changed={old === undefined ? undefined : true}>
      <button type="button" title="Ändern" aria-label={old === undefined ? undefined : `${text}, vorher ${cell(old, column.type)}`} onClick={() => setDraft(editText(value, column))}>
        {old !== undefined && <s>{isId(column.name) ? (old ?? '–') : cell(old, column.type)}</s>}
        {text}
      </button>
    </td>
  );
}

function Jump() {
  const [id, setId] = useState('');
  const [missing, setMissing] = useState(false);
  const submit = async (event: FormEvent) => {
    event.preventDefault();
    const wanted = id.replace(/\D/g, '');
    if (wanted) setMissing(!(await session.jump(wanted)));
  };
  return (
    <form className="jump" onSubmit={(e) => void submit(e)}>
      <input
        aria-label="Zeile mit dieser id nach oben holen"
        placeholder="id suchen"
        inputMode="numeric"
        value={id}
        onChange={(e) => {
          setId(e.target.value);
          setMissing(false);
        }}
      />
      {missing && <span role="alert">Gibt es nicht</span>}
    </form>
  );
}

function Log({ state }: { state: State }) {
  if (state.log.length === 0) return <p className="quiet">Noch nichts passiert.</p>;
  return (
    <ol className="log">
      {state.log.map((e) => (
        <li key={e.id}>
          <details>
            <summary>
              <time>{e.time.toLocaleTimeString('de-DE')}</time>
              <span>{e.title}</span>
              <span className="cost">{e.touched === 0 ? 'betrifft die View nicht' : `${plural(e.touched, 'Zeile', 'Zeilen')}, ${duration(e.ms)}`}</span>
            </summary>
            <pre>{e.sql}</pre>
          </details>
        </li>
      ))}
    </ol>
  );
}

/** The base tables, editable cell by cell, and the log of changes. */
export function SourcePane({ state }: { state: State }) {
  const [log, setLog] = useState(false);
  const { table, schema } = state;
  return (
    <section className="pane source" aria-label="Tabellen">
      <div className="pane-head">
        <div className="tabs" role="tablist" aria-label="Tabelle">
          {schema.tables.map((t) => (
            <button
              type="button"
              role="tab"
              key={t.name}
              aria-selected={!log && table?.name === t.name}
              onClick={() => {
                setLog(false);
                void session.openTable(t.name);
              }}
            >
              {t.name}
            </button>
          ))}
          <button type="button" role="tab" aria-selected={log} onClick={() => setLog(true)}>
            Logbuch
          </button>
        </div>
      </div>
      {log ? (
        <Log state={state} />
      ) : table ? (
        <>
          <div className="pane-note">
            <span>{table.editable ? `${plural(table.total, 'Zeile', 'Zeilen')}. Tippe einen Wert an und ändere ihn.` : `${count(table.total)} Zeilen. Ohne Schlüssel lässt sich hier nichts ändern.`}</span>
            {table.editable && <Jump key={table.name} />}
          </div>
          <div className="grid-scroll">
            <table className="grid" data-testid="source">
              <thead>
                <tr>
                  {table.columns.map((c) => (
                    <th key={c.name} className={isNumeric(c.type) && !isId(c.name) ? 'number' : ''}>
                      {c.name}
                    </th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {table.rows.map((row) => (
                  <tr key={row.id} className={row.fresh ? 'fresh' : ''}>
                    {table.columns.map((c, i) =>
                      i === 0 || !table.editable ? (
                        <td key={c.name}>{row.cells[i] ?? '–'}</td>
                      ) : (
                        <EditableCell
                          key={`${c.name}${row.changed.has(i) ? state.wave : ''}`}
                          row={row}
                          column={c}
                          index={i}
                          table={table.name}
                          keyName={table.columns[0]?.name ?? 'id'}
                        />
                      ),
                    )}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </>
      ) : (
        <div className="skeleton" aria-hidden="true" />
      )}
    </section>
  );
}
