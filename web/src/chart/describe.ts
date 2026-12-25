import type { GraphNode, OperatorKind } from '../engine/types';

export interface Description {
  title: string;
  /** Condition, columns or order; may be empty. */
  detail: string;
  /** One sentence for the inspector. */
  explain: string;
}

const JOINS: Record<string, [string, string]> = {
  Inner: ['Join', 'Sucht zu jeder geänderten Zeile die Partner auf der anderen Seite. Den Rest der Tabelle fasst er nicht an.'],
  Left: ['Left Join', 'Wie ein Join, behält aber Zeilen ohne Partner. Kommt der erste Partner, verschwindet die leere Zeile wieder.'],
  Right: ['Right Join', 'Wie ein Left Join, nur mit vertauschten Seiten.'],
  Full: ['Full Join', 'Behält Zeilen ohne Partner von beiden Seiten.'],
  Semi: ['Kommt vor', 'Lässt eine Zeile durch, sobald es auf der anderen Seite mindestens einen Partner gibt.'],
  Anti: ['Kommt nicht vor', 'Lässt eine Zeile nur durch, solange es auf der anderen Seite keinen Partner gibt.'],
};

const PLAIN: Record<Exclude<OperatorKind, 'join'>, [string, string]> = {
  filter: ['Filter', 'Prüft nur die geänderten Zeilen. Er muss sich nichts merken.'],
  map: ['Filter', 'Prüft nur die geänderten Zeilen. Er muss sich nichts merken.'],
  project: ['Spalten', 'Rechnet Spalten aus und wirft weg, was keiner mehr braucht.'],
  union: ['Union All', 'Legt zwei Änderungen übereinander.'],
  index: ['Index', 'Merkt sich die Zeilen, nach dem Join-Schlüssel sortiert. Darum muss der Join nie die ganze Tabelle lesen.'],
  aggregate: ['Gruppieren', 'Kennt den Stand jeder Gruppe und rechnet nur die Gruppen neu, die sich geändert haben.'],
  distinct: ['Distinct', 'Zählt, wie oft jede Zeile vorkommt. Weiter geht nur das erste Auftauchen und das letzte Verschwinden.'],
  set: ['Mengenvergleich', 'Zählt jede Zeile auf beiden Seiten und vergleicht nur die geänderten.'],
  topk: ['Top', 'Hält alle Kandidaten sortiert. Fällt einer raus, rückt der nächste sofort nach.'],
  window: ['Fenster', 'Rechnet die Partition neu, in der sich etwas geändert hat. Ohne PARTITION BY ist das die ganze Liste.'],
  output: ['Ergebnis', 'Das fertige Ergebnis der View. Es liegt bereit, eine Abfrage muss es nur lesen.'],
  constant: ['Konstante', 'Eine feste Zeile.'],
};

/** Engine expressions in short, readable form. */
export function readable(text: string): string {
  return text
    .replace(/\bcase when .* end\b/g, 'CASE …')
    .replace(/\btrunc(month|year|quarter)\(([^)]*)\)/g, (_, unit: string, arg: string) => {
      const german: Record<string, string> = { month: 'Monat', year: 'Jahr', quarter: 'Quartal' };
      return `${german[unit]} von ${arg}`;
    })
    .replaceAll(' * ', ' × ')
    .replaceAll('<>', '≠')
    .replaceAll('>=', '≥')
    .replaceAll('<=', '≤');
}

export function describe(node: GraphNode, view: string): Description {
  if (node.kind === 'join') {
    const [kind = 'Inner', ...condition] = node.label.split('|');
    const [title, explain] = JOINS[kind] ?? ['Join', JOINS.Inner?.[1] ?? ''];
    return { title, detail: readable(condition.join('|')), explain };
  }
  const [title, explain] = PLAIN[node.kind];
  switch (node.kind) {
    case 'aggregate': {
      const at = node.label.lastIndexOf(' by ');
      const aggregates = at < 0 ? node.label : node.label.slice(0, at);
      return {
        title: at < 0 ? 'Zusammenfassen' : title,
        detail: readable(at < 0 ? aggregates : `je ${node.label.slice(at + 4)}: ${aggregates}`),
        explain,
      };
    }
    case 'topk': {
      const match = /^(\S+)(?: after (\d+))? by (.+)$/.exec(node.label);
      if (!match) return { title, detail: node.label, explain };
      return { title: match[1] === 'all' ? 'Sortieren' : `Top ${match[1]}`, detail: `nach ${readable(match[3] ?? '')}`, explain };
    }
    case 'index':
      return { title, detail: node.label.replace(/^by /, 'nach '), explain };
    case 'map':
    case 'filter':
      return { title, detail: readable(node.label.split(' → ')[0] ?? node.label), explain };
    case 'output':
      return { title: view, detail: '', explain };
    default:
      return { title, detail: readable(node.label), explain };
  }
}
