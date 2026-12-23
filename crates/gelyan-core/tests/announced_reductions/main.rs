//! Sprint P1.4i — announced cart reductions (`docs/specs/cart-announced-reductions.md`).
//!
//! Every business operation runs as `gelyan_app` on native PostgreSQL. The clock of the price
//! history only moves because the tests own the schema of a disposable database.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "acceptance tests: a failed setup or assertion must stop the test at once"
)]

mod bench;
mod cart;
mod concurrency;
mod fiscal;
mod freshness;
mod history;
mod orderable;
mod privacy;
mod relaunch;

mod sql;
mod support;
mod thresholds;
