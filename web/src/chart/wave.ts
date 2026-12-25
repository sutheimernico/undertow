import type { Delta } from '../engine/types';
import { along, curve, type Layout, type Point } from './layout';

/** Timing of one change travelling through the chart, in ms. The calculation itself is long done by then. */
export interface Timing {
  /** When the wave reaches a layer. */
  at: (layer: number) => number;
  /** Duration for one layer. */
  step: number;
  total: number;
}

export function timing(chart: Layout, total: number): Timing {
  const started = chart.items.filter((i) => i.size === 'table' && i.delta).map((i) => i.layer);
  const first = started.length ? Math.min(...started) : 0;
  const step = total / Math.max(1, chart.layers - 1 - first);
  return { at: (layer) => Math.max(0, layer - first) * step, step, total };
}

interface Dot {
  points: [Point, Point, Point, Point];
  start: number;
  duration: number;
  removed: boolean;
}

/** Up to nine dots per connection stand for its rows, in the true proportion of added to removed ones. */
export function dots(delta: Delta): boolean[] {
  const rows = delta.plus + delta.minus;
  const n = Math.min(9, rows);
  const removed = delta.minus === 0 ? 0 : Math.min(n - (delta.plus > 0 ? 1 : 0), Math.max(1, Math.round((n * delta.minus) / rows)));
  return Array.from({ length: n }, (_, i) => i < removed);
}

/** Plays one wave on the canvas. Returns a function that stops it. */
export function play(canvas: HTMLCanvasElement, chart: Layout, time: Timing, colour: string, paper: string): () => void {
  const ratio = window.devicePixelRatio || 1;
  canvas.width = Math.round(chart.width * ratio);
  canvas.height = Math.round(chart.height * ratio);
  const context = canvas.getContext('2d');
  if (!context) return () => {};
  context.scale(ratio, ratio);

  const moving: Dot[] = [];
  const pings: { x: number; y: number; start: number; radius: number }[] = [];
  for (const edge of chart.edges) {
    if (!edge.delta) continue;
    const start = time.at(edge.from.layer);
    const span = time.at(edge.to.layer) - start;
    if (span <= 0) continue;
    const row = dots(edge.delta);
    const gap = Math.min(0.09, 0.4 / row.length) * span;
    row.forEach((removed, i) => {
      moving.push({ points: curve(edge, chart.vertical), start: start + i * gap, duration: span - (row.length - 1) * gap, removed });
    });
  }
  for (const item of chart.items) {
    if (item.touched !== null && item.size !== 'minor' && item.size !== 'table') {
      pings.push({ x: item.x, y: item.y, start: time.at(item.layer), radius: item.size === 'index' ? 8 : 18 });
    }
  }

  const begin = performance.now();
  let frame = 0;
  const draw = (now: number) => {
    const t = now - begin;
    context.clearRect(0, 0, chart.width, chart.height);
    let alive = false;
    for (const ping of pings) {
      const p = (t - ping.start) / 420;
      if (p < 1) alive = true;
      if (p < 0 || p >= 1) continue;
      const out = 1 - (1 - p) ** 3;
      context.globalAlpha = 0.7 * (1 - p);
      context.lineWidth = 2;
      context.strokeStyle = colour;
      context.beginPath();
      context.arc(ping.x, ping.y, ping.radius + out * 20, 0, Math.PI * 2);
      context.stroke();
    }
    context.globalAlpha = 1;
    for (const dot of moving) {
      const p = (t - dot.start) / dot.duration;
      if (p < 1) alive = true;
      if (p < 0 || p >= 1) continue;
      const [x, y] = along(dot.points, p);
      context.beginPath();
      context.arc(x, y, 4, 0, Math.PI * 2);
      context.fillStyle = dot.removed ? paper : colour;
      context.fill();
      context.lineWidth = 2;
      context.strokeStyle = colour;
      context.stroke();
    }
    if (alive) frame = requestAnimationFrame(draw);
  };
  frame = requestAnimationFrame(draw);
  return () => {
    cancelAnimationFrame(frame);
    context.clearRect(0, 0, chart.width, chart.height);
  };
}
