import { readFileSync } from 'node:fs';
import { beforeAll, expect, test } from 'vitest';
import type { Failed } from './engine/types';
import { type Engine, instantiate } from './engine/wasm';
import { translate } from './errors';

let engine: Engine;

beforeAll(async () => {
  engine = await instantiate(readFileSync('public/undertow.wasm'));
  engine.call('demo', '300');
  engine.call('execute', 'CREATE VIEW v AS SELECT id FROM kunden');
});

const BROKEN = [
  'SELECT CAST(123.45 AS DECIMAL(3,2))',
  "SELECT DATE '9999-12-31' + 400",
  'CREATE OR REPLACE VIEW v AS SELECT * FROM v WHERE id > 1',
  'INSERT INTO kunden (id, id) VALUES (1, 2)',
  'SELECT * FROM kunden k WHERE EXISTS (SELECT 1 FROM produkte WHERE k.id IN (SELECT id FROM bestellungen))',
  'SELECT count(*) FROM bestellungen a, bestellungen b, bestellungen c, bestellungen d, bestellungen e, bestellungen f, bestellungen g',
  'SELCT * FROM kunden',
  'SELECT * FORM kunden',
  'SELECT FROM kunden',
  'SELECT * FROM kunde',
  'SELECT nmae FROM kunden',
  'SELECT x.name FROM kunden',
  'SELECT id FROM kunden, produkte',
  'SELECT region, count(*) FROM kunden',
  'SELECT * FROM kunden WHERE count(*) > 1',
  'SELECT * FROM kunden WHERE name',
  "SELECT * FROM bestellungen WHERE datum > '2026-13-01'",
  'SELECT name + 1 FROM kunden',
  'SELECT * FROM kunden WHERE name = 5',
  'SELECT sum(preis / 2) FROM produkte',
  'SELECT sum(name) FROM kunden',
  'SELECT sum(sum(menge)) FROM positionen',
  "SELECT 'offen",
  'SELECT "offen',
  'SELECT /* x',
  'SELECT 1a',
  'SELECT ?',
  'SELECT id FROM kunden k JOIN produkte p',
  'SELECT id FROM kunden JOIN kunden ON id = id',
  'SELECT id FROM kunden UNION SELECT id, name FROM produkte',
  'SELECT id FROM kunden UNION SELECT name FROM produkte',
  'SELECT * FROM kunden WHERE id NOT IN (SELECT kunde_id FROM bestellungen)',
  'SELECT * FROM kunden WHERE id IN (SELECT kunde_id FROM bestellungen) OR id = 1',
  'SELECT (SELECT id FROM kunden)',
  'SELECT row_number() FROM kunden',
  'SELECT row_number() OVER () FROM kunden',
  'SELECT * FROM kunden WHERE rank() OVER (ORDER BY id) = 1',
  'SELECT upper(id) FROM kunden',
  'SELECT uper(name) FROM kunden',
  'SELECT round(name) FROM kunden',
  'SELECT coalesce(id, name) FROM kunden',
  'SELECT * FROM kunden LIMIT x',
  'SELECT * FROM kunden LIMIT 1.5',
  'SELECT * FROM kunden ORDER BY 9',
  'SELECT * FROM (SELECT 1)',
  'SELECT * FROM order',
  'SELECT DISTINCT name FROM kunden ORDER BY region',
  'SELECT CAST(name AS DATUM) FROM kunden',
  'SELECT CAST(datum AS INT) FROM bestellungen',
  'WITH RECURSIVE a AS (SELECT 1) SELECT * FROM a',
  'SELECT id FROM kunden WHERE',
  'SELECT *',
  'SELECT menge LIKE 5 FROM positionen',
  'INSERT INTO kunden VALUES (1)',
  "INSERT INTO kunden VALUES (1, 'a', 'b', 'c')",
  'INSERT INTO kunden VALUES (NULL, NULL, NULL, NULL)',
  "UPDATE produkte SET preis = 'viel'",
  'UPDATE produkte SET preis = 99999999999',
  'UPDATE produkte SET pries = 1',
  'UPDATE v SET id = 1',
  'DROP TABLE kunden',
  'DROP VIEW w',
  'CREATE VIEW v AS SELECT 1',
  'CREATE TABLE t (a INT, a INT)',
  'COMMIT',
  'BEGIN; BEGIN',
  'BEGIN; SELECT 1',
];

test.each(BROKEN)('speaks German about: %s', (sql) => {
  const reply = engine.call('execute', sql) as Failed;
  expect(reply.ok, 'the engine must reject this').toBe(false);
  const german = translate(reply.error);
  expect(german.translated, `${reply.error.message} / ${reply.error.hint}`).toBe(true);
  expect(german.start).toBeTypeOf('number');
});
