/**
 * Admin date formatting (README §2.3): always `fr-FR` in `Europe/Paris`, relative wording under
 * 48 h (« Aujourd'hui, 09:12 », « Hier, 18:42 »). Money is never formatted in the frontend: render
 * the server `*_display` strings instead.
 */
export const ADMIN_TIME_ZONE = 'Europe/Paris';

const TIME = new Intl.DateTimeFormat('fr-FR', {
  timeZone: ADMIN_TIME_ZONE,
  hour: '2-digit',
  minute: '2-digit',
});
const DATE = new Intl.DateTimeFormat('fr-FR', {
  timeZone: ADMIN_TIME_ZONE,
  day: 'numeric',
  month: 'long',
  year: 'numeric',
});
const DATE_TIME = new Intl.DateTimeFormat('fr-FR', {
  timeZone: ADMIN_TIME_ZONE,
  day: 'numeric',
  month: 'long',
  year: 'numeric',
  hour: '2-digit',
  minute: '2-digit',
});
const DAY_KEY = new Intl.DateTimeFormat('en-CA', {
  timeZone: ADMIN_TIME_ZONE,
  year: 'numeric',
  month: '2-digit',
  day: '2-digit',
});

function toDate(value: string | Date): Date | null {
  const date = value instanceof Date ? value : new Date(value);
  return Number.isNaN(date.getTime()) ? null : date;
}

/** Calendar day in Paris as a sortable `YYYY-MM-DD` key (DST-safe, independent of the browser zone). */
function parisDayKey(date: Date): string {
  return DAY_KEY.format(date);
}

function previousParisDayKey(date: Date): string {
  // Noon in Paris of the given day minus 24 h is always the previous Paris calendar day.
  const [y, m, d] = parisDayKey(date).split('-').map(Number);
  return parisDayKey(new Date(Date.UTC(y, m - 1, d, 12) - 24 * 3600 * 1000));
}

/** « 7 décembre 2026 ». Empty string for missing or invalid input. */
export function formatAdminDate(value: string | Date | null | undefined): string {
  const date = value ? toDate(value) : null;
  return date ? DATE.format(date) : '';
}

/** « 7 décembre 2026 à 09:12 ». */
export function formatAdminDateTime(value: string | Date | null | undefined): string {
  const date = value ? toDate(value) : null;
  return date ? DATE_TIME.format(date) : '';
}

/**
 * « Aujourd'hui, 09:12 » / « Hier, 18:42 » for the current and previous Paris calendar day, else the
 * full date and time. `now` is injectable for tests.
 */
export function formatAdminRelative(
  value: string | Date | null | undefined,
  now: Date = new Date(),
): string {
  const date = value ? toDate(value) : null;
  if (!date) {
    return '';
  }
  const day = parisDayKey(date);
  if (day === parisDayKey(now)) {
    return `Aujourd'hui, ${TIME.format(date)}`;
  }
  if (day === previousParisDayKey(now)) {
    return `Hier, ${TIME.format(date)}`;
  }
  return formatAdminDateTime(date);
}

/** « il y a 12 s » / « il y a 3 min » for the auto-refresh stamp (README §2.6). */
export function formatAdminElapsed(value: string | Date, now: Date = new Date()): string {
  const date = toDate(value);
  if (!date) {
    return '';
  }
  const seconds = Math.max(0, Math.round((now.getTime() - date.getTime()) / 1000));
  if (seconds < 60) {
    return `il y a ${seconds} s`;
  }
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) {
    return `il y a ${minutes} min`;
  }
  return formatAdminRelative(date, now);
}
