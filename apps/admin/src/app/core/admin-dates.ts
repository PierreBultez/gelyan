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
const TIME_WITH_SECONDS = new Intl.DateTimeFormat('fr-FR', {
  timeZone: ADMIN_TIME_ZONE,
  hour: '2-digit',
  minute: '2-digit',
  second: '2-digit',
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
const PARIS_LOCAL = new Intl.DateTimeFormat('sv-SE', {
  timeZone: ADMIN_TIME_ZONE,
  year: 'numeric',
  month: '2-digit',
  day: '2-digit',
  hour: '2-digit',
  minute: '2-digit',
});
const PARIS_OFFSET = new Intl.DateTimeFormat('en', {
  timeZone: ADMIN_TIME_ZONE,
  timeZoneName: 'longOffset',
});

function toDate(value: string | Date): Date | null {
  const date = value instanceof Date ? value : new Date(value);
  return Number.isNaN(date.getTime()) ? null : date;
}

/** Calendar day in Paris as a sortable `YYYY-MM-DD` key (DST-safe, independent of the browser zone). */
export function parisDayKey(date: Date): string {
  return DAY_KEY.format(date);
}

/** Add calendar days without carrying a time of day across a DST transition. */
export function shiftCalendarDay(day: string, days: number): string {
  const date = new Date(`${day}T00:00:00Z`);
  date.setUTCDate(date.getUTCDate() + days);
  return date.toISOString().slice(0, 10);
}

/** Convert a date picker's local calendar representation without shifting its selected day. */
export function calendarKey(date: Date): string {
  const pad = (part: number) => String(part).padStart(2, '0');
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
}

export function calendarDate(day: string): Date {
  const [year, month, date] = day.split('-').map(Number);
  return new Date(year, month - 1, date);
}

/** Paris midnight as a UTC API bound. Paris's DST transitions occur after midnight. */
export function parisMidnight(day: string): string {
  const nominal = new Date(`${day}T00:00:00Z`);
  const offset = PARIS_OFFSET.formatToParts(nominal)
    .find((part) => part.type === 'timeZoneName')?.value.slice(3) || '+00:00';
  return new Date(`${day}T00:00:00${offset}`).toISOString();
}

/**
 * Instants written as this local time in Paris (`YYYY-MM-DDTHH:mm`), whatever the browser zone:
 * none in the hour skipped in spring, two in the hour repeated in autumn (summer time first).
 */
export function parisInstants(local: string): string[] {
  const minute = local.slice(0, 16);
  return ['+02:00', '+01:00']
    .map((offset) => new Date(`${minute}:00${offset}`))
    .filter((date) => !Number.isNaN(date.getTime()) && PARIS_LOCAL.format(date).replace(' ', 'T') === minute)
    .map((date) => date.toISOString());
}

/** The instant meant by the operator, who chooses between the two passages of a repeated hour. */
export function parisInstant(local: string, passage: string): string | null {
  const instants = parisInstants(local);
  return (passage === 'second' ? instants[1] : undefined) ?? instants[0] ?? null;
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

export function formatAdminRefreshTime(date: Date): string {
  return TIME_WITH_SECONDS.format(date);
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
  if (day === shiftCalendarDay(parisDayKey(now), -1)) {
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
