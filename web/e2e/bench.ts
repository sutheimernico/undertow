/**
 * Benchmark of the WASM engine in Chromium: `node e2e/bench.ts <result.json> [lines] [updates]`. Needs a running server.
 * Every view gets the event stream of the workbench. Times are whole engine calls, so they include finding the rows
 * and the JSON reply, but not the message to the worker or drawing.
 */
import { writeFileSync } from 'node:fs';
import os from 'node:os';
import { chromium } from '@playwright/test';
import { OPS } from '../src/engine/types.ts';
import { SCENARIOS } from '../src/scenarios.ts';
import { Stream } from '../src/stream.ts';

const [file = 'bench.json', lines = '120000', updates = '2000'] = process.argv.slice(2);
const started = { load: os.loadavg(), free_mb: Math.round(os.freemem() / 2 ** 20), at: new Date().toISOString() };

/** Same events in every run. */
function seeded(seed: number) {
  let state = seed;
  return () => {
    state = (Math.imul(state, 1664525) + 1013904223) >>> 0;
    return state / 2 ** 32;
  };
}

const browser = await chromium.launch();
const page = await browser.newPage();
await page.goto('http://127.0.0.1:5310/icon.svg');
const views = [];
for (const { id, script, view } of SCENARIOS) {
  const n = Number(lines);
  const sizes = { kunden: Math.max(1, Math.floor(n / 100)), produkte: 240, bestellungen: Math.floor(n / 3), positionen: n };
  const stream = new Stream(sizes, seeded(7));
  const events = Array.from({ length: Number(updates) }, () => stream.next().sql);
  const result = await page.evaluate(
    async ({ ops, lines, script, view, events }) => {
      const bytes = await (await fetch('/undertow.wasm')).arrayBuffer();
      const host = { now: () => performance.now(), panic: () => {} };
      // The raw interface, see src/engine/wasm.ts.
      const x = (await WebAssembly.instantiate(bytes, { host })).instance.exports as any;
      const call = (op: number, input: string) => {
        const data = new TextEncoder().encode(input);
        const ptr = x.ut_alloc(data.length);
        new Uint8Array(x.memory.buffer, ptr, data.length).set(data);
        const packed = BigInt.asUintN(64, x.ut_call(op, ptr, data.length));
        x.ut_free(ptr, data.length);
        const [at, len] = [Number(packed >> 32n), Number(packed & 0xffffffffn)];
        const reply = JSON.parse(new TextDecoder().decode(new Uint8Array(x.memory.buffer, at, len)));
        x.ut_free(at, len);
        if (reply.ok === false) throw new Error(JSON.stringify(reply));
        return reply;
      };
      const timed = (run: () => unknown) => {
        const start = performance.now();
        run();
        return performance.now() - start;
      };
      call(ops.demo, lines);
      const tables = x.memory.buffer.byteLength;
      const build = timed(() => call(ops.execute, script));
      const memory = x.memory.buffer.byteLength;
      const query = script.slice(script.toUpperCase().lastIndexOf('CREATE OR REPLACE VIEW')).replace(/^[^]*?\bAS\b/i, '');
      const recompute = Math.min(...[1, 2, 3].map(() => timed(() => call(ops.recompute, query))));
      const times = events.map((sql) => timed(() => call(ops.execute, sql))).sort((a, b) => a - b);
      const bulk = timed(() => call(ops.execute, 'UPDATE positionen SET preis = preis * 1.01'));
      return { view, build, recompute, bulk, tables, memory, times };
    },
    { ops: OPS, lines, script, view, events },
  );
  const { times, ...rest } = result;
  const at = (q: number) => Number((times[Math.min(times.length - 1, Math.floor(times.length * q))] ?? 0).toFixed(3));
  const round = (ms: number) => Number(ms.toFixed(1));
  views.push({
    id,
    view,
    build_ms: round(rest.build),
    recompute_ms: round(rest.recompute),
    single_change_ms: { p50: at(0.5), p99: at(0.99), max: at(1) },
    all_prices_change_ms: round(rest.bulk),
    memory_mb: Math.round(rest.memory / 2 ** 20),
  });
  console.log(JSON.stringify(views.at(-1)));
}
const command = `node e2e/bench.ts ${process.argv.slice(2).join(' ')}`;
writeFileSync(file, `${JSON.stringify({ command, browser: `Chromium ${browser.version()}`, cpu: os.cpus()[0]?.model, lines: Number(lines), updates: Number(updates), machine: started, limit: process.env.CPU_LIMIT ?? 'none', views }, null, 2)}\n`);
await browser.close();
