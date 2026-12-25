import { useSyncExternalStore } from 'react';
import { type Item, connect, touchedRows } from './chart/layout';
import { Client, EngineFailure } from './engine/client';
import type { Cell, Column, EngineError, Executed, Failed, Graph, Page, Schema, TableInfo } from './engine/types';
import { type GermanError, translate } from './errors';
import { type Action, SCENARIOS, type Scenario, own } from './scenarios';
import { type Sizes, Stream } from './stream';

export type Speed = 'slow' | 'fast' | 'max';

export interface LogEntry {
  id: number;
  time: Date;
  title: string;
  sql: string;
  touched: number;
  base: number;
  /** Milliseconds from statement to finished result, without the search. */
  ms: number;
  /** Milliseconds spent finding the rows that UPDATE or DELETE names. */
  search: number;
  changed: boolean;
}

export interface TableRow {
  id: string;
  cells: Cell[];
  /** Columns that the last change touched, with their old value. */
  changed: Map<number, Cell>;
  fresh: boolean;
}

export interface TablePage {
  name: string;
  columns: Column[];
  total: number;
  /** Rows can be edited because the table has a single whole-number key. */
  editable: boolean;
  rows: TableRow[];
}

export interface State {
  phase: 'loading' | 'ready' | 'crashed';
  /** What is being loaded or calculated, if it takes long enough to be seen. */
  busy: string | null;
  crash: string | null;
  lines: number;
  scenario: Scenario | null;
  /** Text in the editor. */
  sql: string;
  /** Script behind the chart. */
  applied: string;
  error: GermanError | null;
  schema: Schema;
  view: string | null;
  items: Item[];
  base: number;
  result: Page | null;
  table: TablePage | null;
  log: LogEntry[];
  /** Counts changes; a new number starts a wave. */
  wave: number;
  /** Speed at which that change was made; decides how long its wave takes. */
  pace: Speed | 'manual';
  recomputeMs: number | null;
  running: Speed | null;
  /** Measured changes per second while running at full speed. */
  rate: number | null;
  selected: string | null;
}

const EMPTY: State = {
  phase: 'loading',
  busy: null,
  crash: null,
  lines: 120_000,
  scenario: null,
  sql: '',
  applied: '',
  error: null,
  schema: { tables: [], views: [] },
  view: null,
  items: [],
  base: 0,
  result: null,
  table: null,
  log: [],
  wave: 0,
  pace: 'manual',
  recomputeMs: null,
  running: null,
  rate: null,
  selected: null,
};

const SHOWN = 50;
const FIRST = SCENARIOS[0] as Scenario;

const isQuery = (sql: string) => /^\s*(--[^\n]*\n\s*)*(select|with)\b/i.test(sql);
const VIEW_NAME = /create\s+(?:or\s+replace\s+)?view\s+("[^"]+"|\w+)/gi;
/** Without comments, so that a commented-out CREATE VIEW does not count. */
const viewNames = (sql: string) =>
  [...sql.replace(/--[^\n]*|\/\*[^]*?\*\//g, ' ').matchAll(VIEW_NAME)].map((m) => {
    const name = m[1] ?? '';
    return name.startsWith('"') ? name.slice(1, -1) : name.toLowerCase();
  });

/** All state of the workbench. Engine calls run one after another. */
export class Session {
  #state = EMPTY;
  #listeners = new Set<() => void>();
  #client = new Client();
  #queue: Promise<unknown> = Promise.resolve();
  #stream: Stream | null = null;
  #entries = 0;
  #timer: ReturnType<typeof setTimeout> | undefined;

  get state() {
    return this.#state;
  }

  subscribe = (listener: () => void) => {
    this.#listeners.add(listener);
    return () => this.#listeners.delete(listener);
  };

  #set(patch: Partial<State>) {
    this.#state = { ...this.#state, ...patch };
    for (const listener of this.#listeners) listener();
  }

  /** Runs jobs in order. `busy` appears only if the job is slow enough to be noticed. */
  #run<T>(job: () => Promise<T>, busy?: string): Promise<T | undefined> {
    const next = this.#queue.then(async () => {
      const timer = busy ? setTimeout(() => this.#set({ busy }), 180) : undefined;
      try {
        return await job();
      } catch (error) {
        const crash = error instanceof EngineFailure ? error.message : String(error);
        this.#set({ phase: 'crashed', crash, running: null });
        return undefined;
      } finally {
        clearTimeout(timer);
        if (this.#state.busy) this.#set({ busy: null });
      }
    });
    this.#queue = next;
    return next;
  }

  // --- loading ---

  /** Loads the demo data and shows a scenario, then makes one change so that the chart has something to tell. */
  start(lines = this.#state.lines, scenario: Scenario = this.#state.scenario ?? FIRST) {
    this.stop();
    if (this.#state.phase === 'crashed') this.#client.restart();
    this.#set({ ...EMPTY, lines, scenario, sql: scenario.script });
    return this.#run(async () => {
      const schema = await this.#client.call<Schema>('demo', String(lines));
      this.#stream = new Stream(Object.fromEntries(schema.tables.map((t) => [t.name, t.rows])) as unknown as Sizes);
      this.#set({ schema });
      await this.#apply(scenario.script);
      await this.#openTable('positionen');
      this.#set({ phase: 'ready' });
    }).then(() => this.#firstChange());
  }

  #firstChange() {
    const action = this.#state.scenario?.actions[0];
    if (action && this.#state.phase === 'ready') return this.act(action);
  }

  choose(scenario: Scenario) {
    this.stop();
    this.#set({ scenario, sql: scenario.script, error: null, selected: null, log: [] });
    return this.#run(() => this.#apply(scenario.script), 'Baut die View').then(() => this.#firstChange());
  }

  // --- the view ---

  edit(sql: string) {
    this.#set({ sql });
    clearTimeout(this.#timer);
    this.#timer = setTimeout(() => this.check(), 220);
  }

  check() {
    const { sql } = this.#state;
    if (!sql.trim()) return this.#set({ error: null });
    return this.#run(async () => {
      const reply = await this.#client.call<{ ok: true } | Failed>('check', sql);
      // The text may have moved on while the engine was busy.
      if (sql === this.#state.sql) this.#set({ error: reply.ok ? null : translate(reply.error) });
    });
  }

  /** Runs the editor: a query becomes the view on the chart, anything else runs as a change. */
  submit() {
    const { sql } = this.#state;
    if (!sql.trim()) return;
    if (isQuery(sql) || viewNames(sql).length > 0) {
      return this.#run(async () => {
        const { scenario } = this.#state;
        if (!(await this.#apply(sql)) || !this.#state.view) return;
        if (sql.trim() !== scenario?.script.trim()) this.#set({ scenario: own(sql, this.#state.view, this.#read()) });
      }, 'Baut die View');
    }
    return this.change('Eigenes SQL', sql, { lift: true, fromEditor: true });
  }

  async #apply(sql: string): Promise<boolean> {
    const query = isQuery(sql);
    const text = sql.trim().replace(/;\s*$/, '');
    const checked = await this.#client.call<{ ok: true } | Failed>('check', sql);
    if (!checked.ok) return this.#fail(checked.error);
    const { views } = await this.#client.call<Schema>('schema');
    for (const view of views.toReversed()) await this.#client.call('execute', `DROP VIEW "${view.name}"`);
    const script = query ? `CREATE VIEW abfrage AS ${text}` : text;
    const built = await this.#client.call<Executed | Failed>('execute', script);
    if (!built.ok) {
      await this.#client.call('execute', this.#state.applied);
      const shift = query ? script.length - text.length - (sql.length - sql.trimStart().length) : 0;
      const { start, end } = built.error;
      return this.#fail(start === undefined || end === undefined ? built.error : { ...built.error, start: start - shift, end: end - shift });
    }
    const view = query ? 'abfrage' : (viewNames(sql).at(-1) ?? null);
    this.#set({ applied: script, view, error: null, selected: null, recomputeMs: null, log: [] });
    await this.#refresh();
    // Start from the top of a table this view reads, without the marks of earlier changes.
    const { table } = this.#state;
    const read = this.#read();
    const next = read.find((name) => name === table?.name) ?? read[0];
    if (table && next) await this.#openTable(next);
    await this.#measure();
    return true;
  }

  /** Base tables below the current view. */
  #read = () => this.#state.items.flatMap((i) => (i.size === 'table' && i.relation ? [i.relation.name] : []));

  #fail(error: EngineError): boolean {
    this.#set({ error: translate(error) });
    return false;
  }

  /** Evaluates the views from scratch once, for the comparison above the chart. Stacked views add up. */
  async #measure() {
    let total = 0;
    for (const { sql } of this.#state.schema.views) {
      const reply = await this.#client.call<{ ok: true; ms: number } | Failed>('recompute', sql.replace(/^[^]*?\bas\b/i, ''));
      if (!reply.ok) return;
      total += reply.ms;
    }
    this.#set({ recomputeMs: total });
  }

  async #refresh(lift = false): Promise<void> {
    const schema = await this.#client.call<Schema>('schema');
    const { view } = this.#state;
    if (!view) return;
    const graphs: Graph[] = [];
    const collect = async (name: string) => {
      if (graphs.some((g) => g.name === name)) return;
      const graph = await this.#client.call<Graph>('graph', name);
      for (const relation of graph.relations) if (relation.view) await collect(relation.name);
      graphs.push(graph);
    };
    await collect(view);
    const result = await this.#client.call<Page>('rows', `${view}\n0\n200`);
    this.#set({ schema, items: connect(graphs), base: graphs.at(-1)?.base_rows ?? 0, result });
    await this.#refreshTable(lift);
  }

  // --- changes ---

  async act(action: Action) {
    const sql = await this.#run(() =>
      action.sql((name, limit = 100) => this.#client.call<Page>('rows', `${name}\n0\n${limit}`)),
    );
    if (sql) return this.change(action.label, sql, { lift: true });
  }

  /** `lift` opens the changed table with the changed rows on top. Not for edits in place: the row would jump away. */
  change(title: string, sql: string, { lift = false, fromEditor = false } = {}): Promise<EngineError | null> {
    return this.#run(async () => {
      const reply = await this.#client.call<Executed | Failed>('execute', sql);
      if (!reply.ok) {
        if (fromEditor) this.#fail(reply.error);
        return translate(reply.error);
      }
      if (fromEditor) this.#set({ error: null });
      const changed = this.#state.schema.tables.filter((t) => reply.changed?.includes(t.name)).map((t) => t.name);
      const target = changed.at(-1);
      if (lift && target && !changed.includes(this.#state.table?.name ?? '')) await this.#openTable(target);
      await this.#refresh(lift);
      this.#record(title, sql, reply.ms - reply.search_ms, reply.search_ms);
      return null;
    }, 'Rechnet die Änderung').then((error) => error ?? null);
  }

  #record(title: string, sql: string, ms: number, search: number, pace: State['pace'] = 'manual') {
    const { items, base, log, wave } = this.#state;
    const entry: LogEntry = {
      id: ++this.#entries,
      time: new Date(),
      title,
      sql,
      touched: touchedRows(items),
      base,
      ms,
      search,
      changed: items.at(-1)?.delta != null,
    };
    this.#set({ log: [entry, ...log].slice(0, 60), wave: wave + 1, pace });
  }

  // --- stream ---

  run(speed: Speed) {
    if (this.#state.running === speed) return this.stop();
    const idle = this.#state.running === null;
    this.#set({ running: speed, rate: null });
    if (idle) void this.#loop();
  }

  stop() {
    this.#set({ running: null, rate: null });
  }

  async #loop() {
    let batch = 20;
    while (this.#state.running && this.#stream) {
      const speed = this.#state.running;
      const started = performance.now();
      const events = Array.from({ length: speed === 'max' ? batch : 1 }, () => (this.#stream as Stream).next());
      const last = events.at(-1);
      if (!last) return;
      await this.#run(async () => {
        const reply = await this.#client.call<Executed | Failed>('execute', events.map((e) => e.sql).join(';\n'));
        if (!reply.ok) throw new Error(reply.error.message);
        await this.#refresh();
        this.#record(speed === 'max' ? `Letzte von ${events.length} Änderungen` : last.title, last.sql, (reply.ms - reply.search_ms) / events.length, reply.search_ms / events.length, speed);
        if (speed === 'max' && this.#state.running) {
          const rate = events.length / Math.max(0.001, reply.ms / 1000);
          this.#set({ rate: this.#state.rate === null ? rate : this.#state.rate * 0.8 + rate * 0.2 });
          // About 40 ms of work per frame keeps the page responsive and still loads the engine.
          batch = Math.max(5, Math.min(4000, Math.round((batch * 40) / Math.max(1, reply.ms))));
        }
      });
      const pause = { slow: 1100, fast: 160, max: 60 }[speed];
      await new Promise((resolve) => setTimeout(resolve, Math.max(0, pause - (performance.now() - started))));
    }
  }

  // --- tables ---

  openTable(name: string) {
    return this.#run(() => this.#openTable(name));
  }

  #info(name: string): TableInfo | undefined {
    return this.#state.schema.tables.find((t) => t.name === name);
  }

  async #openTable(name: string) {
    const info = this.#info(name);
    if (!info) return;
    const page = await this.#client.call<Page>('rows', `${name}\n0\n${SHOWN}`);
    const editable = info.key.length === 1 && info.columns[0]?.name === info.key[0] && info.columns[0]?.type === 'INT';
    const rows = page.rows.map((cells, i) => ({ id: editable ? (cells[0] ?? '') : `#${i}`, cells, changed: new Map(), fresh: false }));
    this.#set({ table: { name, columns: page.columns, total: page.total, editable, rows } });
  }

  /** Brings the visible rows up to date; new rows of the last change come in on top. */
  async #refreshTable(lift: boolean) {
    const { table, items } = this.#state;
    if (!table) return;
    if (!table.editable) return this.#openTable(table.name);
    const known = new Set(table.rows.map((r) => r.id));
    const delta = items.find((i) => i.relation?.name === table.name)?.delta;
    const rowsOf = (sign: number) => new Map((delta?.rows ?? []).flatMap(([w, cells]): [string, Cell[]][] => (w * sign > 0 && cells[0] ? [[cells[0], cells]] : [])));
    const [added, removed] = [rowsOf(1), rowsOf(-1)];
    const fresh = new Set([...added.keys()].filter((id) => !removed.has(id)));
    // A change to most of the table is visible anyway; lifting its first rows would only shuffle them.
    const lifted = lift && (delta?.plus ?? 0) < table.total / 2 ? [...added.keys(), ...removed.keys()].slice(0, 10) : [...fresh].filter((id) => !known.has(id));
    const ids = [...new Set([...lifted, ...table.rows.map((r) => r.id)])].slice(0, SHOWN + 10);
    const page = await this.#client.call<{ total: number; rows: (Cell[] | null)[] }>('find', `${table.name}\n${ids.join(',')}`);
    const before = new Map(table.rows.map((r) => [r.id, r.cells]));
    const rows = ids.flatMap((id, i): TableRow[] => {
      const cells = page.rows[i];
      if (!cells) return [];
      const old = removed.get(id) ?? before.get(id);
      const changed = new Map(cells.flatMap((c, k): [number, Cell][] => (old && old[k] !== c ? [[k, old[k] ?? null]] : [])));
      return [{ id, cells, changed, fresh: fresh.has(id) }];
    });
    this.#set({ table: { ...table, total: page.total, rows } });
  }

  /** Puts one row on top of the table. Resolves to false if there is no such row. */
  async jump(id: string): Promise<boolean> {
    const found = await this.#run(async () => {
      const { table } = this.#state;
      if (!table) return false;
      const page = await this.#client.call<{ rows: (Cell[] | null)[] }>('find', `${table.name}\n${id}`);
      const cells = page.rows[0];
      if (!cells) return false;
      const row: TableRow = { id, cells, changed: new Map(), fresh: true };
      this.#set({ table: { ...table, rows: [row, ...table.rows.filter((r) => r.id !== id)] } });
      return true;
    });
    return found ?? false;
  }

  select(id: string | null) {
    this.#set({ selected: id });
  }

  /** What an operator keeps, for the inspector. */
  inspect(view: string, index: number): Promise<Pick<Graph['nodes'][number], 'columns'> & { rows: [number, Cell[]][] }> {
    return this.#client.call('state', `${view}\n${index}`);
  }
}

export const session = new Session();
export const useSession = () => useSyncExternalStore(session.subscribe, () => session.state);
