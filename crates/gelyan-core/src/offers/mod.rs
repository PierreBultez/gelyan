//! Announced cart reductions (P1.4i): commercial price history, prior prices and publication.
//!
//! See `docs/specs/cart-announced-reductions.md` for the contract and
//! `docs/specs/cart-announced-reductions-implementation.md` for the design.

mod evaluate;
mod facts;
mod guard;
mod partition;
mod project;
mod read;
mod worker;

pub(crate) use guard::{
    OrderSource, guard_all_tx, guard_cart_tx, guard_channel_tx, guard_order_tx, guard_rule_tx,
    share_cart_channel, share_channel, share_store_channel,
};

pub(crate) use read::{
    CartPrices, DraftAudience, cart_references, catalogue_cart_prices, draft_scope,
    provisional_references,
};

pub use evaluate::OfferBlock;
pub use project::{
    GUARD_HOLD_BUDGET, OfferEngine, PreparedOutput, ProjectionLag, ProjectionReport,
    PublishOutcome, next_boundary, pending_channels, projection_lag,
};

pub use worker::ProjectionWorker;

pub use read::{
    DraftScope, ExcludedProduct, PaginatedRuleReferences, PublicationStatus, RulePublication,
    RuleReference, UnverifiedProduct, list_rule_references, rule_publications,
};

use gelyan_types::GelyanError;

fn db_err(err: sqlx::Error) -> GelyanError {
    GelyanError::Internal {
        message: format!("price history database error: {err}"),
    }
}
