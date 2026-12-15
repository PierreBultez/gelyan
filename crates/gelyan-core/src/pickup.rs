//! Carrier-agnostic pick-up point snapshots, French display formatting, recipient
//! mobile validation (E.164), 7-day `Europe/Paris` closure checks, and bounded 15-minute
//! in-memory search caching (`docs/specs/pickup-point-carriers.md`).

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, RwLock};

use gelyan_ext::{ClosurePeriod, OpeningDay, PickupPoint, PickupPointKind};
use gelyan_types::{Address, GelyanError};
use serde::{Deserialize, Serialize};
use time::{Date, Duration, Month, OffsetDateTime};
use uuid::Uuid;

/// Current JSON schema version for `pickup_point_snapshot` columns (`carts`, `orders`, `shipments`).
pub const PICKUP_SNAPSHOT_SCHEMA_V1: u32 = 1;

/// Maximum age of a selection snapshot that may proceed when the carrier times out at PlaceOrder.
pub const RECHECK_TIMEOUT_TOLERANCE: Duration = Duration::hours(24);

/// Search cache TTL per `docs/specs/pickup-point-carriers.md §4` (R1).
pub const PICKUP_CACHE_TTL: Duration = Duration::minutes(15);

/// Maximum entries retained in the in-memory pick-up search cache.
pub const PICKUP_CACHE_MAX_ENTRIES: usize = 2048;

/// Opaque version of the settings of a carrier's module, as they apply to one store: a SHA-256 of
/// the scope, path and last change of every stored value in its scope chain. Holds no value and no
/// secret, survives restarts, and changes whenever a value is saved or reset. `None` when the
/// carrier declares no settings module.
pub async fn pickup_contract_version(
    executor: impl sqlx::PgExecutor<'_>,
    module_id: Option<&str>,
    channel_id: Uuid,
    store_id: Uuid,
) -> Result<Option<String>, GelyanError> {
    let Some(module_id) = module_id else {
        return Ok(None);
    };
    let version: String = sqlx::query_scalar(
        r"
        SELECT 'v1:' || encode(sha256(convert_to(coalesce(string_agg(
                   scope_type || ':' || coalesce(scope_id::text, '') || ':' || path || ':'
                   || extract(epoch FROM updated_at)::text,
                   '|' ORDER BY scope_type, scope_id, path), ''), 'UTF8')), 'hex')
          FROM config_values
         WHERE module_id = $1
           AND ((scope_type = 'global' AND scope_id IS NULL)
             OR (scope_type = 'channel' AND scope_id = $2)
             OR (scope_type = 'store' AND scope_id = $3))
        ",
    )
    .bind(module_id)
    .bind(channel_id)
    .bind(store_id)
    .fetch_one(executor)
    .await
    .map_err(|e| GelyanError::Internal {
        message: format!("cannot read the carrier settings version: {e}"),
    })?;
    Ok(Some(version))
}

/// Exclusive lock on the settings of module `$1`, held by a save until it commits; orders relying
/// on a version of those settings hold the same key shared ([`lock_pickup_contract_version`]).
pub const LOCK_MODULE_SETTINGS_SQL: &str =
    "SELECT pg_advisory_xact_lock(hashtextextended('gelyan:module-settings:' || $1, 0))";

/// Within an order transaction: block saves of `module_id` until commit, then return the version
/// in force. Any save committed earlier is seen; any later save waits for this order.
pub async fn lock_pickup_contract_version(
    tx: &mut sqlx::PgConnection,
    module_id: &str,
    channel_id: Uuid,
    store_id: Uuid,
) -> Result<Option<String>, GelyanError> {
    sqlx::query(
        "SELECT pg_advisory_xact_lock_shared(hashtextextended('gelyan:module-settings:' || $1, 0))",
    )
    .bind(module_id)
    .execute(&mut *tx)
    .await
    .map_err(|e| GelyanError::Internal {
        message: format!("cannot lock the carrier settings: {e}"),
    })?;
    pickup_contract_version(&mut *tx, Some(module_id), channel_id, store_id).await
}

/// Injectable UTC clock for deterministic tests (24 h snapshot tolerance & 7 d Paris closures).
pub type PickupClock = Arc<dyn Fn() -> OffsetDateTime + Send + Sync>;

/// Default production UTC clock.
#[must_use]
pub fn system_pickup_clock() -> PickupClock {
    Arc::new(OffsetDateTime::now_utc)
}

/// One opening slot inside the frozen snapshot, serialized as `{"opens": "HH:MM", "closes": "HH:MM"}`
/// exactly as published in `docs/specs/pickup-point-carriers.md §5`.
///
/// Reading also accepts the legacy positional `["HH:MM", "HH:MM"]` pair so any snapshot written by
/// an earlier P1.4b build stays readable (archives are never rewritten).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SnapshotOpeningSlot {
    pub opens: String,
    pub closes: String,
}

impl<'de> Deserialize<'de> for SnapshotOpeningSlot {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr {
            Named { opens: String, closes: String },
            Pair([String; 2]),
        }
        Ok(match Repr::deserialize(deserializer)? {
            Repr::Named { opens, closes } => Self { opens, closes },
            Repr::Pair([opens, closes]) => Self { opens, closes },
        })
    }
}

/// Weekday opening hours stored inside the frozen JSONB `pickup_point_snapshot` (`§5`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotOpeningDay {
    /// ISO weekday: 1 = Monday ..= 7 = Sunday.
    pub weekday: u8,
    /// Ordered slots (`[{"opens": "09:00", "closes": "12:30"}]`); empty when closed.
    #[serde(default)]
    pub slots: Vec<SnapshotOpeningSlot>,
}

/// Frozen pick-up point snapshot stored in `carts.pickup_point_snapshot`,
/// `orders.pickup_point_snapshot`, `orders.contract_snapshot["pickup_point"]`, and
/// `shipments.pickup_point_snapshot` (`docs/specs/pickup-point-carriers.md §5`).
///
/// Strictly contains public commercial point data only — NEVER shopper or recipient PII.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PickupPointSnapshot {
    pub schema: u32,
    pub carrier_code: String,
    pub method_code: String,
    pub point_id: String,
    pub name: String,
    pub street_lines: Vec<String>,
    pub postcode: String,
    pub city: String,
    pub country_code: String,
    #[serde(default)]
    pub opening_hours: Vec<SnapshotOpeningDay>,
    #[serde(with = "time::serde::rfc3339")]
    pub selected_at: OffsetDateTime,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub checked_at: Option<OffsetDateTime>,
    /// Effective weight limit in grams captured at selection/recheck (omitted if unbounded).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_weight_grams: Option<i64>,
    /// Parcel weight (grams) the carrier itself accepted at the last successful lookup.
    ///
    /// Some carriers do not publish a point's own capacity, so the
    /// proof of eligibility is bound to this weight: a heavier cart must be re-verified by the
    /// carrier and never benefits from the outage tolerance (P14B-002).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked_weight_grams: Option<i64>,
    /// Version of the carrier's settings under which the carrier accepted this point
    /// ([`pickup_contract_version`]). A proof obtained under other settings (another account or
    /// contract product) never benefits from the outage tolerance (P14C-001).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract_version: Option<String>,
}

impl PickupPointSnapshot {
    /// Build a `schema: 1` snapshot from a live carrier [`PickupPoint`].
    #[must_use]
    pub fn from_pickup_point(
        point: &PickupPoint,
        selected_at: OffsetDateTime,
        checked_at: Option<OffsetDateTime>,
    ) -> Self {
        let opening_hours = point
            .opening_hours
            .iter()
            .map(|day| SnapshotOpeningDay {
                weekday: day.weekday,
                slots: day
                    .slots
                    .iter()
                    .map(|s| SnapshotOpeningSlot {
                        opens: format!("{:02}:{:02}", s.opens.hour(), s.opens.minute()),
                        closes: format!("{:02}:{:02}", s.closes.hour(), s.closes.minute()),
                    })
                    .collect(),
            })
            .collect();
        Self {
            schema: PICKUP_SNAPSHOT_SCHEMA_V1,
            carrier_code: point.carrier_code.clone(),
            method_code: point.method_code.clone(),
            point_id: point.id.clone(),
            name: point.name.clone(),
            street_lines: point.street_lines.clone(),
            postcode: point.postcode.clone(),
            city: point.city.clone(),
            country_code: point.country_code.clone(),
            opening_hours,
            selected_at,
            checked_at,
            max_weight_grams: point.max_weight_grams,
            checked_weight_grams: None,
            contract_version: None,
        }
    }

    /// Record the carrier settings under which this point was accepted.
    #[must_use]
    pub fn with_contract_version(mut self, version: Option<String>) -> Self {
        self.contract_version = version;
        self
    }

    /// Whether the proof of this point was obtained under the carrier settings `current`.
    #[must_use]
    pub fn proven_under(&self, current: Option<&str>) -> bool {
        self.contract_version.as_deref() == current
    }

    /// Record the parcel weight the carrier accepted during this lookup.
    #[must_use]
    pub fn with_checked_weight(mut self, weight_grams: i64) -> Self {
        self.checked_weight_grams = Some(weight_grams);
        self
    }

    /// Whether the carrier already confirmed this point for a parcel of `weight_grams`.
    #[must_use]
    pub fn covers_weight(&self, weight_grams: i64) -> bool {
        self.checked_weight_grams.is_some_and(|w| weight_grams <= w)
            && self
                .max_weight_grams
                .is_none_or(|max_w| weight_grams <= max_w)
    }

    /// Refresh public point fields from a successful PlaceOrder re-check while preserving `selected_at`.
    #[must_use]
    pub fn refresh_from(
        &self,
        fresh: &PickupPoint,
        checked_at: OffsetDateTime,
        checked_weight_grams: i64,
    ) -> Self {
        Self::from_pickup_point(fresh, self.selected_at, Some(checked_at))
            .with_checked_weight(checked_weight_grams)
    }

    /// Return a copy marked unverified (`checked_at = None`) when PlaceOrder proceeded during a
    /// carrier outage within the 24-hour tolerance window.
    #[must_use]
    pub fn with_unverified_checked_at(&self) -> Self {
        let mut cloned = self.clone();
        cloned.checked_at = None;
        cloned
    }

    /// Whether `selected_at` is strictly less than 24 hours before `now`.
    #[must_use]
    pub fn is_within_recheck_tolerance(&self, now: OffsetDateTime) -> bool {
        let age = now - self.selected_at;
        age < RECHECK_TIMEOUT_TOLERANCE
    }

    /// Serialize to `serde_json::Value` for SQL JSONB columns.
    pub fn to_json_value(&self) -> Result<serde_json::Value, GelyanError> {
        serde_json::to_value(self).map_err(|e| GelyanError::Internal {
            message: e.to_string(),
        })
    }

    /// Parse from a SQL JSONB column value.
    pub fn from_json_value(value: &serde_json::Value) -> Result<Self, GelyanError> {
        let snap: Self =
            serde_json::from_value(value.clone()).map_err(|_| GelyanError::Validation {
                code: "invalid_pickup_point_snapshot".to_owned(),
                message: "stored pick-up point snapshot is malformed".to_owned(),
                fields: BTreeMap::new(),
            })?;
        if snap.schema != PICKUP_SNAPSHOT_SCHEMA_V1
            || snap.carrier_code.trim().is_empty()
            || snap.method_code.trim().is_empty()
            || snap.point_id.trim().is_empty()
        {
            return Err(GelyanError::Validation {
                code: "invalid_pickup_point_snapshot".to_owned(),
                message: "stored pick-up point snapshot is incomplete".to_owned(),
                fields: BTreeMap::new(),
            });
        }
        Ok(snap)
    }
}

/// Recipient details entered by the shopper for a pick-up point delivery (separate from the
/// public commercial address of the relay point).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PickupRecipientInput {
    pub first_name: String,
    pub last_name: String,
    pub phone: String,
}

/// Validated & normalized recipient details (E.164 mobile phone).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedPickupRecipient {
    pub first_name: String,
    pub last_name: String,
    pub phone_e164: String,
}

/// Maximum length (Unicode scalar values, after trimming) of a pick-up recipient name.
pub const PICKUP_RECIPIENT_NAME_MAX_CHARS: usize = 120;

/// Validate recipient first name, last name, and mobile phone, normalizing phone to E.164.
///
/// Supported mobile formats (FR, BE, LU):
/// - **FR**: `06XXXXXXXX`, `07XXXXXXXX`, `+336XXXXXXXX`, `+337XXXXXXXX` (10 national digits) → `+336…` / `+337…`
/// - **BE**: `04[56789]XXXXXXX`, `+324[56789]XXXXXXX` (10 national digits) → `+324…`
/// - **LU**: `6XXXXXXXX`, `+3526XXXXXXXX` (9 national digits starting with `6`) → `+3526…`
/// - Leading `00` is accepted as an alias for `+`; spaces, dots, hyphens, and parentheses are ignored.
/// - International `+33`/`+32`/`+352` mobiles are accepted across enabled countries so cross-border
///   shoppers (e.g. FR mobile collecting in BE/LU) can receive carrier SMS notifications.
pub fn validate_pickup_recipient(
    input: &PickupRecipientInput,
    point_country_code: &str,
) -> Result<ValidatedPickupRecipient, GelyanError> {
    let mut fields = BTreeMap::new();
    let first_name = input.first_name.trim().to_owned();
    let last_name = input.last_name.trim().to_owned();

    let name_error = |value: &str, missing: &str, too_long: &str| {
        if value.is_empty() {
            Some(vec![missing.to_owned()])
        } else if value.chars().count() > PICKUP_RECIPIENT_NAME_MAX_CHARS {
            Some(vec![too_long.to_owned()])
        } else {
            None
        }
    };
    if let Some(msg) = name_error(
        &first_name,
        "Le prénom du destinataire est obligatoire.",
        "Le prénom du destinataire ne doit pas dépasser 120 caractères.",
    ) {
        fields.insert("first_name".to_owned(), msg);
    }
    if let Some(msg) = name_error(
        &last_name,
        "Le nom du destinataire est obligatoire.",
        "Le nom du destinataire ne doit pas dépasser 120 caractères.",
    ) {
        fields.insert("last_name".to_owned(), msg);
    }

    let phone_e164 = match normalize_mobile_phone_e164(&input.phone, point_country_code) {
        Some(e164) => e164,
        None => {
            fields.insert(
                "phone".to_owned(),
                vec![
                    "Saisissez un numéro de téléphone mobile valide (France, Belgique ou Luxembourg)."
                        .to_owned(),
                ],
            );
            String::new()
        }
    };

    if !fields.is_empty() {
        return Err(GelyanError::Validation {
            code: "invalid_pickup_recipient".to_owned(),
            message: "Recipient details for pick-up point delivery are invalid".to_owned(),
            fields,
        });
    }

    Ok(ValidatedPickupRecipient {
        first_name,
        last_name,
        phone_e164,
    })
}

/// Normalize a FR / BE / LU mobile phone number into strict E.164 (`+33…`, `+32…`, `+352…`).
///
/// Returns `None` for empty inputs, landlines, wrong digit counts, or unsupported prefixes.
#[must_use]
pub fn normalize_mobile_phone_e164(raw: &str, default_country: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Strip standard formatting characters only; reject unexpected letters/symbols.
    let mut cleaned = String::with_capacity(trimmed.len());
    for (idx, ch) in trimmed.chars().enumerate() {
        if ch.is_ascii_digit() {
            cleaned.push(ch);
        } else if ch == '+' && idx == 0 {
            cleaned.push('+');
        } else if matches!(ch, ' ' | '.' | '-' | '(' | ')' | '\u{00A0}') {
            continue;
        } else {
            return None;
        }
    }

    let international = if let Some(rest) = cleaned.strip_prefix("00") {
        format!("+{rest}")
    } else {
        cleaned
    };

    if let Some(digits) = international.strip_prefix("+33") {
        let national = digits.strip_prefix('0').unwrap_or(digits);
        if is_valid_fr_mobile_9(national) {
            return Some(format!("+33{national}"));
        }
        return None;
    }
    if let Some(digits) = international.strip_prefix("+32") {
        let national = digits.strip_prefix('0').unwrap_or(digits);
        if is_valid_be_mobile_9(national) {
            return Some(format!("+32{national}"));
        }
        return None;
    }
    if let Some(digits) = international.strip_prefix("+352") {
        if is_valid_lu_mobile_9(digits) {
            return Some(format!("+352{digits}"));
        }
        return None;
    }
    if international.starts_with('+') {
        return None;
    }

    // National format interpreted according to the relay point's country code.
    match default_country.trim().to_ascii_uppercase().as_str() {
        "BE" => {
            let national = international.strip_prefix('0')?;
            is_valid_be_mobile_9(national).then(|| format!("+32{national}"))
        }
        "LU" => is_valid_lu_mobile_9(&international).then(|| format!("+352{international}")),
        // FR (and default fallback)
        _ => {
            let national = international.strip_prefix('0')?;
            is_valid_fr_mobile_9(national).then(|| format!("+33{national}"))
        }
    }
}

fn is_valid_fr_mobile_9(digits: &str) -> bool {
    digits.len() == 9
        && digits.bytes().all(|b| b.is_ascii_digit())
        && (digits.starts_with('6') || digits.starts_with('7'))
}

fn is_valid_be_mobile_9(digits: &str) -> bool {
    let bytes = digits.as_bytes();
    bytes.len() == 9
        && bytes.iter().all(u8::is_ascii_digit)
        && bytes[0] == b'4'
        && matches!(bytes[1], b'5' | b'6' | b'7' | b'8' | b'9')
}

fn is_valid_lu_mobile_9(digits: &str) -> bool {
    digits.len() == 9 && digits.bytes().all(|b| b.is_ascii_digit()) && digits.starts_with('6')
}

/// Compose the order/cart shipping [`Address`] from the shopper's recipient details and the
/// carrier's public pick-up point address.
///
/// The point's `country_code` drives destination VAT and Factur-X `ShipToTradeParty` stays
/// aligned with the actual delivery location.
#[must_use]
pub fn build_relay_shipping_address(
    recipient: &ValidatedPickupRecipient,
    snapshot: &PickupPointSnapshot,
) -> Address {
    let street_line1 = snapshot
        .street_lines
        .first()
        .cloned()
        .unwrap_or_else(|| snapshot.name.clone());
    let street_line2 = if snapshot.street_lines.len() > 1 {
        Some(snapshot.street_lines[1..].join(", "))
    } else {
        None
    };

    Address {
        first_name: recipient.first_name.clone(),
        last_name: recipient.last_name.clone(),
        company: Some(snapshot.name.clone()),
        street_line1,
        street_line2,
        city: snapshot.city.clone(),
        region: None,
        postcode: snapshot.postcode.clone(),
        country_code: snapshot.country_code.clone(),
        phone: Some(recipient.phone_e164.clone()),
    }
}

/// Validate and normalize a search postcode for a supported country (`FR`, `BE`, `LU`).
pub fn validate_search_postcode(
    country_code: &str,
    raw_postcode: &str,
) -> Result<String, GelyanError> {
    let country = country_code.trim().to_ascii_uppercase();
    let trimmed = raw_postcode.trim().to_ascii_uppercase();
    // LU accepts `1111`, `L-1111`, `L 1111` and `L1111` (P14B-020, same rule as the storefront).
    let normalized = if country == "LU" {
        trimmed
            .strip_prefix('L')
            .map(|rest| rest.trim_start_matches(['-', ' ']))
            .unwrap_or(&trimmed)
            .trim()
            .to_owned()
    } else {
        trimmed
    };

    let valid = match country.as_str() {
        "FR" => normalized.len() == 5 && normalized.bytes().all(|b| b.is_ascii_digit()),
        "BE" => {
            normalized.len() == 4
                && normalized.bytes().all(|b| b.is_ascii_digit())
                && !normalized.starts_with('0')
        }
        "LU" => normalized.len() == 4 && normalized.bytes().all(|b| b.is_ascii_digit()),
        _ => {
            (2..=12).contains(&normalized.len())
                && normalized
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b' ' || b == b'-')
        }
    };

    if !valid {
        let mut fields = BTreeMap::new();
        let msg = match country.as_str() {
            "FR" => "Saisissez un code postal français à 5 chiffres (ex. 75011).".to_owned(),
            "BE" => "Saisissez un code postal belge à 4 chiffres (ex. 1000).".to_owned(),
            "LU" => "Saisissez un code postal luxembourgeois à 4 chiffres (ex. 1111).".to_owned(),
            _ => "Le code postal saisi est invalide.".to_owned(),
        };
        fields.insert("postcode".to_owned(), vec![msg]);
        return Err(GelyanError::Validation {
            code: "invalid_postcode".to_owned(),
            message: "Invalid postcode for destination country".to_owned(),
            fields,
        });
    }

    Ok(normalized)
}

/// Convert a UTC `OffsetDateTime` to today's civil [`time::Date`] in `Europe/Paris` using `jiff`.
#[must_use]
pub fn today_in_paris(now_utc: OffsetDateTime) -> Date {
    if let Ok(ts) = jiff::Timestamp::from_second(now_utc.unix_timestamp())
        && let Ok(tz) = jiff::tz::TimeZone::get("Europe/Paris")
    {
        let dt = tz.to_datetime(ts);
        let d = dt.date();
        if let Ok(month) = Month::try_from(u8::try_from(d.month()).unwrap_or(1))
            && let Ok(date) = Date::from_calendar_date(
                i32::from(d.year()),
                month,
                u8::try_from(d.day()).unwrap_or(1),
            )
        {
            return date;
        }
    }
    now_utc.date()
}

pub use gelyan_ext::is_closed_for_coming_week as is_closed_for_next_7_days;

/// Format a distance in meters for French storefront display (`850 m`, `2,4 km`, `2 km`).
///
/// Uses exact integer arithmetic (zero floats, zero raw `{:.N}` formatting).
#[must_use]
pub fn format_distance_fr(meters: u32) -> String {
    if meters < 1_000 {
        return format!("{meters} m");
    }
    let tenths = (u64::from(meters) + 50) / 100;
    let km = tenths / 10;
    let frac = tenths % 10;
    if frac == 0 {
        format!("{km} km")
    } else {
        format!("{km},{frac} km")
    }
}

/// Pre-formatted opening day for display in French (`Lundi` .. `Dimanche`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormattedOpeningDay {
    pub weekday: u8,
    pub day_label: String,
    pub hours_display: String,
}

/// Pre-formatted upcoming closure period in French (`Fermé du 24 décembre 2026 au 26 décembre 2026`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormattedClosure {
    pub from: String,
    pub to: String,
    pub display: String,
}

/// French weekday label for ISO weekday `1..=7`.
#[must_use]
pub fn french_weekday_label(weekday: u8) -> &'static str {
    match weekday {
        1 => "Lundi",
        2 => "Mardi",
        3 => "Mercredi",
        4 => "Jeudi",
        5 => "Vendredi",
        6 => "Samedi",
        7 => "Dimanche",
        _ => "Jour",
    }
}

/// French month label for `time::Month`.
#[must_use]
pub fn french_month_label(month: Month) -> &'static str {
    match month {
        Month::January => "janvier",
        Month::February => "février",
        Month::March => "mars",
        Month::April => "avril",
        Month::May => "mai",
        Month::June => "juin",
        Month::July => "juillet",
        Month::August => "août",
        Month::September => "septembre",
        Month::October => "octobre",
        Month::November => "novembre",
        Month::December => "décembre",
    }
}

/// Format a civil date in French (`24 décembre 2026`).
#[must_use]
pub fn format_date_fr(date: Date) -> String {
    format!(
        "{} {} {}",
        date.day(),
        french_month_label(date.month()),
        date.year()
    )
}

/// Format a UTC timestamp in `Europe/Paris` for French display (`14 décembre 2026 à 10:30`).
#[must_use]
pub fn format_datetime_fr_paris(dt: OffsetDateTime) -> String {
    if let Ok(ts) = jiff::Timestamp::from_second(dt.unix_timestamp())
        && let Ok(tz) = jiff::tz::TimeZone::get("Europe/Paris")
    {
        let local = tz.to_datetime(ts);
        let d = local.date();
        let t = local.time();
        let month = Month::try_from(u8::try_from(d.month()).unwrap_or(1)).unwrap_or(Month::January);
        return format!(
            "{} {} {} à {:02}:{:02}",
            d.day(),
            french_month_label(month),
            d.year(),
            t.hour(),
            t.minute()
        );
    }
    format!(
        "{} à {:02}:{:02}",
        format_date_fr(dt.date()),
        dt.hour(),
        dt.minute()
    )
}

/// Label of a weekday the carrier says nothing about. Never shown as closed.
const HOURS_NOT_PROVIDED_FR: &str = "Non communiqué";

/// Format carrier [`OpeningDay`] entries into display-ready `fr-FR` rows (Monday..Sunday).
///
/// A day listed without slot is closed; a day the carrier does not list is unknown. No listed day
/// at all means the hours are unknown: no row.
#[must_use]
pub fn format_opening_hours_fr(days: &[OpeningDay]) -> Vec<FormattedOpeningDay> {
    if days.is_empty() {
        return Vec::new();
    }
    (1..=7_u8)
        .map(|weekday| {
            let day = days.iter().find(|d| d.weekday == weekday);
            let hours_display = match day {
                Some(d) if !d.slots.is_empty() => d
                    .slots
                    .iter()
                    .map(|s| {
                        format!(
                            "{:02}:{:02} – {:02}:{:02}",
                            s.opens.hour(),
                            s.opens.minute(),
                            s.closes.hour(),
                            s.closes.minute()
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(", "),
                Some(_) => "Fermé".to_owned(),
                None => HOURS_NOT_PROVIDED_FR.to_owned(),
            };
            FormattedOpeningDay {
                weekday,
                day_label: french_weekday_label(weekday).to_owned(),
                hours_display,
            }
        })
        .collect()
}

/// Format snapshot opening hours (`SnapshotOpeningDay`), with the rules of
/// [`format_opening_hours_fr`].
#[must_use]
pub fn format_snapshot_opening_hours_fr(days: &[SnapshotOpeningDay]) -> Vec<FormattedOpeningDay> {
    if days.is_empty() {
        return Vec::new();
    }
    (1..=7_u8)
        .map(|weekday| {
            let day = days.iter().find(|d| d.weekday == weekday);
            let hours_display = match day {
                Some(d) if !d.slots.is_empty() => d
                    .slots
                    .iter()
                    .map(|slot| format!("{} – {}", slot.opens, slot.closes))
                    .collect::<Vec<_>>()
                    .join(", "),
                Some(_) => "Fermé".to_owned(),
                None => HOURS_NOT_PROVIDED_FR.to_owned(),
            };
            FormattedOpeningDay {
                weekday,
                day_label: french_weekday_label(weekday).to_owned(),
                hours_display,
            }
        })
        .collect()
}

/// Format carrier closures into display-ready `fr-FR` strings.
#[must_use]
pub fn format_closures_fr(closures: &[ClosurePeriod]) -> Vec<FormattedClosure> {
    closures
        .iter()
        .map(|c| {
            let from_iso = format!(
                "{:04}-{:02}-{:02}",
                c.from.year(),
                u8::from(c.from.month()),
                c.from.day()
            );
            let to_iso = format!(
                "{:04}-{:02}-{:02}",
                c.to.year(),
                u8::from(c.to.month()),
                c.to.day()
            );
            let display = if c.from == c.to {
                format!("Fermé le {}", format_date_fr(c.from))
            } else {
                format!(
                    "Fermé du {} au {}",
                    format_date_fr(c.from),
                    format_date_fr(c.to)
                )
            };
            FormattedClosure {
                from: from_iso,
                to: to_iso,
                display,
            }
        })
        .collect()
}

/// French display label for [`PickupPointKind`].
#[must_use]
pub fn format_point_kind_fr(kind: PickupPointKind) -> &'static str {
    match kind {
        PickupPointKind::Shop => "Commerce de proximité",
        PickupPointKind::Locker => "Consigne automatique",
        PickupPointKind::Other => "Point relais",
    }
}

/// Cache key for in-memory 15-minute pick-up point search responses (`§4`).
///
/// Includes `channel_id` and `weight_band_grams` so channels with different credentials or
/// carts in different weight bands never collide.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PickupSearchCacheKey {
    pub channel_id: Uuid,
    pub carrier_code: String,
    pub method_code: String,
    pub country_code: String,
    pub postcode: String,
    pub city: Option<String>,
    pub weight_band_grams: i64,
    pub max_results: u8,
    /// Version of the carrier settings the answer depends on (account, contract product).
    pub config_version: Option<u64>,
}

#[derive(Debug, Clone)]
struct CacheEntry {
    points: Vec<PickupPoint>,
    inserted_at: OffsetDateTime,
}

/// Bounded in-memory 15-minute cache for pick-up point search queries.
#[derive(Clone)]
pub struct PickupSearchCache {
    inner: Arc<RwLock<HashMap<PickupSearchCacheKey, CacheEntry>>>,
    ttl: Duration,
    max_entries: usize,
    clock: PickupClock,
}

impl std::fmt::Debug for PickupSearchCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PickupSearchCache")
            .field("ttl_secs", &self.ttl.whole_seconds())
            .field("max_entries", &self.max_entries)
            .finish()
    }
}

impl Default for PickupSearchCache {
    fn default() -> Self {
        Self::new(
            PICKUP_CACHE_TTL,
            PICKUP_CACHE_MAX_ENTRIES,
            system_pickup_clock(),
        )
    }
}

impl PickupSearchCache {
    #[must_use]
    pub fn new(ttl: Duration, max_entries: usize, clock: PickupClock) -> Self {
        Self {
            inner: Arc::new(RwLock::new(HashMap::new())),
            ttl,
            max_entries: max_entries.max(1),
            clock,
        }
    }

    /// Look up a cached search result if still within the 15-minute TTL.
    #[must_use]
    pub fn get(&self, key: &PickupSearchCacheKey) -> Option<Vec<PickupPoint>> {
        let now = (self.clock)();
        let guard = self.inner.read().ok()?;
        let entry = guard.get(key)?;
        if now - entry.inserted_at < self.ttl {
            Some(entry.points.clone())
        } else {
            None
        }
    }

    /// Insert a search result, pruning expired entries and evicting the oldest entry if full.
    pub fn insert(&self, key: PickupSearchCacheKey, points: Vec<PickupPoint>) {
        let now = (self.clock)();
        let Ok(mut guard) = self.inner.write() else {
            return;
        };
        guard.retain(|_, v| now - v.inserted_at < self.ttl);
        if !guard.contains_key(&key)
            && guard.len() >= self.max_entries
            && let Some(oldest_key) = guard
                .iter()
                .min_by_key(|(_, v)| v.inserted_at)
                .map(|(k, _)| k.clone())
        {
            guard.remove(&oldest_key);
        }
        guard.insert(
            key,
            CacheEntry {
                points,
                inserted_at: now,
            },
        );
    }

    /// Current cached entry count (diagnostic / test helper).
    #[must_use]
    pub fn len(&self) -> usize {
        self.inner.read().map(|g| g.len()).unwrap_or(0)
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicI64, Ordering};

    use super::*;
    use time::macros::date;

    #[test]
    fn mobile_phone_normalization_fr_be_lu() {
        // France
        assert_eq!(
            normalize_mobile_phone_e164("06 12 34 56 78", "FR").as_deref(),
            Some("+33612345678")
        );
        assert_eq!(
            normalize_mobile_phone_e164("+33 7.98.76.54.32", "FR").as_deref(),
            Some("+33798765432")
        );
        assert_eq!(
            normalize_mobile_phone_e164("0033612345678", "FR").as_deref(),
            Some("+33612345678")
        );
        // Reject FR landline
        assert!(normalize_mobile_phone_e164("01 42 68 53 00", "FR").is_none());

        // Belgium
        assert_eq!(
            normalize_mobile_phone_e164("0475 12 34 56", "BE").as_deref(),
            Some("+32475123456")
        );
        assert_eq!(
            normalize_mobile_phone_e164("+32 495 11 22 33", "FR").as_deref(),
            Some("+32495112233")
        );
        // Reject BE landline
        assert!(normalize_mobile_phone_e164("02 555 12 34", "BE").is_none());

        // Luxembourg
        assert_eq!(
            normalize_mobile_phone_e164("621 123 456", "LU").as_deref(),
            Some("+352621123456")
        );
        assert_eq!(
            normalize_mobile_phone_e164("+352 691 987 654", "FR").as_deref(),
            Some("+352691987654")
        );
        assert!(normalize_mobile_phone_e164("26 12 34 56", "LU").is_none());
    }

    #[test]
    fn distance_formatting_fr_uses_integer_math() {
        assert_eq!(format_distance_fr(0), "0 m");
        assert_eq!(format_distance_fr(850), "850 m");
        assert_eq!(format_distance_fr(999), "999 m");
        assert_eq!(format_distance_fr(1_000), "1 km");
        assert_eq!(format_distance_fr(2_360), "2,4 km");
        assert_eq!(format_distance_fr(2_449), "2,4 km");
        assert_eq!(format_distance_fr(2_450), "2,5 km");
    }

    #[test]
    fn closures_and_7_day_check() {
        let today = date!(2026 - 12 - 14);
        assert!(!is_closed_for_next_7_days(
            &[ClosurePeriod {
                from: date!(2026 - 12 - 15),
                to: date!(2026 - 12 - 20),
            }],
            today
        ));
        assert!(is_closed_for_next_7_days(
            &[ClosurePeriod {
                from: date!(2026 - 12 - 14),
                to: date!(2026 - 12 - 20),
            }],
            today
        ));
    }

    #[test]
    fn cache_honors_ttl_and_max_entries_bound() {
        let now_secs = Arc::new(AtomicI64::new(1_800_000_000));
        let clock_ref = Arc::clone(&now_secs);
        let clock: PickupClock = Arc::new(move || {
            OffsetDateTime::from_unix_timestamp(clock_ref.load(Ordering::SeqCst))
                .unwrap_or(OffsetDateTime::UNIX_EPOCH)
        });
        let cache = PickupSearchCache::new(Duration::minutes(15), 2, clock);
        let ch = Uuid::now_v7();
        let make_key = |cp: &str| PickupSearchCacheKey {
            channel_id: ch,
            carrier_code: "mondial_relay".to_owned(),
            method_code: "relay".to_owned(),
            country_code: "FR".to_owned(),
            postcode: cp.to_owned(),
            city: None,
            weight_band_grams: 1_000,
            max_results: 10,
            config_version: None,
        };

        cache.insert(make_key("75011"), Vec::new());
        assert!(cache.get(&make_key("75011")).is_some());

        now_secs.fetch_add(60, Ordering::SeqCst);
        cache.insert(make_key("75012"), Vec::new());
        now_secs.fetch_add(60, Ordering::SeqCst);
        cache.insert(make_key("75013"), Vec::new());
        // Bound = 2 -> oldest ("75011") evicted.
        assert_eq!(cache.len(), 2);
        assert!(cache.get(&make_key("75011")).is_none());
        assert!(cache.get(&make_key("75013")).is_some());

        // Advance past 15 minutes -> expired.
        now_secs.fetch_add(16 * 60, Ordering::SeqCst);
        assert!(cache.get(&make_key("75013")).is_none());
    }
}

#[cfg(test)]
mod p14b_026_spec_example_tests {
    use super::*;
    use serde_json::json;

    /// The approved `schema: 1` example of `docs/specs/pickup-point-carriers.md §5`, extended with
    /// a split day (two slots) and a closed day, must read back and serialize in the same shape.
    #[test]
    fn spec_section_5_example_round_trips_with_named_slots() {
        let spec = json!({
            "schema": 1,
            "carrier_code": "mondial_relay",
            "method_code": "relay",
            "point_id": "012345",
            "name": "Tabac de la Place",
            "street_lines": ["12 place de la République"],
            "postcode": "75011",
            "city": "Paris",
            "country_code": "FR",
            "opening_hours": [
                { "weekday": 1, "slots": [{ "opens": "09:00", "closes": "19:00" }] },
                { "weekday": 2, "slots": [
                    { "opens": "09:00", "closes": "12:00" },
                    { "opens": "14:00", "closes": "19:00" }
                ] },
                { "weekday": 7, "slots": [] }
            ],
            "selected_at": "2026-12-12T14:03:11Z",
            "checked_at": "2026-12-12T14:09:40Z"
        });
        let snap = PickupPointSnapshot::from_json_value(&spec).expect("spec §5 example reads back");
        assert_eq!(snap.opening_hours.len(), 3);
        assert_eq!(snap.opening_hours[1].slots.len(), 2);
        assert_eq!(snap.opening_hours[1].slots[1].opens, "14:00");
        assert!(snap.opening_hours[2].slots.is_empty(), "closed day");
        let back = serde_json::to_value(&snap).expect("serialize");
        assert_eq!(
            back["opening_hours"], spec["opening_hours"],
            "named slots on write"
        );
        assert_eq!(back["checked_at"], spec["checked_at"]);
        assert!(back.get("checked_weight_grams").is_none());

        // Legacy rows written as `[opens, closes]` pairs still read back.
        let mut legacy = spec.clone();
        legacy["opening_hours"] = json!([{ "weekday": 1, "slots": [["09:00", "19:00"]] }]);
        let legacy = PickupPointSnapshot::from_json_value(&legacy).expect("legacy pair");
        assert_eq!(legacy.opening_hours[0].slots[0].closes, "19:00");

        // `checked_at: null` (pre-order check timed out) is accepted.
        let mut unverified = spec;
        unverified["checked_at"] = serde_json::Value::Null;
        assert!(
            PickupPointSnapshot::from_json_value(&unverified)
                .unwrap()
                .checked_at
                .is_none()
        );
    }
}
