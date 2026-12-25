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
          <h1>{state.scenario?.question ?? 'Eigene Abfrage'}</h1>
          <Editor state={state} />
          <Actions state={state} />
        </section>
        <section className="sea" aria-label="Weg der Änderung">
          <Comparison state={state} />
          <div className={selected ? 'water with-inspector' : 'water'}>
            <Chart state={state} />
            {selected && <Inspector item={selected} wave={state.wave} />}
          </div>
        </section>
        <section className="shores">
          <SourcePane state={state} />
          <ResultPane state={state} />
        </section>
      </main>
    </div>
  );
}
