interface DecimalOptions {
  allowSign?: boolean;
  maxFractionDigits?: number;
}

/** Validate a decimal input and return an exact base-ten API string. */
export function normalizeAdminDecimal(raw: string, options: DecimalOptions = {}): string | null {
  const match = /^([+-]?)(\d+|\d{1,3}(?:[ \u00a0\u202f]\d{3})+)(?:[.,](\d+))?$/.exec(raw.trim());
  if (!match) return null;
  const [, sign, whole, fraction] = match;
  if (sign && !options.allowSign) return null;
  if (fraction && options.maxFractionDigits !== undefined && fraction.length > options.maxFractionDigits) return null;
  const integer = whole.replace(/[ \u00a0\u202f]/g, '').replace(/^0+(?=\d)/, '');
  return `${sign === '-' ? '-' : ''}${integer}${fraction ? `.${fraction}` : ''}`;
}
