import { describe, expect, it } from 'vitest';
import { normalizeAdminDecimal } from './admin-decimal';

describe('normalizeAdminDecimal', () => {
  it.each(['1 234,50', '1\u00a0234.50', '1\u202f234,50', ' 001234,50 '])('normalizes %s exactly', (raw) => {
    expect(normalizeAdminDecimal(raw)).toBe('1234.50');
  });

  it.each(['', '2 3', '1e3', '.5', '12.', '1,234.50', '1\t234', '-3', 'NaN'])('rejects %s', (raw) => {
    expect(normalizeAdminDecimal(raw)).toBeNull();
  });

  it('supports optional sign and precision without converting to floating point', () => {
    expect(normalizeAdminDecimal('-12,030', { allowSign: true, maxFractionDigits: 3 })).toBe('-12.030');
    expect(normalizeAdminDecimal('+12,03', { allowSign: true })).toBe('12.03');
    expect(normalizeAdminDecimal('12,030', { maxFractionDigits: 2 })).toBeNull();
    expect(normalizeAdminDecimal('9007199254740993,01')).toBe('9007199254740993.01');
  });
});
