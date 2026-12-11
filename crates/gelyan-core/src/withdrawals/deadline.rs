use jiff::{
    Span, Timestamp,
    civil::{Date, Weekday},
    tz::TimeZone,
};
use time::OffsetDateTime;

pub(super) fn local_date(instant: OffsetDateTime, zone: &TimeZone) -> Option<Date> {
    let timestamp = Timestamp::from_nanosecond(instant.unix_timestamp_nanos()).ok()?;
    Some(zone.to_datetime(timestamp).date())
}

/// Indicative metropolitan French calendar. Local exceptions can be reviewed by the merchant.
pub(super) fn deadline(start: Date, information_missing: bool) -> Option<(Date, bool)> {
    let ordinary = start.checked_add(Span::new().days(14)).ok()?;
    let (ordinary, ordinary_shifted) = next_working_day(ordinary)?;
    if information_missing {
        let extended = ordinary.checked_add(Span::new().months(12)).ok()?;
        let (extended, shifted) = next_working_day(extended)?;
        return Some((extended, ordinary_shifted || shifted));
    }
    Some((ordinary, ordinary_shifted))
}

/// Precompute exact local starting days for the queue's four-day deadline window.
/// Local dates on Earth differ from UTC by at most one day.
pub(super) fn due_days(now: OffsetDateTime) -> serde_json::Value {
    let Some(utc_today) = local_date(now, &TimeZone::UTC) else {
        return serde_json::json!([]);
    };
    let mut days = Vec::new();
    for shift in [-1, 0, 1] {
        let Ok(today) = utc_today.checked_add(Span::new().days(shift)) else {
            continue;
        };
        let Ok(through) = today.checked_add(Span::new().days(3)) else {
            continue;
        };
        for informed in [false, true] {
            let Ok(mut start) =
                through.checked_sub(Span::new().months(if informed { 0 } else { 12 }))
            else {
                continue;
            };
            while let Some((end, _)) = deadline(start, !informed) {
                if end < today {
                    break;
                }
                if end <= through {
                    days.push(serde_json::json!({
                        "today": today.to_string(), "period_start": start.to_string(), "informed": informed,
                    }));
                }
                let Ok(previous) = start.yesterday() else {
                    break;
                };
                start = previous;
            }
        }
    }
    serde_json::json!(days)
}

fn next_working_day(date: Date) -> Option<(Date, bool)> {
    let mut end = date;
    while matches!(end.weekday(), Weekday::Saturday | Weekday::Sunday) || public_holiday(end) {
        end = end.tomorrow().ok()?;
    }
    Some((end, date != end))
}

fn public_holiday(date: Date) -> bool {
    if matches!(
        (date.month(), date.day()),
        (1, 1) | (5, 1 | 8) | (7, 14) | (8, 15) | (11, 1 | 11) | (12, 25)
    ) {
        return true;
    }
    let year = i32::from(date.year());
    if year < 1583 {
        return false;
    }
    // Gregorian computus (Meeus/Jones/Butcher).
    let a = year % 19;
    let century = year / 100;
    let remainder = year % 100;
    let h = (19 * a + century - century / 4 - (century - (century + 8) / 25 + 1) / 3 + 15) % 30;
    let l = (32 + 2 * (century % 4) + 2 * (remainder / 4) - h - remainder % 4) % 7;
    let lunar_day = h + l - 7 * ((a + 11 * h + 22 * l) / 451) + 114;
    let Ok(easter) = Date::new(
        date.year(),
        (lunar_day / 31) as i8,
        (lunar_day % 31 + 1) as i8,
    ) else {
        return false;
    };
    [1, 39, 50]
        .iter()
        .any(|days| easter.checked_add(Span::new().days(*days)).ok() == Some(date))
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;
    use time::macros::datetime;

    #[test]
    fn queue_days_include_shifted_dates_and_missing_information() {
        let window = due_days(datetime!(2026-05-01 11:00 UTC));
        let days = window.as_array().unwrap();
        assert!(days.contains(&serde_json::json!({
            "today": "2026-05-01", "period_start": "2026-04-17", "informed": true,
        })));
        assert!(days.contains(&serde_json::json!({
            "today": "2026-05-01", "period_start": "2025-04-18", "informed": false,
        })));
        assert!(!days.contains(&serde_json::json!({
            "today": "2026-05-01", "period_start": "2026-04-21", "informed": true,
        })));
    }

    #[test]
    fn local_calendar_and_statutory_extension() {
        let zone = TimeZone::get("Europe/Paris").unwrap();
        let delivered = local_date(datetime!(2026-04-16 22:30 UTC), &zone).unwrap();
        assert_eq!(delivered, date(2026, 4, 17));
        assert_eq!(deadline(delivered, false), Some((date(2026, 5, 4), true)));
        assert_eq!(deadline(delivered, true), Some((date(2027, 5, 4), true)));
        assert_eq!(
            deadline(date(2026, 3, 23), false),
            Some((date(2026, 4, 7), true))
        );
    }
}
