import { count, duration } from '../format';
import type { State } from '../session';
import { answer } from './diff';
import { Info } from './Info';

/** "10.700-mal so viele", with two significant digits: more would pretend precision. */
export function factor(small: number, large: number): string {
  const f = large / Math.max(1, small);
  if (f < 10) return f.toLocaleString('de-DE', { maximumSignificantDigits: 2 });
  return count(Number(f.toPrecision(2)));
}

export function verdict(touched: number, base: number): { text: string; loses: boolean } {
  if (touched === 0) return { text: 'Die Änderung betrifft diese View nicht.', loses: false };
  if (touched > base) return { text: `Hier verliert undertow: ${factor(base, touched)}-mal so viele Zeilen wie beim Neurechnen.`, loses: true };
  if (base < touched * 1.5) return { text: 'Kein Vorteil: Neu rechnen liest etwa genauso viele Zeilen.', loses: false };
  return { text: `Neu rechnen liest ${factor(touched, base)}-mal so viele Zeilen.`, loses: false };
}

export function Comparison({ state }: { state: State }) {
  const last = state.log[0];
  if (!last) {
    const building = state.scenario !== null && state.scenario.view !== state.view;
    return (
      <div className="comparison">
        <p className="verdict">{state.phase === 'loading' ? `Legt ${count(state.lines)} Positionen an …` : building ? 'Baut die View …' : 'Ändere etwas. Dann siehst du, was es kostet.'}</p>
      </div>
    );
  }
  const { text, loses } = verdict(last.touched, last.base);
  const scale = Math.max(last.touched, last.base);
  const share = (n: number) => `${(100 * n) / scale}%`;
  return (
    <div className="comparison" data-loses={loses || undefined}>
      <h2>
        Soundings <small>Angefasste Zeilen im Vergleich</small>
      </h2>
      <dl>
        <div className="touched">
          <dt>
            Nur die Änderung
            <Info label="Nur die Änderung">
              Alle orangen Zahlen im Bild zusammen: geänderte Zeilen der Tabelle und alles, was die Schritte danach gelesen oder nachgeschlagen haben. Läuft eine Zeile durch fünf Schritte, zählt sie fünfmal. Steht eine Suche dabei: So lange hat das UPDATE oder DELETE in der ganzen Tabelle nach seinen Zeilen gesucht. Die zählen hier nicht mit.
            </Info>
          </dt>
          <dd data-testid="touched">{count(last.touched)}</dd>
          <dd className="unit">
            {/* At full speed the rows are those of the last change, the time is the average of its batch. */}
            {state.pace === 'max' ? 'Zeilen zuletzt, im Schnitt ' : 'Zeilen'}
            {last.touched > 0 && `${state.pace === 'max' ? '' : ', '}${duration(last.ms)}`}
            {last.search > 1 && last.search > last.ms && `, dazu ${duration(last.search)} Suche`}
          </dd>
        </div>
        <div>
          <dt>
            Alles neu rechnen
            <Info label="Alles neu rechnen">
              So viele Zeilen haben die Tabellen darunter. Das ist nur das Lesen, Joins und Summen kämen noch dazu. Die Zeit ist einmal in diesem Browser gemessen.
            </Info>
          </dt>
          <dd data-testid="base">{count(last.base)}</dd>
          <dd className="unit">Zeilen{state.recomputeMs !== null && `, ${duration(state.recomputeMs)}`}</dd>
        </div>
      </dl>
      <div className="scale" role="img" aria-label={`Maßstabsgetreu: ${count(last.touched)} von ${count(last.base)} Zeilen`}>
        <span className="scale-base" style={{ width: share(last.base) }} />
        <span className="scale-touched" key={state.wave} style={{ width: share(last.touched) }} />
      </div>
      <p className="verdict" data-testid="verdict">
        {text}
      </p>
      <p className="answer">{answer(state.items.at(-1)?.delta ?? null, state.result?.columns ?? [])}</p>
    </div>
  );
}
