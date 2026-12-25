import { quote } from '../format';

/**
 * Turns what somebody types into a table cell into a SQL literal: 12,50 or 1.234,5 for numbers, 24.12.2026 for dates.
 * Returns null if it does not fit the column.
 */
export function literal(input: string, type: string): string | null {
  const text = input.trim();
  if (text === '' || text === '–') return 'NULL';
  if (type === 'INT') {
    const plain = /^[+-]?\d{1,3}(\.\d{3})+$/.test(text) ? text.replaceAll('.', '') : text;
    return /^[+-]?\d{1,18}$/.test(plain) ? plain.replace('+', '') : null;
  }
  if (type.startsWith('DECIMAL')) {
    const plain = text.includes(',') ? text.replaceAll('.', '').replace(',', '.') : text;
    return /^[+-]?\d+(\.\d+)?$/.test(plain) ? plain.replace('+', '') : null;
  }
  if (type === 'DATE') {
    const german = /^(\d{1,2})\.(\d{1,2})\.(\d{4})$/.exec(text);
    const iso = german ? `${german[3]}-${german[2]?.padStart(2, '0')}-${german[1]?.padStart(2, '0')}` : text;
    return /^\d{4}-\d{2}-\d{2}$/.test(iso) ? quote(iso) : null;
  }
  return quote(input);
}
