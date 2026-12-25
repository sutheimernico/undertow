import { count } from '../format';
import { SCENARIOS } from '../scenarios';
import { type State, session } from '../session';
import { Info } from './Info';

const SIZES = [12_000, 120_000, 1_000_000];

export function Header({ state }: { state: State }) {
  return (
    <header className="header">
      <div className="mark">
        <svg viewBox="0 0 34 24" aria-hidden="true">
          <path d="M1 8c6-7 11 6 17 0s9-4 15-1" />
          <path d="M1 20c6-7 11 6 17 0s9-4 15-1" />
          <path className="signal" d="M1 14c6-7 11 6 17 0" />
          <circle cx="20" cy="12.400" r="3.400" />
        </svg>
        undertow
      </div>
      <nav className="scenarios" aria-label="Beispiele">
        {SCENARIOS.map((s) => (
          <button
            type="button"
            key={s.id}
            aria-current={s.id === state.scenario?.id ? 'true' : undefined}
            disabled={state.phase !== 'ready'}
            onClick={() => void session.choose(s)}
          >
            {s.title}
          </button>
        ))}
      </nav>
      <label className="dataset">
        <span>Beispieldaten, frei erfunden</span>
        <select value={state.lines} disabled={state.phase === 'loading'} onChange={(e) => void session.start(Number(e.target.value))}>
          {SIZES.map((n) => (
            <option key={n} value={n}>
              {count(n)} Positionen
            </option>
          ))}
        </select>
      </label>
      <Info label="undertow">
        Eine SQL-Engine, die bei einer Änderung nur die Änderung rechnet. Sie läuft komplett in diesem Browser, nichts geht ins Netz.
      </Info>
    </header>
  );
}
