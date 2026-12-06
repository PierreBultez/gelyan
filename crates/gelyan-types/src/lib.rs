#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

pub mod config;
pub mod error;
pub mod money;
pub mod order;
pub mod scope;
pub mod time_utils;

pub use config::{ConfigFieldSchema, ConfigFieldType, ConfigSectionSchema, ConfigSelectOption};
pub use error::{GelyanError, ProblemDetails};
pub use money::{
    CurrencyCode, CurrencyCodeError, DEFAULT_DISPLAY_LOCALE, Money, NARROW_NO_BREAK_SPACE,
    floor_minor_units, format_rate, round_currency,
};
pub use order::{
    Address, FulfillmentStatus, OrderPaymentStatus, OrderStatus, PaymentStatus, VatCategoryCode,
};
pub use scope::{Scope, ScopeLevel};
pub use time_utils::{
    TimeError, calendar_year_bounds_utc, calendar_year_in_timezone,
    subtract_calendar_days_in_timezone,
};
