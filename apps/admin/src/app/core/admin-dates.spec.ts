import {
  formatAdminDate,
  formatAdminDateTime,
  formatAdminElapsed,
  formatAdminRelative,
  parisInstant,
  parisInstants,
  parisMidnight,
  shiftCalendarDay,
} from './admin-dates';

describe('admin-dates (fr-FR, Europe/Paris)', () => {
  // 7 Dec 2026 10:00 in Paris (CET, UTC+1).
  const now = new Date('2026-12-07T09:00:00Z');

  it('formats absolute dates in Paris time whatever the browser zone', () => {
    expect(formatAdminDate('2026-12-07T23:30:00Z')).toBe('8 décembre 2026');
    expect(formatAdminDateTime('2026-07-14T08:05:00Z')).toBe('14 juillet 2026 à 10:05');
    expect(formatAdminDate(null)).toBe('');
    expect(formatAdminDateTime('not a date')).toBe('');
  });

  it('uses « Aujourd’hui » and « Hier » on Paris calendar days, else the full date', () => {
    expect(formatAdminRelative('2026-12-07T08:12:00Z', now)).toBe("Aujourd'hui, 09:12");
    expect(formatAdminRelative('2026-12-06T17:42:00Z', now)).toBe('Hier, 18:42');
    // 23:30 UTC on the 6th is already the 7th in Paris.
    expect(formatAdminRelative('2026-12-06T23:30:00Z', now)).toBe("Aujourd'hui, 00:30");
    expect(formatAdminRelative('2026-12-05T10:00:00Z', now)).toBe('5 décembre 2026 à 11:00');
  });

  it('handles the DST change (last Sunday of March)', () => {
    const afterDst = new Date('2026-03-30T08:00:00Z'); // Monday 10:00 CEST
    expect(formatAdminRelative('2026-03-29T00:30:00Z', afterDst)).toBe('Hier, 01:30');
  });

  it('uses Paris midnight bounds for both daylight-saving transitions', () => {
    expect(parisMidnight('2026-03-29')).toBe('2026-03-28T23:00:00.000Z');
    expect(parisMidnight(shiftCalendarDay('2026-03-29', 1))).toBe('2026-03-29T22:00:00.000Z');
    expect(parisMidnight('2026-10-25')).toBe('2026-10-24T22:00:00.000Z');
    expect(parisMidnight(shiftCalendarDay('2026-10-25', 1))).toBe('2026-10-25T23:00:00.000Z');
  });

  it('formats the auto-refresh stamp', () => {
    expect(formatAdminElapsed('2026-12-07T08:59:48Z', now)).toBe('il y a 12 s');
    expect(formatAdminElapsed('2026-12-07T08:57:00Z', now)).toBe('il y a 3 min');
    expect(formatAdminElapsed('2026-12-07T07:00:00Z', now)).toBe("Aujourd'hui, 08:00");
  });

  it('reads a typed local time in Paris, including both clock changes', () => {
    expect(parisInstants('2026-07-14T10:05')).toEqual(['2026-07-14T08:05:00.000Z']);
    expect(parisInstants('2026-12-02T10:30')).toEqual(['2026-12-02T09:30:00.000Z']);
    expect(parisInstants('2026-03-29T02:30')).toEqual([]);
    expect(parisInstants('2026-10-25T02:30')).toEqual(['2026-10-25T00:30:00.000Z', '2026-10-25T01:30:00.000Z']);
    expect(parisInstant('2026-10-25T02:30', 'second')).toBe('2026-10-25T01:30:00.000Z');
    expect(parisInstant('2026-12-02T10:30', 'second')).toBe('2026-12-02T09:30:00.000Z');
    expect(parisInstant('', 'first')).toBeNull();
  });
});
