/** Replies of the WASM engine. Field names follow `crates/undertow-wasm/src/lib.rs`. */

export interface Column {
  name: string;
  type: string;
}

export type Cell = string | null;

/** A row with its weight: +1 added, -1 removed (or a multiplicity in stored state). */
export type WeightedRow = [number, Cell[]];

export interface Delta {
  plus: number;
  minus: number;
  /** At most 40 rows; `plus` and `minus` count all of them. */
  rows: WeightedRow[];
}

export interface TableInfo {
  name: string;
  rows: number;
  bytes: number;
  columns: Column[];
  key: string[];
}

export interface ViewInfo {
  name: string;
  sql: string;
  rows: number;
  columns: Column[];
  reads: string[];
}

export interface Schema {
  tables: TableInfo[];
  views: ViewInfo[];
}

export interface GraphRelation {
  name: string;
  view: boolean;
  rows: number;
  columns: Column[];
  delta?: Delta;
}

export type OperatorKind =
  | 'filter'
  | 'project'
  | 'map'
  | 'union'
  | 'index'
  | 'join'
  | 'aggregate'
  | 'distinct'
  | 'set'
  | 'topk'
  | 'window'
  | 'output'
  | 'constant';

export interface GraphNode {
  kind: OperatorKind;
  label: string;
  /** Other nodes by position; -1, -2, … are relations. */
  inputs: number[];
  state_rows: number;
  state_bytes: number;
  columns: Column[];
  /** Missing if the last transaction did not reach this view. */
  in?: number;
  out?: number;
  probed?: number;
  nanos?: number;
  delta?: Delta;
}

export interface Graph {
  name: string;
  tick: number;
  live: boolean;
  base_rows: number;
  rows: number;
  relations: GraphRelation[];
  nodes: GraphNode[];
}

export interface Page {
  name: string;
  total: number;
  offset: number;
  columns: Column[];
  rows: Cell[][];
}

export interface EngineError {
  kind: 'syntax' | 'bind' | 'runtime' | 'crash';
  message: string;
  hint?: string;
  start?: number;
  end?: number;
}

export interface Executed {
  ok: true;
  ms: number;
  /** Part of `ms` spent finding the rows of UPDATE and DELETE. */
  search_ms: number;
  ticks: number;
  changes: number;
  changed?: string[];
  message?: string;
  plan?: string;
  columns?: Column[];
  rows?: Cell[][];
  total?: number;
}

export type Failed = { ok: false; error: EngineError };

export const OPS = {
  execute: 0,
  check: 1,
  schema: 2,
  graph: 3,
  rows: 4,
  state: 5,
  demo: 6,
  reset: 7,
  recompute: 8,
  find: 9,
} as const;

export type Op = keyof typeof OPS;
