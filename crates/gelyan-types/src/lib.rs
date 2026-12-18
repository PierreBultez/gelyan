#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]

pub mod config;
pub mod error;
pub mod money;
pub mod order;
pub mod scope;
pub mod time_utils;
pub mod weight;

pub use config::{
    ConfigFieldSchema, ConfigFieldSchemaWithMetadata, ConfigFieldType, ConfigI18nText,
    ConfigSectionCategory, ConfigSectionSchema, ConfigSectionSchemaWithMetadata,
    ConfigSelectOption, ConfigSelectOptionWithMetadata,
};
pub use error::{GelyanError, ProblemDetails};
pub use money::{
    CurrencyCode, CurrencyCodeError, DEFAULT_DISPLAY_LOCALE, Money, NARROW_NO_BREAK_SPACE,
    fits_minor_units, floor_minor_units, format_discount_percent_display_for_locale, format_rate,
    format_rate_display_for_locale, round_currency,
};
pub use order::{
    Address, FulfillmentStatus, OrderNextAction, OrderPaymentStatus, OrderStatus,
    PaymentRefundStatus, PaymentStatus, VatCategoryCode,
};
pub use scope::{Scope, ScopeLevel};
pub use time_utils::{
    TimeError, calendar_year_bounds_utc, calendar_year_in_timezone,
    format_local_datetime_in_timezone, parse_local_date_midnight_utc, parse_local_datetime_utc,
    subtract_calendar_days_in_timezone,
};
pub use weight::{WeightUnit, weight_to_grams};
