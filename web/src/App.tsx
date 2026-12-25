import { Chart } from './chart/Chart';
import { Actions } from './panels/Actions';
import { Comparison } from './panels/Comparison';
import { Editor } from './panels/Editor';
import { Header } from './panels/Header';
import { Inspector } from './panels/Inspector';
import { ResultPane } from './panels/ResultPane';
import { SourcePane } from './panels/SourcePane';
import { session, useSession } from './session';

export function App() {
  const state = useSession();
  const selected = state.items.find((i) => i.id === state.selected) ?? null;
  return (
    <div className="app">
      <Header state={state} />
      {state.phase === 'crashed' && (
        <div className="crash" role="alert">
          <div>
            <strong>Die Engine ist abgestürzt.</strong> {state.crash}
          </div>
          <button type="button" className="button" onClick={() => void session.start(120_000)}>
            Neu starten
          </button>
        </div>
      )}
      <main className="desk" aria-busy={state.phase === 'loading'}>
        <section className="brief" aria-label="Abfrage">
          <p className="what">Eine SQL-Engine, die nach einer Änderung nur die Änderung rechnet.</p>
          <h1>{state.scenario?.question ?? 'Eigene Abfrage'}</h1>
          <Editor state={state} />
          <Actions state={state} />
        </section>
        <section className="sea" aria-label="Weg der Änderung">
          <Comparison state={state} />
          <div className="water">
            <Chart state={state} />
          </div>
          <ul className="key" aria-label="Legende">
            <li className="key-touched">
              <b>Zahl</b> gerade angefasst
            </li>
            <li>
              <em>Zahl</em> gespeicherte Zeilen
            </li>
            <li>
              <svg viewBox="0 0 16 16" aria-hidden="true">
                <path d="M8 1.500 14.500 8 8 14.500 1.500 8Z" />
              </svg>
              Index
            </li>
            <li>
              <span className="key-depth" aria-hidden="true" /> je dunkler, desto mehr Zeilen
            </li>
          </ul>
        </section>
        <section className="shores">
          {/* The chart keeps its full width; the inspector borrows the place of the base tables. */}
          {selected ? <Inspector item={selected} wave={state.wave} /> : <SourcePane state={state} />}
          <ResultPane state={state} />
        </section>
      </main>
    </div>
  );
}
