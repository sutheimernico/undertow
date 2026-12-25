import { type CSSProperties, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { count, short } from '../format';
import { type State, session } from '../session';
import { Info } from '../panels/Info';
import { drawContours } from './contours';
import { Glyph } from './Glyph';
import { type Item, curve, layout, path, smallest } from './layout';
import { play, timing } from './wave';

/** How long a change travels from table to result. Slower than the engine by a factor of a thousand, on purpose. */
export const WAVE_MS = { manual: 850, slow: 850, fast: 140, max: 0 } as const;

/** Below this width the flow always runs downwards. */
const NARROW = 700;
/** Same condition as in styles.css: the page scrolls and its parts stand below each other, so the chart may be as tall as it likes. */
const STACKED = '(max-width: 1099px), (max-height: 699px)';
const STACKED_HEIGHT = 400;
const PADDING = 14;
/** Room for the heading, which would otherwise cover the first table of a downward flow. */
const HEADING = 34;
/** Sideways the heading sits in a corner, but the numbers above the top lane still need this much distance to it. */
const HEADING_SIDEWAYS = 18;

function Symbol({ item, at, wave, vertical }: { item: Item; at: number; wave: number; vertical: boolean }) {
  const state = session.state.selected;
  const passed = item.touched !== null;
  const rows = item.touched ?? 0;
  const land = item.size === 'table' || item.size === 'result';
  const spoken = [
    item.text.title,
    item.text.detail,
    passed ? `letzte Änderung: ${count(rows)} Zeilen` : '',
    item.held > 0 ? `merkt sich ${count(item.held)} Zeilen` : '',
  ];
  return (
    <button
      type="button"
      className={`symbol ${item.size}${passed ? ' passed' : ''}${vertical ? ' down' : ''}${item.aside ? ' aside' : ''}`}
      style={{ left: item.x, top: item.y, '--at': `${at}ms` } as CSSProperties}
      aria-label={spoken.filter(Boolean).join(', ')}
      aria-pressed={state === item.id}
      data-kind={item.node?.kind ?? 'table'}
      data-beat={wave % 2}
      data-touched={item.touched ?? undefined}
      onClick={() => session.select(state === item.id ? null : item.id)}
    >
      {land ? (
        <span className="land">
          <strong>{item.text.title}</strong>
          <em>{plain(item.held)}</em>
        </span>
      ) : (
        <Glyph item={item} />
      )}
      {passed && (
        <span className="rows" key={wave}>
          {short(rows)}
        </span>
      )}
      {!land && item.size !== 'minor' && (
        <span className="caption" style={{ maxWidth: item.room }}>
          {item.size === 'major' && <strong>{item.text.title}</strong>}
          {item.size === 'major' && item.text.detail && <span className="condition">{item.text.detail}</span>}
          {item.held > 0 && <em>{plain(item.held)}</em>}
        </span>
      )}
    </button>
  );
}

const plain = (n: number) => (n < 1_000_000 ? count(n) : short(n));

export function Chart({ state }: { state: State }) {
  const frame = useRef<HTMLDivElement>(null);
  const depth = useRef<HTMLCanvasElement>(null);
  const motion = useRef<HTMLCanvasElement>(null);
  const [size, setSize] = useState({ width: 0, height: 0, stacked: false });
  const { items, wave, pace, phase } = state;

  useLayoutEffect(() => {
    const element = frame.current;
    if (!element) return;
    const observer = new ResizeObserver(([entry]) => {
      const box = entry?.contentRect;
      if (box) setSize({ width: Math.round(box.width), height: Math.round(box.height), stacked: matchMedia(STACKED).matches });
    });
    observer.observe(element);
    return () => observer.disconnect();
  }, []);

  const vertical = useMemo(
    () => size.stacked && (size.width < NARROW || smallest(items, false)[0] + PADDING * 2 > size.width),
    [items, size.width, size.stacked],
  );
  const [least, tall] = useMemo(() => smallest(items, vertical).map((n) => n + PADDING * 2) as [number, number], [items, vertical]);
  // On a scrolling page the chart sets its own height, otherwise it fills its frame. Never use the measured height for
  // the former: after a change of direction it is still that of the other one.
  const heading = vertical ? HEADING : HEADING_SIDEWAYS;
  const needed = vertical ? tall + HEADING : size.stacked ? STACKED_HEIGHT : null;
  const chart = useMemo(() => {
    const width = Math.max(size.width, least);
    const height = needed ?? Math.max(size.height, tall);
    const placed = layout(items, width - PADDING * 2, height - heading - PADDING * 2, vertical);
    for (const item of placed.items) {
      item.x += PADDING;
      item.y += PADDING + heading;
    }
    return { ...placed, width, height };
  }, [items, size, vertical, least, tall, needed]);

  // A graph wider than its frame fades out at the edge until it is scrolled to the end.
  const scroller = useRef<HTMLDivElement>(null);
  const [more, setMore] = useState(false);
  const look = () => {
    const box = scroller.current;
    setMore(box !== null && box.scrollWidth - box.clientWidth - box.scrollLeft > 24);
  };
  useLayoutEffect(look, [chart.width, size.width]);

  // Depth lines follow the structure and the order of magnitude of the state, not every single row.
  const shape = `${chart.width}x${chart.height} ${items.map((i) => `${i.id}:${Math.round(Math.log10(i.held + 1) * 8)}`).join()}`;
  // oxlint-disable-next-line react-hooks/exhaustive-deps
  useEffect(() => {
    if (!depth.current || !size.width || !items.length) return;
    const style = getComputedStyle(document.documentElement);
    drawContours(depth.current, chart, { tint: style.getPropertyValue('--shoal'), line: style.getPropertyValue('--contour') });
  }, [shape]);

  const still = pace === 'max' || matchMedia('(prefers-reduced-motion: reduce)').matches;
  const time = timing(chart, still ? 0 : WAVE_MS[pace]);
  const latest = useRef({ chart, time });
  latest.current = { chart, time };
  useEffect(() => {
    if (!motion.current || wave === 0 || still) return;
    const { chart, time } = latest.current;
    const style = getComputedStyle(document.documentElement);
    return play(motion.current, chart, time, style.getPropertyValue('--signal'), style.getPropertyValue('--paper'));
  }, [wave, still]);

  return (
    <div className="chart" ref={frame} data-testid="chart" data-empty={items.length === 0 || undefined} data-still={still || undefined} style={needed ? { height: needed } : undefined}>
      <div className="scroller" ref={scroller} onScroll={look} data-more={more || undefined}>
      <div className="paper" style={{ width: chart.width, height: chart.height }}>
      <canvas ref={depth} className="layer" aria-hidden="true" />
      <svg className="layer" aria-hidden="true" width={chart.width} height={chart.height}>
        {chart.edges.map((edge) => {
          const d = path(curve(edge, vertical));
          const rows = edge.delta ? edge.delta.plus + edge.delta.minus : 0;
          return (
            <g key={edge.id}>
              <path className="course" d={d} />
              {rows > 0 && (
                <path
                  key={wave}
                  className="course moving"
                  d={d}
                  pathLength={1}
                  style={{ strokeWidth: Math.min(9, 1.8 + Math.log10(rows)), '--at': `${time.at(edge.from.layer)}ms`, '--for': `${time.at(edge.to.layer) - time.at(edge.from.layer)}ms` } as CSSProperties}
                />
              )}
            </g>
          );
        })}
      </svg>
      <canvas ref={motion} className="layer" aria-hidden="true" />
      {size.width > 0 && chart.items.map((item) => <Symbol key={item.id} item={item} at={time.at(item.layer)} wave={wave} vertical={vertical} />)}
      </div>
      </div>
      {items.length > 0 && (
        <h2 className="chart-name">
          Wake {state.error && state.view ? <small className="stale">{`Zeigt noch ${state.view}`}</small> : <small>Der Weg der letzten Änderung</small>}
          <Info label="Wake">
            Orange ist die letzte Änderung, die Zahl daneben sagt, wie viele Zeilen dieser Schritt dafür angefasst hat. Kursiv steht, wie viele Zeilen er sich merkt. Je mehr das sind, desto tiefer ist dort das Wasser.
          </Info>
        </h2>
      )}
      {phase === 'loading' && <p className="chart-note">Rechnet alles einmal durch …</p>}
      {state.busy && <p className="chart-note busy" role="status">{`${state.busy} …`}</p>}
    </div>
  );
}
