import type { Delta, Graph, GraphNode, GraphRelation } from '../engine/types';
import { type Description, describe } from './describe';

export type Size = 'table' | 'major' | 'index' | 'minor' | 'result';

/** One symbol on the chart: a base table or an operator of one of the stacked views. */
export interface Item {
  id: string;
  size: Size;
  text: Description;
  view: string | null;
  index: number;
  node: GraphNode | null;
  relation: GraphRelation | null;
  /** Rows kept: table size or operator state. */
  held: number;
  /** Table: rows changed. Operator: rows read plus rows looked up. Null if the last change did not come here. */
  touched: number | null;
  delta: Delta | null;
  inputs: string[];
  /** Column from the left; decides when the wave arrives. */
  layer: number;
  x: number;
  y: number;
  /** Width the caption may take before it runs into the one next to it, in px. */
  room: number;
  /** The caption stands to the right below the symbol instead of centred. */
  aside: boolean;
}

/** How far a caption that stands aside still reaches to the left of its symbol. */
const ASIDE = 18;

export interface Edge {
  id: string;
  from: Item;
  to: Item;
  delta: Delta | null;
}

export interface Layout {
  items: Item[];
  edges: Edge[];
  layers: number;
  lanes: number;
  width: number;
  height: number;
  vertical: boolean;
}

const CAPTION = 128;

/** Room each symbol needs along the flow, in px. */
const ALONG: Record<Size, number> = { table: 136, major: 132, index: 70, minor: 34, result: 150 };
/** What a symbol needs at the very least before it runs into the next one. */
const RIGID: Record<Size, number> = { table: 104, major: 78, index: 48, minor: 18, result: 140 };
const ALONG_VERTICAL: Record<Size, number> = { table: 74, major: 92, index: 56, minor: 28, result: 74 };

/** The box of the result is as wide as its name. */
const rigid = (item: Item) => (item.size === 'result' ? Math.min(RIGID.result, 34 + item.text.title.length * 7) : RIGID[item.size]);

const sizeOf = (node: GraphNode, last: boolean): Size => {
  if (node.kind === 'output') return last ? 'result' : 'major';
  if (node.kind === 'index') return 'index';
  return node.kind === 'project' || node.kind === 'constant' ? 'minor' : 'major';
};

const hasRows = (delta: Delta | undefined) => (delta && delta.plus + delta.minus > 0 ? delta : null);

/** Joins the dataflows of stacked views into one graph. `graphs` lists lower views first; the last one is on show. */
export function connect(graphs: Graph[]): Item[] {
  const items = new Map<string, Item>();
  const output = new Map(graphs.map((g) => [g.name, `${g.name}/${g.nodes.length - 1}`]));
  const blank = { layer: 0, x: 0, y: 0, room: CAPTION, aside: false };
  graphs.forEach((graph, position) => {
    const relationId = (r: GraphRelation) => output.get(r.name) ?? `table/${r.name}`;
    for (const relation of graph.relations) {
      const id = relationId(relation);
      if (items.has(id)) continue;
      // A table still remembers a change from before the view was built. The view has not seen that one.
      const delta = graph.live ? hasRows(relation.delta) : null;
      items.set(id, {
        ...blank,
        id,
        size: 'table',
        text: { title: relation.name, detail: '', explain: 'Eine Tabelle. Hier kommen die Änderungen rein.' },
        view: null,
        index: -1,
        node: null,
        relation,
        held: relation.rows,
        touched: delta && delta.plus + delta.minus,
        delta,
        inputs: [],
      });
    }
    graph.nodes.forEach((node, index) => {
      const inputs = node.inputs.map((i) => {
        const relation = i < 0 ? graph.relations[-i - 1] : undefined;
        return relation ? relationId(relation) : `${graph.name}/${i}`;
      });
      const id = `${graph.name}/${index}`;
      const read = (node.in ?? 0) + (node.probed ?? 0);
      items.set(id, {
        ...blank,
        id,
        size: sizeOf(node, position === graphs.length - 1),
        text: describe(node, graph.name),
        view: graph.name,
        index,
        node,
        relation: null,
        held: node.state_rows,
        touched: graph.live && read > 0 ? read : null,
        delta: hasRows(node.delta),
        inputs,
      });
    });
  });
  // An index keeps its delta to itself; what it hands to the join is what came in.
  for (const item of items.values()) {
    if (item.size === 'index' && item.touched !== null) item.delta ??= items.get(item.inputs[0] ?? '')?.delta ?? null;
  }
  return [...items.values()];
}

/** The sum of all orange numbers on the chart. */
export const touchedRows = (items: Item[]) => items.reduce((sum, i) => sum + (i.touched ?? 0), 0);

/**
 * Places the items: columns by distance to the result, so that a table sits right before its first join; lanes by
 * walking back from the result, every table opening a new lane.
 */
export function layout(items: Item[], width: number, height: number, vertical: boolean): Layout {
  const byId = new Map(items.map((i) => [i.id, i]));
  const sink = items.at(-1);
  const empty: Layout = { items, edges: [], layers: 0, lanes: 0, width, height, vertical };
  if (!sink) return empty;

  // Items are listed producers first within a view, but tables of upper views come late; iterate until stable.
  const rank = new Map<string, number>([[sink.id, 0]]);
  for (let changed = true; changed; ) {
    changed = false;
    for (const item of items) {
      const own = rank.get(item.id);
      if (own === undefined) continue;
      for (const input of item.inputs) {
        if ((rank.get(input) ?? -1) < own + 1) {
          rank.set(input, own + 1);
          changed = true;
        }
      }
    }
  }
  const layers = Math.max(...rank.values()) + 1;
  for (const item of items) item.layer = layers - 1 - (rank.get(item.id) ?? 0);

  const lane = new Map<string, number>();
  let lanes = 0;
  const place = (item: Item): number => {
    const known = lane.get(item.id);
    if (known !== undefined) return known;
    const inputs = item.inputs.flatMap((id) => byId.get(id) ?? []);
    const own = inputs.length === 0 ? lanes++ : inputs.map(place).reduce((a, b) => a + b, 0) / inputs.length;
    lane.set(item.id, own);
    return own;
  };
  place(sink);

  const columnsFor = (size: (item: Item) => number) => Array.from({ length: layers }, (_, layer) => Math.max(...items.filter((i) => i.layer === layer).map(size)));
  const total = (widths: number[]) => widths.reduce((a, b) => a + b, 0);
  let columns = columnsFor((i) => (vertical ? ALONG_VERTICAL : ALONG)[i.size]);
  const available = vertical ? height : width;
  if (!vertical && total(columns) > available) {
    // Boxes and symbols keep their size; only the water between them can shrink.
    const least = columnsFor(rigid);
    const share = Math.max(0, (available - total(least)) / (total(columns) - total(least)));
    columns = columns.map((full, i) => (least[i] ?? 0) + (full - (least[i] ?? 0)) * share);
  }
  const natural = total(columns);
  // On paper that is too wide the symbols spread, but not until they lose touch with each other.
  const stretch = vertical ? Math.max(1, available / natural) : Math.min(1.45, available / natural);
  let position = Math.max(0, (available - natural * stretch) / 2);
  const centres = columns.map((column) => {
    const centre = position + (column * stretch) / 2;
    position += column * stretch;
    return centre;
  });
  const across = vertical ? width : height;
  for (const item of items) {
    const along = centres[item.layer] ?? 0;
    const side = (((lane.get(item.id) ?? 0) + 0.5) * across) / Math.max(1, lanes);
    [item.x, item.y] = vertical ? [side, along] : [along, side];
  }
  const named = items.filter((i) => i.size !== 'minor');
  for (const item of named) {
    const next = named.filter((i) => i !== item && Math.abs(i.y - item.y) < 90).map((i) => Math.abs(i.x - item.x));
    item.room = vertical ? CAPTION : Math.max(48, Math.min(CAPTION, ...next.map((distance) => distance - 14)));
    item.aside = false;
  }
  // A line that comes in from below would cross a centred caption. It moves to the right, where only the output runs.
  for (const item of vertical ? [] : named) {
    item.aside = item.size === 'major' && item.inputs.some((id) => (byId.get(id)?.y ?? 0) > item.y + 8);
    if (!item.aside) continue;
    const free = named
      .filter((i) => i.x > item.x && Math.abs(i.y - item.y) < 90)
      .map((i) => i.x - item.x - (i.size === 'index' ? 17 : i.room / 2) - 8);
    item.room = Math.max(68, Math.min(CAPTION, ...free.map((width) => width + ASIDE)));
  }
  const edges = items.flatMap((to) =>
    to.inputs.flatMap((id, i) => {
      const from = byId.get(id);
      return from ? [{ id: `${id}>${to.id}#${i}`, from, to, delta: from.delta }] : [];
    }),
  );
  return { ...empty, edges, layers, lanes };
}

/** Smallest paper on which nothing collides, as [width, height]. Bigger graphs scroll. */
export function smallest(items: Item[], vertical: boolean): [number, number] {
  const probe = layout(items.map((i) => ({ ...i })), 1, 1, vertical);
  const columns = new Map<number, number>();
  for (const i of probe.items) columns.set(i.layer, Math.max(columns.get(i.layer) ?? 0, vertical ? ALONG_VERTICAL[i.size] : rigid(i)));
  const flow = [...columns.values()].reduce((a, b) => a + b, 0);
  return vertical ? [probe.lanes * 112, flow] : [flow, probe.lanes * 88];
}

export type Point = [number, number];

/** Control points of the cubic curve of an edge. */
export function curve({ from, to }: Edge, vertical: boolean): [Point, Point, Point, Point] {
  const bend = 0.5;
  if (vertical) {
    const d = (to.y - from.y) * bend;
    return [[from.x, from.y], [from.x, from.y + d], [to.x, to.y - d], [to.x, to.y]];
  }
  const d = (to.x - from.x) * bend;
  return [[from.x, from.y], [from.x + d, from.y], [to.x - d, to.y], [to.x, to.y]];
}

export function along([a, b, c, d]: [Point, Point, Point, Point], t: number): Point {
  const s = 1 - t;
  const mix = (i: 0 | 1) => s * s * s * a[i] + 3 * s * s * t * b[i] + 3 * s * t * t * c[i] + t * t * t * d[i];
  return [mix(0), mix(1)];
}

export const path = ([a, b, c, d]: [Point, Point, Point, Point]) =>
  `M${a[0].toFixed(1)},${a[1].toFixed(1)}C${b[0].toFixed(1)},${b[1].toFixed(1)} ${c[0].toFixed(1)},${c[1].toFixed(1)} ${d[0].toFixed(1)},${d[1].toFixed(1)}`;
