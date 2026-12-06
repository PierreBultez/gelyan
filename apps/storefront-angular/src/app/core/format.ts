/**
 * Non-monetary display helpers. Money is NEVER formatted here: every amount comes pre-formatted
 * by the API (`*_display`, `Money::display_for_locale`). Rates, quantities and dates only.
 */

const NNBSP = ' ';

/** `"20.00"` → `"20"`, `"5.50"` → `"5,5"` (French decimal comma, trailing zeros dropped). */
export function formatRatePercent(raw: string | null | undefined): string {
  if (!raw) {
    return '0';
  }
  const trimmed = raw.trim();
  if (!/^-?\d+(\.\d+)?$/.test(trimmed)) {
    return trimmed;
  }
  const [int, frac = ''] = trimmed.split('.');
  const cleanFrac = frac.replace(/0+$/, '');
  return cleanFrac ? `${int},${cleanFrac}` : `${int}`;
}

/** `"20.00"` → `"20 %"` with a narrow no-break space (README §7). */
export function formatPercentLabel(raw: string | null | undefined): string {
  return `${formatRatePercent(raw)}${NNBSP}%`;
}

/** Quantity strings from the API (`"3"`, `"3.0000"`) as a positive integer (min 1). */
export function parseQty(raw: string | number | null | undefined): number {
  const parsed = typeof raw === 'number' ? raw : Number.parseFloat(String(raw ?? ''));
  return Number.isFinite(parsed) && parsed >= 1 ? Math.floor(parsed) : 1;
}

const PARIS = 'Europe/Paris';

/** `2026-12-12T10:42:00Z` → `« 12 décembre 2026 »` in the shop time zone. */
export function formatDateFr(iso: string | null | undefined): string | null {
  if (!iso) {
    return null;
  }
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) {
    return null;
  }
  return new Intl.DateTimeFormat('fr-FR', {
    day: 'numeric',
    month: 'long',
    year: 'numeric',
    timeZone: PARIS,
  }).format(date);
}

/** `→ « 12 décembre 2026, 10 h 42 »` (README §7: « 14 h 00 »). */
export function formatDateTimeFr(iso: string | null | undefined): string | null {
  const day = formatDateFr(iso);
  if (!day || !iso) {
    return null;
  }
  const parts = new Intl.DateTimeFormat('fr-FR', {
    hour: '2-digit',
    minute: '2-digit',
    hourCycle: 'h23',
    timeZone: PARIS,
  }).formatToParts(new Date(iso));
  const hour = parts.find((p) => p.type === 'hour')?.value ?? '00';
  const minute = parts.find((p) => p.type === 'minute')?.value ?? '00';
  return `${day}, ${Number.parseInt(hour, 10)}${NNBSP}h${NNBSP}${minute}`;
}

/** Discount badge label from the server-computed integer percent: `−20 %` (U+2212, U+202F). */
export function discountLabel(percent: number | null | undefined): string | null {
  if (percent === null || percent === undefined || percent <= 0) {
    return null;
  }
  return `−${percent}${NNBSP}%`;
}
