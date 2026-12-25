import type { EngineError } from './engine/types';

/**
 * The engine reports in English; the workbench speaks German. Patterns are tried in order, `$1` inserts a match.
 * `errors.test.ts` runs a corpus of broken queries through the real engine and fails on anything untranslated.
 */
const MESSAGES: [RegExp, string][] = [
  [/^Expected (.+), found the end of the text$/, 'Hier fehlt noch $1'],
  [/^Expected (.+), found (`[^]+`)$/, 'Erwartet: $1. Da steht: $2'],
  [/^Expected (.+) without decimals$/, 'Hier muss eine ganze Zahl stehen'],
  [/^Unknown statement `(.+)`$/, '„$1“ ist kein SQL-Befehl'],
  [/^Unexpected character `(.+)`$/, 'Das Zeichen „$1“ gehört hier nicht hin'],
  [/^Text is never closed$/, 'Der Text ist nicht geschlossen'],
  [/^Name is never closed$/, 'Der Name ist nicht geschlossen'],
  [/^Comment is never closed$/, 'Der Kommentar ist nicht geschlossen'],
  [/^A number runs into a letter$/, 'Zahl und Buchstabe kleben aneinander'],
  [/^SELECT has no columns$/, 'Nach SELECT fehlen die Spalten'],
  [/^Unknown type `(.+)`$/, 'Den Typ „$1“ gibt es nicht'],
  [/^Expected a type$/, 'Hier fehlt ein Datentyp'],
  [/nested too deeply|expression is too long|^Too many/, 'Die Abfrage ist zu tief verschachtelt'],
  [/^Recursive CTEs are not supported$/, 'Rekursive CTEs kann undertow nicht'],
  [/^This window frame is not supported$/, 'Diesen Fensterrahmen kann undertow nicht'],
  [/^Unknown table or view `(.+)`$/, 'Tabelle oder View „$1“ gibt es nicht'],
  [/^Unknown table `(.+)`$/, 'Die Tabelle „$1“ gibt es nicht'],
  [/^Unknown view `(.+)`$/, 'Die View „$1“ gibt es nicht'],
  [/^Unknown column `(.+)`$/, 'Die Spalte „$1“ gibt es nicht'],
  [/^`(.+)` has no column `(.+)`$/, '„$1“ hat keine Spalte „$2“'],
  [/^Unknown function `(.+)`$/, 'Die Funktion „$1“ gibt es nicht'],
  [/^`(.+)` exists in more than one table$/, '„$1“ gibt es in mehreren Tabellen'],
  [/^`(.+)` is neither grouped nor aggregated$/, '„$1“ ist weder gruppiert noch zusammengefasst'],
  [/^(\w+)\(\) is not allowed in (.+)$/, '$1() geht nicht in $2'],
  [/^Window functions are not allowed in (.+)$/, 'Fensterfunktionen gehen nicht in $1'],
  [/^Aggregates cannot be nested$/, 'Aggregate lassen sich nicht verschachteln'],
  [/^GROUP BY cannot contain an aggregate$/, 'In GROUP BY darf kein Aggregat stehen'],
  [/^(\w+)\(\) over DOUBLE is not supported$/, '$1() über DOUBLE rechnet undertow nicht'],
  [/^(\w+)\(\) needs numbers, not (.+)$/, '$1() braucht Zahlen, nicht $2'],
  [/^(\w+)\(\) needs a number, not (.+)$/, '$1() braucht eine Zahl, nicht $2'],
  [/^(\w+)\(\) needs (\S+) here, not (.+)$/, '$1() braucht hier $2, nicht $3'],
  [/^(\w+)\(\) needs a window$/, '$1() braucht ein Fenster'],
  [/^(\w+)\(\) needs ORDER BY in its window$/, '$1() braucht ORDER BY im Fenster'],
  [/^(\w+)\(\) needs a column$/, '$1() braucht eine Spalte'],
  [/^(\w+)\(\) needs arguments$/, '$1() braucht Argumente'],
  [/^(\w+)\(\) takes one argument$/, '$1() nimmt genau ein Argument'],
  [/^(\w+)\(\) takes (.+) arguments, not (\d+)$/, '$1() nimmt $2 Argumente, nicht $3'],
  [/^(\w+)\(\*\) does not exist$/, '$1(*) gibt es nicht'],
  [/^`(.+)` is not an aggregate$/, '„$1“ ist kein Aggregat'],
  [/^`(.+)` is not a window function$/, '„$1“ ist keine Fensterfunktion'],
  [/^DISTINCT is not supported in window functions$/, 'DISTINCT geht nicht in Fensterfunktionen'],
  [/^Cannot compare (.+) with (.+)$/, '$1 lässt sich nicht mit $2 vergleichen'],
  [/^Cannot join (.+) with (.+)$/, '$1 und $2 lassen sich nicht verknüpfen'],
  [/^Cannot calculate with (.+) and (.+)$/, 'Mit $1 und $2 kann man nicht rechnen'],
  [/^Cannot calculate (.+) with (.+)$/, 'Mit $1 und $2 kann man nicht rechnen'],
  [/^Cannot convert (.+) to (.+)$/, '$1 lässt sich nicht in $2 umwandeln'],
  [/^Cannot negate (.+)$/, '$1 hat kein Vorzeichen'],
  [/^(.+) needs a condition, but this is (.+)$/, '$1 braucht eine Bedingung, das hier ist $2'],
  [/^(.+) mixes (.+) and (.+)$/, '$1 mischt $2 und $3'],
  [/^LIKE works on TEXT, not (.+)$/, 'LIKE vergleicht nur Text, nicht $1'],
  [/^\|\| joins TEXT values$/, '|| verbindet nur Texte'],
  [/^`\/\/` divides whole numbers$/, '// teilt nur ganze Zahlen'],
  [/^There is no column (\S+); the list has (\d+)$/, 'Spalte Nummer $1 gibt es nicht, die Liste hat $2'],
  [/^The name `(.+)` is used twice in FROM$/, 'Der Name „$1“ kommt in FROM zweimal vor'],
  [/^The (left|right) side of the join has no column `(.+)`$/, 'Die Spalte „$2“ fehlt auf einer Seite des Joins'],
  [/^`(.+)` is ambiguous on the (left|right) side of the join$/, '„$1“ ist auf einer Seite des Joins nicht eindeutig'],
  [/^Both sides need the same number of columns, but have (\d+) and (\d+)$/, 'Beide Seiten brauchen gleich viele Spalten, haben aber $1 und $2'],
  [/^Column `(.+)` is (.+) on one side and (.+) on the other$/, '„$1“ ist auf der einen Seite $2, auf der anderen $3'],
  [/^After UNION, EXCEPT or INTERSECT/, 'Nach UNION, EXCEPT oder INTERSECT geht nur die Sortierung nach Ergebnisspalten'],
  [/^With DISTINCT you can only sort/, 'Mit DISTINCT geht nur die Sortierung nach ausgewählten Spalten'],
  [/^EXISTS and IN \(SELECT/, 'EXISTS und IN (SELECT …) gehen nur als Bedingung in WHERE, mit AND verbunden'],
  [/^NOT IN \(SELECT/, 'NOT IN (SELECT …) kann undertow nicht'],
  [/subquery used as a value must return one column$/, 'Eine Unterabfrage als Wert darf nur eine Spalte haben'],
  [/subquery used as a value must return exactly one row$/, 'Eine Unterabfrage als Wert muss genau eine Zeile liefern'],
  [/subquery after IN must return one column$/, 'Die Unterabfrage nach IN darf nur eine Spalte haben'],
  [/^Subqueries .*(nested|supported)|combination of subqueries/, 'Diese Verschachtelung von Unterabfragen kann undertow nicht'],
  [/^`\*` needs a FROM$/, '* braucht ein FROM'],
  [/^`(.+)` is not a valid (.+)$/, '„$1“ ist kein gültiger Wert für $2'],
  [/^(\d+) column names for (\d+) columns$/, '$1 Spaltennamen für $2 Spalten'],
  [/^(\d+) values for (\d+) columns$/, '$1 Werte für $2 Spalten'],
  [/^Column `(.+)` is (.+), but the value is (.+)$/, '„$1“ ist $2, der Wert ist $3'],
  [/^Column `(.+)` is defined twice$/, 'Die Spalte „$1“ ist doppelt'],
  [/^`(.+)` already exists$/, '„$1“ gibt es schon'],
  [/^`(.+)` is used by view `(.+)`$/, '„$1“ wird von der View „$2“ gebraucht'],
  [/^`(.+)` is a view and cannot be changed directly$/, '„$1“ ist eine View, die lässt sich nicht direkt ändern'],
  [/^`(.+)` must not be NULL$/, '„$1“ darf nicht leer sein'],
  [/^(.+) does not fit `(.+)` \((.+)\)$/, '$1 passt nicht in „$2“ ($3)'],
  [/^(.+) does not fit (.+)$/, '$1 passt nicht in $2'],
  [/^A date is outside/, 'Das Datum liegt außerhalb der Jahre -9999 bis 9999'],
  [/^A calculated row is longer/, 'Eine berechnete Zeile wird länger als 1 MB'],
  [/^The same row comes up/, 'Dieselbe Zeile käme über eine Billion Mal vor'],
  [/^`(.+)` cannot be replaced by a query/, '„$1“ kann nicht durch eine Abfrage ersetzt werden, die „$1“ selbst liest'],
  [/^Column `(.+)` is listed twice$/, 'Die Spalte „$1“ steht zweimal da'],
  [/^A subquery inside a subquery/, 'Eine Unterabfrage in einer Unterabfrage kommt nur an die Spalten direkt um sie herum'],
  [/^`(.+)` already has a row with (.+)$/, 'In „$1“ gibt es schon eine Zeile mit $2'],
  [/^A row may hold at most/, 'Die Zeile ist zu lang'],
  [/more than 38 (digits|decimal places)/, 'Die Zahl hat mehr als 38 Stellen'],
  [/^Only INSERT, UPDATE and DELETE/, 'In einer Transaktion gehen nur INSERT, UPDATE und DELETE'],
  [/^A transaction is already open$/, 'Es läuft schon eine Transaktion'],
  [/^There is no open transaction$/, 'Es läuft keine Transaktion'],
  [/^DECIMAL needs 1 to 38 digits/, 'DECIMAL geht von 1 bis 38 Stellen'],
  [/^The offset must be/, 'Der Versatz muss eine feste ganze Zahl sein'],
  [/^date_trunc\(\) knows/, "date_trunc() kennt 'year', 'quarter' und 'month'"],
  [/^The unit must be a constant/, "Die Einheit muss fest sein, zum Beispiel 'month'"],
  [/^round\(\) needs a constant/, 'round() braucht 0 bis 15 als feste Stellenzahl'],
  [/^(\w+)\(\) with a default/, '$1() mit Ersatzwert kann undertow nicht'],
  [/^(\w+)\(\) takes neither \* nor FILTER$/, '$1() nimmt weder * noch FILTER'],
];

const HINTS: [RegExp, string][] = [
  [/^The transaction was rolled back/, 'Die ganze Transaktion ist zurückgenommen.'],
  [/^Use another name for the new view/, 'Gib der neuen View einen anderen Namen.'],
  [/^Did you mean `(.+)` instead of `(.+)`\?$/, 'Meinst du $1 statt „$2“?'],
  [/^Did you mean `(.+)`\?$/, 'Meinst du „$1“?'],
  [/^`(.+)` is a keyword/, '„$1“ ist ein SQL-Wort. Als Name in Anführungszeichen setzen: "$1"'],
  [/^Conditions on aggregates go into HAVING/, 'Bedingungen auf Summen gehören in HAVING.'],
  [/^Filter window results with QUALIFY/, 'Fensterergebnisse filterst du mit QUALIFY.'],
  [/^Add `(.+)` to GROUP BY or wrap it/, 'Nimm „$1“ in GROUP BY auf oder schreib max($1).'],
  [/^Say which one, for example `(.+)`\.$/, 'Sag welche, zum Beispiel $1.'],
  [/^Convert (one side|it) with CAST\((.+)\)\.$/, 'Wandle den Wert um: CAST($2).'],
  [/^Compare it with something/, 'Vergleiche es mit etwas, zum Beispiel … > 0.'],
  [/^Floating point sums drift/, 'Kommasummen driften beim Löschen. Nimm CAST(… AS DECIMAL(18,4)).'],
  [/^It returns nothing as soon as/, 'Ein einziges NULL in der Unterabfrage leert das Ergebnis. Nimm NOT EXISTS.'],
  [/^Aggregate without GROUP BY/, 'Zum Beispiel (SELECT max(x) FROM t).'],
  [/^Aggregate in a subquery first/, 'Rechne das innere Aggregat in einer Unterabfrage.'],
  [/^Give one of them an alias, for example `(.+)`\.$/, 'Gib einem einen Alias, zum Beispiel $1.'],
  [/^Use CROSS JOIN/, 'Für alle Kombinationen nimm CROSS JOIN.'],
  [/^Dates look like/, "Daten schreibt man '2026-12-25'."],
  [/^Write `\*` or a column list/, 'Schreib * oder eine Spaltenliste.'],
  [/^Write `(.+)`\.$/, 'Schreib $1.'],
  [/^Without an order/, 'Ohne Reihenfolge wäre das Ergebnis Zufall.'],
  [/^Frames end at CURRENT ROW/, 'Rahmen enden an der aktuellen Zeile oder umfassen alles.'],
  [/^Names cannot start with a digit/, 'Namen dürfen nicht mit einer Ziffer anfangen.'],
  [/^Add a closing (.)\.$/, 'Es fehlt ein $1 am Ende.'],
  [/^Add `\*\/`\.$/, 'Es fehlt */ am Ende.'],
  [/^For example INT/, 'Zum Beispiel INT, DECIMAL(12,2), TEXT oder DATE.'],
  [/^Drop `(.+)` first/, 'Lösche zuerst „$1“.'],
  [/^Change the tables below/, 'Ändere die Tabellen darunter.'],
  [/^Use CREATE OR REPLACE VIEW/, 'Nimm CREATE OR REPLACE VIEW oder einen anderen Namen.'],
  [/^COMMIT or ROLLBACK first/, 'Erst COMMIT oder ROLLBACK.'],
  [/^Join against the subquery/, 'Verknüpfe stattdessen mit der Unterabfrage.'],
  [/^Move the condition to WHERE/, 'Schieb die Bedingung nach WHERE.'],
  [/^Add this expression to the SELECT/, 'Nimm den Ausdruck in die SELECT-Liste auf.'],
  [/^Name a column/, 'Nenne eine Spalte.'],
  [/^Wrap it in COALESCE/, 'Nimm COALESCE.'],
  [/^Use `\/` or ROUND/, 'Nimm / oder ROUND.'],
  [/^Round or cast one side/, 'Runde vorher eine Seite.'],
];

/** Phrases the parser inserts after "Expected". */
const PHRASES: [RegExp, string][] = [
  [/^an expression$/, 'ein Ausdruck'],
  [/^a table name$/, 'ein Tabellenname'],
  [/^a view name$/, 'ein Name für die View'],
  [/^a CTE name$/, 'ein Name für die CTE'],
  [/^a column name$/, 'ein Spaltenname'],
  [/^a name$/, 'ein Name'],
  [/^an alias$/, 'ein Alias'],
  [/^an alias for the subquery$/, 'ein Alias für die Unterabfrage'],
  [/^a statement$/, 'ein Befehl'],
  [/^the end of the statement$/, 'das Ende des Befehls'],
  [/^a row count.*$/, 'eine Zeilenzahl'],
  [/^a number$/, 'eine Zahl'],
  [/ or /g, ' oder '],
];

function apply(rules: [RegExp, string][], text: string): string | null {
  for (const [pattern, german] of rules) {
    const match = pattern.exec(text);
    if (match) return german.replace(/\$(\d)/g, (_, i: string) => match[Number(i)] ?? '');
  }
  return null;
}

export interface GermanError extends EngineError {
  translated: boolean;
}

export function translate(error: EngineError): GermanError {
  let source = error.message;
  const expected = /^Expected (.+?)(, found [^]+)$/.exec(source);
  if (expected?.[1]) {
    const phrase = PHRASES.reduce((text, [pattern, german]) => text.replace(pattern, german), expected[1]);
    source = `Expected ${phrase}${expected[2]}`;
  }
  const message = apply(MESSAGES, source);
  const hint = error.hint ? apply(HINTS, error.hint) : undefined;
  return {
    ...error,
    message: message ?? error.message,
    ...(error.hint ? { hint: hint ?? error.hint } : {}),
    translated: message !== null && hint !== null,
  };
}
