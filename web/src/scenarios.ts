import { quote } from './format.ts';
import type { Cell, Page } from './engine/types';

/** Reads the current rows of a view or table. */
export type Peek = (name: string, limit?: number) => Promise<Page>;

export interface Action {
  label: string;
  /** Builds the statement from what is on screen right now. Null if there is nothing to change. */
  sql: (peek: Peek) => Promise<string | null>;
}

export interface Scenario {
  id: string;
  title: string;
  question: string;
  /** Lower views first; the last statement is the view on the chart. */
  script: string;
  /** Name of the view on the chart. */
  view: string;
  actions: Action[];
}

/** Well above every generated id and those of the change stream. */
let lastId = 5_000_000;
const freshId = () => ++lastId;

const raiseAll: Action = {
  label: 'Alle Preise +1 %',
  sql: async () => 'UPDATE positionen SET preis = preis * 1.01',
};

/** The first value of a named column on the page. */
function first(page: Page, column: string, row = 0): Cell {
  const i = page.columns.findIndex((c) => c.name === column);
  return page.rows[row]?.[i] ?? null;
}

export const SCENARIOS: Scenario[] = [
  {
    id: 'region',
    title: 'Umsatz je Region',
    question: 'Eine Position ändert sich. Welche Region ist betroffen?',
    view: 'umsatz_je_region',
    script: `CREATE OR REPLACE VIEW umsatz_je_region AS
SELECT region,
       SUM(menge * p.preis) AS umsatz,
       COUNT(*) AS positionen
FROM positionen p
JOIN bestellungen b ON b.id = p.bestellung_id
JOIN kunden k ON k.id = b.kunde_id
WHERE status <> 'storniert'
GROUP BY region
ORDER BY umsatz DESC`,
    actions: [
      {
        label: 'Eine Menge erhöhen',
        sql: async (peek) => {
          // A line of a cancelled order would change nothing in the result.
          const orders = await peek('bestellungen', 40);
          const valid = new Set(orders.rows.filter((r) => r[3] !== 'storniert').map((r) => r[0]));
          const lines = (await peek('positionen', 40)).rows.filter((r) => valid.has(r[1] ?? null));
          const line = lines[Math.floor(Math.random() * lines.length)];
          return line ? `UPDATE positionen SET menge = menge + 10 WHERE id = ${line[0]}` : null;
        },
      },
      {
        label: 'Kunden umziehen lassen',
        sql: async (peek) => {
          const customers = await peek('kunden', 1);
          const id = first(customers, 'id');
          const target = first(customers, 'region') === 'Küste' ? 'Nord' : 'Küste';
          return id && `UPDATE kunden SET region = ${quote(target)} WHERE id = ${id}`;
        },
      },
      raiseAll,
    ],
  },
  {
    id: 'top',
    title: 'Top 10 Kunden',
    question: 'Der Erste storniert alles. Wer rückt nach?',
    view: 'top_kunden',
    script: `CREATE OR REPLACE VIEW top_kunden AS
SELECT k.id, k.name, SUM(menge * p.preis) AS umsatz
FROM positionen p
JOIN bestellungen b ON b.id = p.bestellung_id
JOIN kunden k ON k.id = b.kunde_id
WHERE status <> 'storniert'
GROUP BY k.id, k.name
ORDER BY umsatz DESC, k.id
LIMIT 10`,
    actions: [
      {
        label: 'Platz 1 storniert alles',
        sql: async (peek) => {
          const id = first(await peek('top_kunden', 1), 'id');
          return id && `UPDATE bestellungen SET status = 'storniert' WHERE kunde_id = ${id}`;
        },
      },
      {
        label: 'Großauftrag für Platz 10',
        sql: async (peek) => {
          const id = first(await peek('top_kunden', 10), 'id', 9);
          if (!id) return null;
          const key = freshId();
          return `BEGIN;
INSERT INTO bestellungen VALUES (${key}, ${id}, '2026-12-24', 'bezahlt');
INSERT INTO positionen VALUES (${key}, ${key}, 3, 500, 1890.00);
COMMIT`;
        },
      },
      raiseAll,
    ],
  },
  {
    id: 'missing',
    title: 'Kunden ohne Bestellung',
    question: 'Wer hat noch nie bestellt? Mit der ersten Bestellung verschwindet er.',
    view: 'ohne_bestellung',
    script: `CREATE OR REPLACE VIEW ohne_bestellung AS
SELECT k.id, k.name, k.region
FROM kunden k
LEFT JOIN bestellungen b ON b.kunde_id = k.id
WHERE b.id IS NULL
ORDER BY k.id`,
    actions: [
      {
        label: 'Erste Bestellung anlegen',
        sql: async (peek) => {
          const id = first(await peek('ohne_bestellung', 1), 'id');
          if (!id) return null;
          const key = freshId();
          return `INSERT INTO bestellungen VALUES (${key}, ${id}, '2026-12-24', 'offen')`;
        },
      },
      {
        label: 'Alle Bestellungen eines Kunden löschen',
        sql: async (peek) => {
          const id = first(await peek('bestellungen', 1), 'kunde_id');
          return id && `DELETE FROM bestellungen WHERE kunde_id = ${id}`;
        },
      },
    ],
  },
  {
    id: 'extremes',
    title: 'Kleinster und größter Posten',
    question: 'Die größten Posten werden gelöscht. Was ist jetzt der größte?',
    view: 'spannweite',
    script: `CREATE OR REPLACE VIEW spannweite AS
SELECT warengruppe,
       MIN(menge * p.preis) AS kleinster,
       MAX(menge * p.preis) AS groesster,
       AVG(menge * p.preis) AS schnitt
FROM positionen p
JOIN produkte a ON a.id = p.produkt_id
GROUP BY warengruppe
ORDER BY groesster DESC`,
    actions: [
      {
        label: 'Größte Posten löschen',
        sql: async (peek) => {
          const max = first(await peek('spannweite', 1), 'groesster');
          return max && `DELETE FROM positionen WHERE menge * preis = ${max}`;
        },
      },
      raiseAll,
    ],
  },
  {
    id: 'running',
    title: 'Laufende Summe je Monat',
    question: 'Ändert sich der Januar, verschieben sich alle Monate danach.',
    view: 'kumuliert',
    script: `CREATE OR REPLACE VIEW kumuliert AS
SELECT monat, umsatz,
       SUM(umsatz) OVER (ORDER BY monat) AS kumuliert,
       umsatz - LAG(umsatz) OVER (ORDER BY monat) AS zum_vormonat
FROM (
  SELECT date_trunc('month', datum) AS monat,
         SUM(menge * preis) AS umsatz
  FROM bestellungen b
  JOIN positionen p ON p.bestellung_id = b.id
  GROUP BY date_trunc('month', datum)
) m
ORDER BY monat`,
    actions: [
      {
        label: 'Umsatz im Januar erhöhen',
        sql: async (peek) => {
          const id = first(await peek('bestellungen', 1), 'id');
          return id && `UPDATE positionen SET menge = menge + 100 WHERE bestellung_id = ${id}`;
        },
      },
      raiseAll,
    ],
  },
  {
    id: 'stacked',
    title: 'View auf View',
    question: 'kundenumsatz rechnet. groessenklassen bekommt nur noch die Änderung.',
    view: 'groessenklassen',
    script: `CREATE OR REPLACE VIEW kundenumsatz AS
SELECT b.kunde_id, SUM(menge * preis) AS umsatz
FROM positionen p
JOIN bestellungen b ON b.id = p.bestellung_id
GROUP BY b.kunde_id;

CREATE OR REPLACE VIEW groessenklassen AS
SELECT CASE WHEN umsatz >= 250000 THEN 'A'
            WHEN umsatz >= 50000 THEN 'B'
            ELSE 'C' END AS klasse,
       COUNT(*) AS kunden,
       SUM(umsatz) AS umsatz
FROM kundenumsatz
GROUP BY CASE WHEN umsatz >= 250000 THEN 'A'
              WHEN umsatz >= 50000 THEN 'B'
              ELSE 'C' END
ORDER BY klasse`,
    actions: [
      {
        label: 'Einen Kunden nach A heben',
        sql: async (peek) => {
          const page = await peek('kundenumsatz', 5000);
          const small = page.rows.find((r) => Number(r[1]) < 250_000);
          if (!small) return null;
          const key = freshId();
          return `BEGIN;
INSERT INTO bestellungen VALUES (${key}, ${small[0]}, '2026-12-24', 'offen');
INSERT INTO positionen VALUES (${key}, ${key}, 7, 1000, 499.00);
COMMIT`;
        },
      },
      raiseAll,
    ],
  },
];

/** One change per table, for queries of the reader's own. */
const GENERAL: Record<string, Action | undefined> = {
  positionen: SCENARIOS[0]?.actions[0],
  bestellungen: {
    label: 'Eine Bestellung stornieren',
    sql: async (peek) => {
      const open = (await peek('bestellungen')).rows.find((r) => r[3] !== 'storniert');
      return open ? `UPDATE bestellungen SET status = 'storniert' WHERE id = ${open[0]}` : null;
    },
  },
  kunden: SCENARIOS[0]?.actions[1],
  produkte: {
    label: 'Ein Produkt teurer machen',
    sql: async (peek) => {
      const id = first(await peek('produkte', 1), 'id');
      return id && `UPDATE produkte SET preis = preis + 10 WHERE id = ${id}`;
    },
  },
};

/** A query of the reader's own, with the changes that can reach it: `tables` are the ones it reads. */
export const own = (script: string, view: string, tables: string[]): Scenario => ({
  id: 'own',
  title: 'Deine Abfrage',
  question: 'Deine Abfrage. Ändere etwas und schau, was davon ankommt.',
  view,
  script,
  actions: Object.entries(GENERAL).flatMap(([table, action]) => (action && tables.includes(table) ? [action] : [])),
});
