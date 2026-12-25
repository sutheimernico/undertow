import { count, short } from '../format';
import { type Speed, type State, session } from '../session';
import { Info } from './Info';

const SPEEDS: [Speed, string][] = [
  ['slow', '1 pro Sekunde'],
  ['fast', '6 pro Sekunde'],
  ['max', 'Volle Kraft'],
];

export function Actions({ state }: { state: State }) {
  const off = state.phase !== 'ready' || state.busy !== null;
  return (
    <div className="actions">
      {state.scenario && state.scenario.actions.length > 0 && (
        <>
          <h2>Ändere etwas</h2>
          <div className="moves">
            {state.scenario.actions.map((a, i) => (
              <button type="button" className={i === 0 ? 'button strong' : 'button'} key={a.label} disabled={off} onClick={() => void session.act(a)}>
                {a.label}
              </button>
            ))}
          </div>
        </>
      )}
      <h2>
        Swell <small>Änderungen im Dauerlauf</small>
      </h2>
      <div className="speeds" role="group" aria-label="Tempo der Änderungen">
        {SPEEDS.map(([speed, label]) => (
          <button type="button" key={speed} aria-pressed={state.running === speed} disabled={state.phase !== 'ready' || (state.running === null && state.busy !== null)} onClick={() => session.run(speed)}>
            {label}
          </button>
        ))}
      </div>
      <p className="rate" aria-live="off">
        {state.running === null && 'Bestellungen, Stornos und Preisänderungen im Wechsel.'}
        {state.running !== null && state.running !== 'max' && 'Läuft. Nochmal tippen hält an.'}
        {state.running === 'max' &&
          (state.rate === null ? 'Misst …' : `${state.rate < 1000 ? count(Number(state.rate.toPrecision(2))) : short(Number(state.rate.toPrecision(2)))} Änderungen pro Sekunde in diesem Browser.`)}
        {state.running === 'max' && state.rate !== null && (
          <Info label="Änderungen pro Sekunde">Nur die Zeit der Engine, ohne Zeichnen. Je Transaktion gehen viele Änderungen auf einmal durch.</Info>
        )}
      </p>
    </div>
  );
}
