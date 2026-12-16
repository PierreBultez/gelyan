use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Span, Timestamp};
use thiserror::Error;
use time::OffsetDateTime;

/// Errors raised when converting timestamps into IANA timezones via `jiff`.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TimeError {
    #[error("unknown or invalid IANA timezone '{0}'")]
    InvalidTimezone(String),
    #[error("timestamp out of supported range: {0}")]
    OutOfRange(String),
}

/// Compute the calendar year of a UTC [`OffsetDateTime`] in a legal entity's IANA timezone
/// (e.g. `Europe/Paris`) using `jiff`.
///
/// Used for annual document numbering (`ORD-2026-000001`) and calendar-year EU OSS counters,
/// guaranteeing DST-safe Jan 1st rollovers without depending on `chrono`.
/// Note: For statutory 10-year retention anchored to non-Dec-31 fiscal year-ends, use PostgreSQL's
/// `compute_statutory_retention_until(legal_entity_id, timestamp)`.
pub fn calendar_year_in_timezone(
    utc_timestamp: OffsetDateTime,
    iana_timezone: &str,
) -> Result<i16, TimeError> {
    let tz = TimeZone::get(iana_timezone)
        .map_err(|_| TimeError::InvalidTimezone(iana_timezone.to_owned()))?;
    let ts = Timestamp::new(
        utc_timestamp.unix_timestamp(),
        utc_timestamp.nanosecond() as i32,
    )
    .map_err(|err| TimeError::OutOfRange(err.to_string()))?;
    let dt = tz.to_datetime(ts);
    Ok(dt.year())
}

/// Subtract `days` calendar days from a UTC [`OffsetDateTime`] in the given IANA timezone
/// (DST-safe via `jiff`), returning the corresponding UTC [`OffsetDateTime`].
///
/// Used by the EU Omnibus 30-day lookback window (`docs/specs/vat-and-rounding.md §6.4`).
pub fn subtract_calendar_days_in_timezone(
    utc_timestamp: OffsetDateTime,
    days: i64,
    iana_timezone: &str,
) -> Result<OffsetDateTime, TimeError> {
    let tz = TimeZone::get(iana_timezone)
        .map_err(|_| TimeError::InvalidTimezone(iana_timezone.to_owned()))?;
    let ts = Timestamp::new(
        utc_timestamp.unix_timestamp(),
        utc_timestamp.nanosecond() as i32,
    )
    .map_err(|err| TimeError::OutOfRange(err.to_string()))?;
    let local_dt = tz.to_datetime(ts);
    let shifted_dt = local_dt
        .checked_sub(Span::new().days(days))
        .map_err(|err| TimeError::OutOfRange(err.to_string()))?;
    let shifted_ts = tz
        .to_ambiguous_timestamp(shifted_dt)
        .compatible()
        .map_err(|err| TimeError::OutOfRange(err.to_string()))?;
    OffsetDateTime::from_unix_timestamp_nanos(shifted_ts.as_nanosecond())
        .map_err(|err| TimeError::OutOfRange(err.to_string()))
}

/// Compute the half-open UTC bounds `[year-01-01 00:00:00, (year+1)-01-01 00:00:00)` of a
/// calendar year in the given IANA timezone (DST-safe via `jiff`).
///
/// Used by the annual €10,000 EU OSS distance-sales counter (`docs/specs/vat-and-rounding.md §5.2`).
pub fn calendar_year_bounds_utc(
    year: i16,
    iana_timezone: &str,
) -> Result<(OffsetDateTime, OffsetDateTime), TimeError> {
    let tz = TimeZone::get(iana_timezone)
        .map_err(|_| TimeError::InvalidTimezone(iana_timezone.to_owned()))?;
    let next_year = year
        .checked_add(1)
        .ok_or_else(|| TimeError::OutOfRange(format!("year overflow for {year}")))?;

    let start_local = Date::new(year, 1, 1)
        .map_err(|err| TimeError::OutOfRange(err.to_string()))?
        .at(0, 0, 0, 0);
    let end_local = Date::new(next_year, 1, 1)
        .map_err(|err| TimeError::OutOfRange(err.to_string()))?
        .at(0, 0, 0, 0);

    let start_ts = tz
        .to_ambiguous_timestamp(start_local)
        .compatible()
        .map_err(|err| TimeError::OutOfRange(err.to_string()))?;
    let end_ts = tz
        .to_ambiguous_timestamp(end_local)
        .compatible()
        .map_err(|err| TimeError::OutOfRange(err.to_string()))?;

    let start_utc = OffsetDateTime::from_unix_timestamp_nanos(start_ts.as_nanosecond())
        .map_err(|err| TimeError::OutOfRange(err.to_string()))?;
    let end_utc = OffsetDateTime::from_unix_timestamp_nanos(end_ts.as_nanosecond())
        .map_err(|err| TimeError::OutOfRange(err.to_string()))?;

    Ok((start_utc, end_utc))
}

/// Convert a civil calendar date (`YYYY-MM-DD`) at local midnight (`00:00:00`) in `iana_timezone`
/// into an exact UTC [`OffsetDateTime`] (DST-safe via `jiff`).
///
/// Used by atomic scheduled tax-rate changes (`POST /api/admin/v1/tax-rules/{id}/schedule-rate-change`,
/// `Europe/Paris` midnight switchover).
pub fn parse_local_date_midnight_utc(
    iso_date: &str,
    iana_timezone: &str,
) -> Result<OffsetDateTime, TimeError> {
    let tz = TimeZone::get(iana_timezone)
        .map_err(|_| TimeError::InvalidTimezone(iana_timezone.to_owned()))?;
    if iso_date.len() != 10
        || !iso_date
            .bytes()
            .enumerate()
            .all(|(index, byte)| match index {
                4 | 7 => byte == b'-',
                _ => byte.is_ascii_digit(),
            })
    {
        return Err(TimeError::OutOfRange("expected YYYY-MM-DD".to_owned()));
    }
    let date: Date = iso_date
        .parse()
        .map_err(|err| TimeError::OutOfRange(format!("invalid ISO date: {err}")))?;
    let local_midnight = date.at(0, 0, 0, 0);
    let ts = tz
        .to_ambiguous_timestamp(local_midnight)
        .compatible()
        .map_err(|err| TimeError::OutOfRange(err.to_string()))?;
    OffsetDateTime::from_unix_timestamp_nanos(ts.as_nanosecond())
        .map_err(|err| TimeError::OutOfRange(err.to_string()))
}

/// Parse either an explicit RFC 3339 instant (`...Z` / `...+02:00`) OR a civil local date-time
/// (`YYYY-MM-DDTHH:MM` or `YYYY-MM-DDTHH:MM:SS`, space or `T` separator) in `iana_timezone`
/// into a UTC [`OffsetDateTime`] (DST-safe via `jiff` `.compatible()` disambiguation).
///
/// Used for store-timezone rule validity bounds (`docs/specs/cart-price-rules-and-coupons.md §2`).
pub fn parse_local_datetime_utc(
    raw: &str,
    iana_timezone: &str,
) -> Result<OffsetDateTime, TimeError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(TimeError::OutOfRange("empty datetime".to_owned()));
    }
    if let Ok(parsed) =
        OffsetDateTime::parse(trimmed, &time::format_description::well_known::Rfc3339)
    {
        return Ok(parsed.to_offset(time::UtcOffset::UTC));
    }

    let tz = TimeZone::get(iana_timezone)
        .map_err(|_| TimeError::InvalidTimezone(iana_timezone.to_owned()))?;
    let normalized = trimmed.replace(' ', "T");
    let civil: jiff::civil::DateTime = normalized.parse().map_err(|err| {
        TimeError::OutOfRange(format!("invalid local datetime '{trimmed}': {err}"))
    })?;
    let ts = tz
        .to_ambiguous_timestamp(civil)
        .compatible()
        .map_err(|err| TimeError::OutOfRange(err.to_string()))?;
    OffsetDateTime::from_unix_timestamp_nanos(ts.as_nanosecond())
        .map_err(|err| TimeError::OutOfRange(err.to_string()))
}

/// Format a UTC [`OffsetDateTime`] as a civil local `YYYY-MM-DDTHH:MM` string in `iana_timezone`
/// for HTML `<input type="datetime-local">` editors (DST-safe via `jiff`).
pub fn format_local_datetime_in_timezone(
    utc_timestamp: OffsetDateTime,
    iana_timezone: &str,
) -> Result<String, TimeError> {
    let tz = TimeZone::get(iana_timezone)
        .map_err(|_| TimeError::InvalidTimezone(iana_timezone.to_owned()))?;
    let ts = Timestamp::new(
        utc_timestamp.unix_timestamp(),
        utc_timestamp.nanosecond() as i32,
    )
    .map_err(|err| TimeError::OutOfRange(err.to_string()))?;
    let dt = tz.to_datetime(ts);
    Ok(format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}",
        dt.year(),
        dt.month(),
        dt.day(),
        dt.hour(),
        dt.minute()
    ))
}

#[cfg(test)]
mod tests {
    use time::macros::datetime;

    use super::*;

    #[test]
    fn paris_jan_first_rollover_crosses_year_boundary_at_2300_utc() {
        // 2026-12-31 22:59:59 UTC is 2026-12-31 23:59:59 CET (still 2026 in Europe/Paris).
        let before_midnight = datetime!(2026-12-31 22:59:59 UTC);
        assert_eq!(
            calendar_year_in_timezone(before_midnight, "Europe/Paris").unwrap(),
            2026
        );

        // 2026-12-31 23:00:00 UTC is 2027-01-01 00:00:00 CET (already 2027 in Europe/Paris).
        let after_midnight = datetime!(2026-12-31 23:00:00 UTC);
        assert_eq!(
            calendar_year_in_timezone(after_midnight, "Europe/Paris").unwrap(),
            2027
        );
    }

    #[test]
    fn calendar_year_bounds_utc_respects_iana_timezone() {
        let (start, end) = calendar_year_bounds_utc(2026, "Europe/Paris").unwrap();
        assert_eq!(start, datetime!(2025-12-31 23:00:00 UTC));
        assert_eq!(end, datetime!(2026-12-31 23:00:00 UTC));
        assert!(calendar_year_bounds_utc(2026, "Invalid/Zone").is_err());
    }

    #[test]
    fn rejects_invalid_iana_timezone() {
        let now = datetime!(2026-06-15 12:00:00 UTC);
        assert!(calendar_year_in_timezone(now, "Invalid/Zone").is_err());
        assert!(subtract_calendar_days_in_timezone(now, 30, "Invalid/Zone").is_err());
    }

    #[test]
    fn subtract_calendar_days_handles_europe_paris_dst_transition() {
        // 2026-04-05 10:00:00 CEST (+02:00) = 08:00:00 UTC.
        // 30 calendar days earlier is 2026-03-06 10:00:00 CET (+01:00) = 09:00:00 UTC.
        let after_spring_forward = datetime!(2026-04-05 08:00:00 UTC);
        let thirty_days_prior =
            subtract_calendar_days_in_timezone(after_spring_forward, 30, "Europe/Paris").unwrap();
        assert_eq!(thirty_days_prior, datetime!(2026-03-06 09:00:00 UTC));
    }

    #[test]
    fn parse_local_date_midnight_utc_handles_paris_cet_and_cest() {
        // Winter (CET, UTC+1): 2027-01-01 00:00 Europe/Paris == 2026-12-31 23:00:00 UTC.
        assert_eq!(
            parse_local_date_midnight_utc("2027-01-01", "Europe/Paris").unwrap(),
            datetime!(2026-12-31 23:00:00 UTC)
        );
        // Summer (CEST, UTC+2): 2027-07-01 00:00 Europe/Paris == 2027-06-30 22:00:00 UTC.
        assert_eq!(
            parse_local_date_midnight_utc("2027-07-01", "Europe/Paris").unwrap(),
            datetime!(2027-06-30 22:00:00 UTC)
        );
        // DST spring-forward date (2027-03-28): midnight is still CET (+01:00).
        assert_eq!(
            parse_local_date_midnight_utc("2027-03-28", "Europe/Paris").unwrap(),
            datetime!(2027-03-27 23:00:00 UTC)
        );
        // Next day (2027-03-29): midnight is CEST (+02:00).
        assert_eq!(
            parse_local_date_midnight_utc("2027-03-29", "Europe/Paris").unwrap(),
            datetime!(2027-03-28 22:00:00 UTC)
        );
        assert!(parse_local_date_midnight_utc("2027-13-01", "Europe/Paris").is_err());
        assert!(parse_local_date_midnight_utc("2027-01-01", "Invalid/Zone").is_err());
    }

    #[test]
    fn parse_and_format_local_datetime_handles_paris_dst_transitions() {
        // Winter CET (UTC+1): 2026-01-15 10:30 Europe/Paris == 09:30 UTC.
        let winter = parse_local_datetime_utc("2026-01-15T10:30", "Europe/Paris").unwrap();
        assert_eq!(winter, datetime!(2026-01-15 09:30:00 UTC));
        assert_eq!(
            format_local_datetime_in_timezone(winter, "Europe/Paris").unwrap(),
            "2026-01-15T10:30"
        );

        // Summer CEST (UTC+2): 2026-07-15 10:30 Europe/Paris == 08:30 UTC.
        let summer = parse_local_datetime_utc("2026-07-15 10:30:00", "Europe/Paris").unwrap();
        assert_eq!(summer, datetime!(2026-07-15 08:30:00 UTC));
        assert_eq!(
            format_local_datetime_in_timezone(summer, "Europe/Paris").unwrap(),
            "2026-07-15T10:30"
        );

        // Spring-forward nonexistent gap (2026-03-29 02:30 Europe/Paris -> 03:30 CEST == 01:30 UTC).
        let spring_gap = parse_local_datetime_utc("2026-03-29T02:30", "Europe/Paris").unwrap();
        assert_eq!(spring_gap, datetime!(2026-03-29 01:30:00 UTC));
        assert_eq!(
            format_local_datetime_in_timezone(spring_gap, "Europe/Paris").unwrap(),
            "2026-03-29T03:30"
        );

        // Fall-back ambiguous fold (2026-10-25 02:30 Europe/Paris -> compatible picks first occurrence 02:30 CEST == 00:30 UTC).
        let fall_fold = parse_local_datetime_utc("2026-10-25T02:30", "Europe/Paris").unwrap();
        assert_eq!(fall_fold, datetime!(2026-10-25 00:30:00 UTC));
        assert_eq!(
            format_local_datetime_in_timezone(fall_fold, "Europe/Paris").unwrap(),
            "2026-10-25T02:30"
        );

        // Explicit RFC 3339 offset passes through converted to UTC.
        let rfc3339 =
            parse_local_datetime_utc("2026-07-15T10:30:00+02:00", "Europe/Paris").unwrap();
        assert_eq!(rfc3339, datetime!(2026-07-15 08:30:00 UTC));

        // Reject empty / invalid formats & unknown timezone.
        assert!(parse_local_datetime_utc("   ", "Europe/Paris").is_err());
        assert!(parse_local_datetime_utc("not-a-date", "Europe/Paris").is_err());
        assert!(parse_local_datetime_utc("2026-01-15T10:30", "Invalid/Zone").is_err());
        assert!(format_local_datetime_in_timezone(winter, "Invalid/Zone").is_err());
    }
}
