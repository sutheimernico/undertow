import { contours } from 'd3-contour';
import { along, curve, type Layout } from './layout';

/** Grid spacing of the depth field in px. */
const GRID = 7;
const LEVELS = [0.2, 0.4, 0.64, 0.88, 1.12, 1.36, 1.6, 1.84];

/**
 * Depth contours of the chart. The depth is data: every operator digs a basin as deep as the logarithm of the rows it
 * keeps, and the connections run in a shallow channel. Basins do not add up, otherwise a step that keeps nothing would
 * look deep only because it lies between two large tables.
 */
export function drawContours(canvas: HTMLCanvasElement, chart: Layout, colours: { tint: string; line: string }) {
  const ratio = window.devicePixelRatio || 1;
  const { width, height } = chart;
  canvas.width = Math.round(width * ratio);
  canvas.height = Math.round(height * ratio);
  const context = canvas.getContext('2d');
  if (!context) return;
  context.scale(ratio, ratio);

  const wells: { x: number; y: number; depth: number; spread: number }[] = [];
  for (const item of chart.items) {
    if (item.held > 0) {
      const size = Math.log10(item.held + 1);
      wells.push({ x: item.x, y: item.y, depth: 0.25 + size * 0.34, spread: 26 + size * 7 });
    }
  }
  for (const edge of chart.edges) {
    const points = curve(edge, chart.vertical);
    const length = Math.hypot(edge.to.x - edge.from.x, edge.to.y - edge.from.y);
    const n = Math.max(2, Math.round(length / 26));
    for (let i = 0; i <= n; i++) {
      const [x, y] = along(points, i / n);
      wells.push({ x, y, depth: 0.4, spread: 25 });
    }
  }

  const columns = Math.ceil(width / GRID) + 3;
  const rows = Math.ceil(height / GRID) + 3;
  const field = new Float64Array(columns * rows);
  for (const { x, y, depth, spread } of wells) {
    const reach = spread * 3;
    const [x0, x1] = [Math.max(0, Math.floor((x - reach) / GRID) + 1), Math.min(columns - 1, Math.ceil((x + reach) / GRID) + 1)];
    const [y0, y1] = [Math.max(0, Math.floor((y - reach) / GRID) + 1), Math.min(rows - 1, Math.ceil((y + reach) / GRID) + 1)];
    for (let row = y0; row <= y1; row++) {
      for (let column = x0; column <= x1; column++) {
        const dx = (column - 1) * GRID - x;
        const dy = (row - 1) * GRID - y;
        field[row * columns + column] = (field[row * columns + column] ?? 0) + (depth * Math.exp(-(dx * dx + dy * dy) / (2 * spread * spread))) ** 4;
      }
    }
  }
  // The fourth root of the summed fourth powers is a smooth maximum.
  // A slow swell keeps the lines from looking like circles drawn with a compass.
  for (let row = 0; row < rows; row++) {
    for (let column = 0; column < columns; column++) {
      const swell = Math.sin(column * 0.16 + row * 0.07) + Math.sin(row * 0.19 - column * 0.05);
      field[row * columns + column] = Math.sqrt(Math.sqrt(field[row * columns + column] ?? 0)) * (1 + swell * 0.04);
    }
  }

  const shapes = contours().size([columns, rows]).thresholds(LEVELS)(field as unknown as number[]);
  shapes.forEach((shape, level) => {
    context.beginPath();
    for (const polygon of shape.coordinates) {
      for (const ring of polygon) {
        ring.forEach(([gx = 0, gy = 0], i) => {
          const x = (gx - 1.5) * GRID;
          const y = (gy - 1.5) * GRID;
          if (i === 0) context.moveTo(x, y);
          else context.lineTo(x, y);
        });
        context.closePath();
      }
    }
    context.globalAlpha = 0.17;
    context.fillStyle = colours.tint;
    context.fill();
    // Every other line is stronger, like index contours on a real chart.
    context.globalAlpha = level % 2 === 0 ? 0.5 : 0.24;
    context.lineWidth = level % 2 === 0 ? 0.9 : 0.7;
    context.strokeStyle = colours.line;
    context.stroke();
  });
}
