import { readFileSync } from 'node:fs';
import { describe, expect, test } from 'vitest';
import type { Executed, Failed, Graph, Page, Schema } from './engine/types';
import { type Engine, instantiate } from './engine/wasm';
import { type Peek, SCENARIOS } from './scenarios';
import { type Sizes, Stream } from './stream';

async function demo(lines: number): Promise<{ engine: Engine; peek: Peek }> {
  const engine = await instantiate(readFileSync('public/undertow.wasm'));
  engine.call('demo', String(lines));
  return { engine, peek: async (name, limit = 100) => engine.call('rows', `${name}\n0\n${limit}`) as Page };
}

const touched = (graph: Graph) => graph.nodes.reduce((sum, n) => sum + (n.in ?? 0) + (n.probed ?? 0), 0);

describe.each(SCENARIOS)('$title', (scenario) => {
  test('every action changes the result', async () => {
    const { engine, peek } = await demo(Number(process.env.LINES ?? 6000));
    const built = engine.call('execute', scenario.script) as Executed | Failed;
    expect(built).toMatchObject({ ok: true });
    expect((await peek(scenario.view)).total).toBeGreaterThan(0);
    for (const action of scenario.actions) {
      const before = await peek(scenario.view, 5000);
      const sql = await action.sql(peek);
      expect(sql, action.label).not.toBeNull();
      const done = engine.call('execute', sql ?? '') as Executed;
      expect(done, action.label).toMatchObject({ ok: true });
      const graph = engine.call('graph', scenario.view) as Graph;
      if (process.env.DUMP) console.log(`${action.label}: ${done.ms} ms, ${touched(graph)} of ${graph.base_rows}`);
      expect((await peek(scenario.view, 5000)).rows, action.label).not.toEqual(before.rows);
    }
    if (process.env.DUMP) {
      const graph = engine.call('graph', scenario.view) as Graph;
      console.log(graph.relations.map((r, i) => `${-1 - i} ${r.name} ${r.rows}`).join('\n'));
      console.log(graph.nodes.map((n, i) => `${i} ${n.kind} | ${n.label} | ${n.inputs} | ${n.state_rows}`).join('\n'));
    }
  });
});

test('the change stream only produces valid statements that reach the views', async () => {
  const { engine, peek } = await demo(3000);
  engine.call('execute', SCENARIOS[0]?.script ?? '');
  const { tables } = engine.call('schema', '') as Schema;
  const sizes = Object.fromEntries(tables.map((t) => [t.name, t.rows])) as unknown as Sizes;
  const stream = new Stream(sizes);
  const before = await peek('umsatz_je_region');
  for (let i = 0; i < 500; i++) {
    const event = stream.next();
    expect(engine.call('execute', event.sql), event.sql).toMatchObject({ ok: true });
  }
  expect((await peek('umsatz_je_region')).rows).not.toEqual(before.rows);
});
