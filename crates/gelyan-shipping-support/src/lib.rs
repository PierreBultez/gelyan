#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]

//! Carrier-neutral helpers shared by the Gelyan pick-up point carrier crates (zero Axum).
//!
//! Only code that two carriers genuinely need lives here: the bounded SOAP-over-HTTPS client, the
//! loopback-only test origin check, safe XML reading, and the `Europe/Paris` calendar rules.
//! Request fields, error codes and normalisation rules stay in each carrier crate.

pub mod http;
pub mod labels;
pub mod pdf_url;
pub mod xml;

use std::str::FromStr;
use std::sync::Arc;

use gelyan_ext::PickupPoint;
pub use gelyan_ext::is_closed_for_coming_week;
use rust_decimal::Decimal;
use time::{Date, Month, OffsetDateTime};

pub use http::{
    BoundedHttpFailure, CONNECT_TIMEOUT, HttpReply, MAX_RESPONSE_BYTES, REQUEST_TIMEOUT, SoapReply,
    XmlPostRequest, build_http_client, build_loopback_http_client, classify_http_status,
    get_bounded_bytes, origin_of, parse_loopback_endpoint, post_soap, post_xml_bounded,
};
pub use labels::{
    Base64DecodeError, DEFAULT_LABEL_SENDER_COUNTRY, MAX_CHRONOPOST_SOAP_ANSWER_BYTES,
    MAX_LABEL_PDF_BYTES, MAX_MONDIAL_RELAY_API2_XML_BYTES, MAX_PARCEL_NUMBER_LEN,
    MIN_LABEL_PDF_BYTES, PdfValidationError, decode_base64_ignoring_whitespace, demo_label_pdf,
    is_safe_carrier_reference, is_safe_parcel_number, is_valid_country_code, is_valid_email,
    is_valid_phone, is_xml_safe_text, validate_label_pdf,
};
pub use pdf_url::{MONDIAL_RELAY_PDF_HOSTS, PdfUrlRejection, resolve_mondial_relay_pdf_url};
pub use xml::{
    XmlNode, contains_dtd, parse_xml_tree, parse_xml_tree_bounded, resolve_safe_xml_entity,
};

/// Injectable clock for deterministic closure and shipping-date tests.
pub type Clock = Arc<dyn Fn() -> OffsetDateTime + Send + Sync>;

/// Trim and collapse every run of whitespace to one space.
#[must_use]
pub fn collapse_spaces(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Parse a coordinate (comma or dot decimal separator) into an exact, range-checked [`Decimal`].
#[must_use]
pub fn parse_decimal_coord(raw: &str, min: i64, max: i64) -> Option<Decimal> {
    let normalized = raw.trim().replace(',', ".");
    if normalized.is_empty() {
        return None;
    }
    let val = Decimal::from_str(&normalized).ok()?;
    if val < Decimal::from(min) || val > Decimal::from(max) {
        return None;
    }
    Some(val)
}

/// Calendar date in `Europe/Paris` of an instant, computed DST-safely through `jiff`.
#[must_use]
pub fn paris_date_of(ts: OffsetDateTime) -> Date {
    let tz = jiff::tz::TimeZone::get("Europe/Paris").unwrap_or(jiff::tz::TimeZone::UTC);
    let jts = jiff::Timestamp::from_nanosecond(ts.unix_timestamp_nanos())
        .unwrap_or(jiff::Timestamp::UNIX_EPOCH);
    let zoned = tz.to_datetime(jts);
    let month = Month::try_from(u8::try_from(zoned.month()).unwrap_or(1)).unwrap_or(Month::January);
    Date::from_calendar_date(
        i32::from(zoned.year()),
        month,
        u8::try_from(zoned.day()).unwrap_or(1),
    )
    .unwrap_or_else(|_| ts.date())
}

/// Hour of the day (`0..=23`) in `Europe/Paris` for an instant, computed DST-safely through `jiff`.
#[must_use]
pub fn paris_hour(ts: OffsetDateTime) -> u8 {
    let tz = jiff::tz::TimeZone::get("Europe/Paris").unwrap_or(jiff::tz::TimeZone::UTC);
    let jts = jiff::Timestamp::from_nanosecond(ts.unix_timestamp_nanos())
        .unwrap_or(jiff::Timestamp::UNIX_EPOCH);
    let zoned = tz.to_datetime(jts);
    u8::try_from(zoned.hour()).unwrap_or(0)
}

/// Deterministic order shown to shoppers: nearest first, unknown distances last, then by id.
pub fn sort_by_distance(points: &mut [PickupPoint]) {
    points.sort_by(|a, b| {
        let da = a.distance_meters.unwrap_or(u32::MAX);
        let db = b.distance_meters.unwrap_or(u32::MAX);
        da.cmp(&db).then_with(|| a.id.cmp(&b.id))
    });
}

#[cfg(test)]
mod tests {
    use gelyan_ext::ClosurePeriod;

    use super::*;
    use time::macros::{date, datetime};

    #[test]
    fn paris_date_follows_dst_and_midnight() {
        assert_eq!(
            paris_date_of(datetime!(2026-07-14 22:30 UTC)),
            date!(2026 - 07 - 15)
        );
        assert_eq!(
            paris_date_of(datetime!(2026-12-14 22:30 UTC)),
            date!(2026 - 12 - 14)
        );
        assert_eq!(
            paris_date_of(datetime!(2026-12-31 23:30 UTC)),
            date!(2027 - 01 - 01)
        );
        assert_eq!(paris_hour(datetime!(2026-12-14 09:00 UTC)), 10);
        assert_eq!(paris_hour(datetime!(2026-07-14 09:00 UTC)), 11);
        assert_eq!(paris_hour(datetime!(2026-12-14 23:30 UTC)), 0);
    }

    #[test]
    fn closed_for_the_coming_week_needs_all_seven_days() {
        let today = date!(2026 - 12 - 14);
        let period = |from, to| ClosurePeriod { from, to };
        assert!(!is_closed_for_coming_week(&[], today));
        assert!(is_closed_for_coming_week(
            &[period(date!(2026 - 12 - 10), date!(2026 - 12 - 20))],
            today
        ));
        assert!(!is_closed_for_coming_week(
            &[period(date!(2026 - 12 - 10), date!(2026 - 12 - 19))],
            today
        ));
        assert!(is_closed_for_coming_week(
            &[
                period(date!(2026 - 12 - 17), date!(2026 - 12 - 30)),
                period(date!(2026 - 12 - 14), date!(2026 - 12 - 16)),
            ],
            today
        ));
    }

    #[test]
    fn coordinates_are_exact_and_range_checked() {
        assert_eq!(
            parse_decimal_coord("48,8654321", -90, 90),
            Some(Decimal::new(488_654_321, 7))
        );
        assert_eq!(parse_decimal_coord("91", -90, 90), None);
        assert_eq!(parse_decimal_coord("", -90, 90), None);
        assert_eq!(parse_decimal_coord("north", -90, 90), None);
    }
}
