const whole = new Intl.NumberFormat('de-DE', { maximumFractionDigits: 0 });

export const count = (n: number) => whole.format(n);

/** Short form for tight places: 1.234, 40 Tsd., 1,2 Mio. */
export function short(n: number): string {
  if (n < 10_000) return count(n);
  if (n < 1_000_000) return `${count(n / 1000)} Tsd.`;
  return `${(n / 1_000_000).toLocaleString('de-DE', { maximumFractionDigits: 1 })} Mio.`;
}

/** Durations with two significant digits, so that nothing looks more exact than it is. */
export function duration(ms: number): string {
  if (ms >= 1000) return `${(ms / 1000).toLocaleString('de-DE', { maximumFractionDigits: 1 })} s`;
  if (ms >= 10) return `${count(ms)} ms`;
  if (ms >= 0.1) return `${ms.toLocaleString('de-DE', { maximumSignificantDigits: 2 })} ms`;
  return 'unter 0,1 ms';
}

export function bytes(n: number): string {
  if (n < 1000) return `${n} B`;
  if (n < 1_000_000) return `${count(n / 1000)} KB`;
  return `${(n / 1_000_000).toLocaleString('de-DE', { maximumFractionDigits: 1 })} MB`;
}

export const plural = (n: number, one: string, many: string) => `${count(n)} ${n === 1 ? one : many}`;

/** Engine text to German notation: 1234.50 → 1.234,50 and 2026-03-01 → 01.03.2026. */
export function cell(value: string | null, type: string): string {
  if (value === null) return '–';
  if (type === 'DATE') return value.split('-').reverse().join('.');
  if (type === 'BOOLEAN') return value === 'true' ? 'ja' : 'nein';
  if (type === 'INT' || type.startsWith('DECIMAL')) {
    const [integer = '', fraction] = value.replace('-', '').split('.');
    const grouped = integer.replace(/\B(?=(\d{3})+(?!\d))/g, '.');
    return `${value.startsWith('-') ? '−' : ''}${grouped}${fraction ? `,${fraction}` : ''}`;
  }
  if (type === 'DOUBLE') return Number(value).toLocaleString('de-DE', { maximumFractionDigits: 2 });
  return value;
}

export const isNumeric = (type: string) => type === 'INT' || type === 'DOUBLE' || type.startsWith('DECIMAL');

/** Identifiers keep their number plain: "Kunde 1.204" would read like an amount. */
export const isId = (name: string) => name === 'id' || name.endsWith('_id');

export const quote = (text: string) => `'${text.replaceAll("'", "''")}'`;
