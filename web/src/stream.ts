/** Invents a plausible stream of business events against the demo tables. */

export interface Event {
  title: string;
  sql: string;
}

export interface Sizes {
  kunden: number;
  produkte: number;
  bestellungen: number;
  positionen: number;
}

const REGIONS = ['Nord', 'Ost', 'Süd', 'West', 'Mitte', 'Küste'];

export class Stream {
  #orders: number;
  #lines: number;

  private readonly sizes: Sizes;
  private readonly random: () => number;

  constructor(sizes: Sizes, random: () => number = Math.random) {
    this.sizes = sizes;
    this.random = random;
    this.#orders = sizes.bestellungen;
    this.#lines = sizes.positionen;
  }

  #below(n: number) {
    return Math.floor(this.random() * n);
  }

  next(): Event {
    const dice = this.random();
    if (dice < 0.4) return this.#order();
    // Generated ids are dense, so a random id almost always exists; deleted ones make a harmless empty change.
    const line = this.#below(this.#lines);
    if (dice < 0.65) {
      return { title: 'Menge korrigiert', sql: `UPDATE positionen SET menge = ${1 + this.#below(30)} WHERE id = ${line}` };
    }
    if (dice < 0.8) {
      return { title: 'Preis angepasst', sql: `UPDATE positionen SET preis = preis + ${1 + this.#below(9)}.50 WHERE id = ${line}` };
    }
    if (dice < 0.9) {
      const order = this.#below(this.#orders);
      return { title: 'Bestellung storniert', sql: `UPDATE bestellungen SET status = 'storniert' WHERE id = ${order}` };
    }
    if (dice < 0.97) return { title: 'Position zurückgegeben', sql: `DELETE FROM positionen WHERE id = ${line}` };
    const region = REGIONS[this.#below(REGIONS.length)];
    return { title: 'Kunde umgezogen', sql: `UPDATE kunden SET region = '${region}' WHERE id = ${this.#below(this.sizes.kunden)}` };
  }

  #order(): Event {
    const order = this.#orders++;
    const n = 1 + this.#below(3);
    const rows = Array.from({ length: n }, () => {
      const price = (5 + this.#below(900)).toString();
      return `(${this.#lines++}, ${order}, ${this.#below(this.sizes.produkte)}, ${1 + this.#below(20)}, ${price}.90)`;
    });
    return {
      title: n === 1 ? 'Neue Bestellung, 1 Position' : `Neue Bestellung, ${n} Positionen`,
      sql: `BEGIN;
INSERT INTO bestellungen VALUES (${order}, ${this.#below(this.sizes.kunden)}, '2026-12-24', 'offen');
INSERT INTO positionen VALUES ${rows.join(', ')};
COMMIT`,
    };
  }
}
