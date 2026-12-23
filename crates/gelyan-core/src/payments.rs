//! Sprint 4 PSP Payment Attempt Retry Protocol, Drift-Safe Session Expiry Alignment,
//! Single-Transaction Webhook Idempotency (`webhook_events`), and Anomaly Refund Guard (`payment_refunds`).
//!
//! Normative reference: `docs/specs/checkout-and-payment-state-machine.md §6`.
//! Strictly zero Axum / HTTP framework dependencies.

use std::collections::BTreeMap;

use gelyan_ext::{
    ExpireSessionOutcome, PaymentExpiryPolicy, PaymentInitiationContext, PaymentProvider,
};
use gelyan_types::{CurrencyCode, GelyanError, Money};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{PgPool, Postgres, Row, Transaction};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::cart::hash_opaque_token;
use crate::catalog::parse_currency;
use crate::credit_refunds::{ProviderRefundUpdate, lock_credit_refund, reconcile_credit_refund};
use crate::orders::{PaymentSettlementEvent, emit_payment_settlement_event};

/// Threshold after which a `'pending'` `order_payments` row with `provider_transaction_id IS NULL`
/// is considered a crashed/timed-out in-flight attempt and safely replayed with the SAME
/// `attempt_number` and `Idempotency-Key` (`§6.3`). Strictly greater than the 30s Stripe HTTP timeout.
pub const IN_FLIGHT_ATTEMPT_STALE_AFTER_SECS: i64 = 60;

/// Minimum remaining lifetime required by Stripe Checkout Sessions (`§6.2`).
pub const STRIPE_MIN_SESSION_EXPIRY_MINUTES: i64 = 31;
/// Maximum lifetime accepted by Stripe Checkout Sessions (`24h - 1m`, `M3`).
pub const STRIPE_MAX_SESSION_EXPIRY_MINUTES: i64 = 24 * 60 - 1;

/// Outbox job type executed by `gelyan-payment-stripe` worker handler to issue a Stripe refund.
pub const JOB_TYPE_STRIPE_EXECUTE_REFUND: &str = "stripe.execute_refund";
/// Outbox job type executed by `gelyan-payment-stripe` worker handler to expire an open Stripe session on order cancel/expiry.
pub const JOB_TYPE_STRIPE_EXPIRE_SESSION: &str = "stripe.expire_session";
/// Outbox job type alerting Admin/Ops of a late webhook, overpayment, or currency mismatch anomaly.
pub const JOB_TYPE_ADMIN_ALERT_PAYMENT_ANOMALY: &str = "admin.alert_payment_anomaly";

/// Extract strict `(scheme_lower, host_port_lower)` origin from an HTTP(S) URL, rejecting
/// credentials (`@`), backslashes, whitespace, control characters, or non-HTTP(S) schemes.
fn parse_strict_http_origin(raw: &str) -> Option<(String, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.starts_with("//")
        || trimmed
            .bytes()
            .any(|b| b <= 0x20 || b == 0x7f || b == b'\\')
    {
        return None;
    }
    let (scheme, rest) = if let Some(r) = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("HTTPS://"))
    {
        ("https".to_owned(), r)
    } else if let Some(r) = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("HTTP://"))
    {
        ("http".to_owned(), r)
    } else {
        // Case-insensitive scheme fallback for mixed-case schemes like `Https://`
        let lower_prefix = trimmed.get(..8).map(str::to_ascii_lowercase);
        if lower_prefix.as_deref() == Some("https://") {
            ("https".to_owned(), &trimmed[8..])
        } else if trimmed.get(..7).map(str::to_ascii_lowercase).as_deref() == Some("http://") {
            ("http".to_owned(), &trimmed[7..])
        } else {
            return None;
        }
    };

    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    Some((scheme, authority.to_ascii_lowercase()))
}

/// Validate a client-supplied payment redirect URL strictly against the store's configured origin
/// (`M2` — prevents open redirect / phishing via `POST /api/store/v1/orders/{id}/payment-attempts`).
pub fn validate_redirect_url(
    raw: &str,
    store_base_url: &str,
    field_name: &str,
) -> Result<String, GelyanError> {
    let expected =
        parse_strict_http_origin(store_base_url).ok_or_else(|| GelyanError::Internal {
            message: "store base_url is not a valid HTTP(S) origin".to_owned(),
        })?;
    let trimmed = raw.trim();
    match parse_strict_http_origin(trimmed) {
        Some(actual) if actual == expected => Ok(trimmed.to_owned()),
        _ => {
            let mut fields = BTreeMap::new();
            fields.insert(
                field_name.to_owned(),
                vec![
                    "redirect URL must share the exact scheme and host[:port] of the store origin"
                        .to_owned(),
                ],
            );
            Err(GelyanError::Validation {
                code: "invalid_redirect_url".to_owned(),
                message: format!("{field_name} must target the configured store origin"),
                fields,
            })
        }
    }
}

/// Input payload for creating a serialized payment retry attempt (`POST /api/store/v1/orders/{id}/payment-attempts`).
#[derive(Debug, Clone)]
pub struct CreatePaymentAttemptInput {
    pub order_id: Uuid,
    pub tracking_token: String,
    pub payment_provider_code: String,
    pub success_url: Option<String>,
    pub cancel_url: Option<String>,
}

/// Output returned after creating or replaying a hosted PSP payment attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaymentAttemptOutput {
    pub order_id: Uuid,
    pub order_number: String,
    pub order_payment_id: Uuid,
    pub attempt_number: i32,
    pub provider_code: String,
    pub provider_transaction_id: Option<String>,
    pub redirect_url: Option<String>,
    pub session_expires_at: Option<OffsetDateTime>,
    pub order_expires_at: Option<OffsetDateTime>,
}

/// Align `session.expires_at` strictly inside `[now_p2 + 31 min, orders.expires_at - buffer]` (`§6.2`).
///
/// Executes a short standalone SQL transaction ONLY when `remaining < 31 minutes` (delayed Phase 2
/// or late retry) to extend `orders.expires_at` within `max_reservation_minutes`, returning
/// `409 Conflict (order_expiry_window_exhausted)` if the total reservation cap would be exceeded.
pub async fn align_session_expiry_outside_tx(
    pool: &PgPool,
    order_id: Uuid,
    policy: PaymentExpiryPolicy,
    now_p2: OffsetDateTime,
) -> Result<(Option<OffsetDateTime>, Option<OffsetDateTime>), GelyanError> {
    let Some(session_mins) = policy.session_expiry_minutes else {
        return Ok((None, None));
    };

    let buffer_mins = policy.order_expiry_buffer_minutes.max(1);
    let buffer = Duration::minutes(buffer_mins);
    let min_session = Duration::minutes(STRIPE_MIN_SESSION_EXPIRY_MINUTES);

    let snapshot = sqlx::query!(
        "SELECT order_status, created_at, expires_at FROM orders WHERE id = $1",
        order_id,
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("order {order_id}"),
    })?;

    if snapshot.order_status != "pending" {
        return Err(GelyanError::Conflict {
            code: "order_not_pending".to_owned(),
            message: format!(
                "order {order_id} is in status '{}' and cannot open a payment session",
                snapshot.order_status
            ),
        });
    }

    let Some(current_order_exp) = snapshot.expires_at else {
        return Err(GelyanError::Conflict {
            code: "order_expiry_missing".to_owned(),
            message: format!("pending order {order_id} has no expires_at window"),
        });
    };

    let max_session_cap = now_p2 + Duration::minutes(STRIPE_MAX_SESSION_EXPIRY_MINUTES);
    let target_session_exp = (current_order_exp - buffer).min(max_session_cap);
    if target_session_exp >= now_p2 + min_session {
        return Ok((Some(target_session_exp), Some(current_order_exp)));
    }

    // Delayed Phase 2 or late retry (`remaining < 31 minutes`): extend `orders.expires_at` inside
    // a short SQL TX while strictly enforcing `max_reservation_minutes` (`§6.2` Step 4).
    let mut tx = pool.begin().await.map_err(db_err)?;
    let locked = sqlx::query!(
        "SELECT order_status, created_at, expires_at FROM orders WHERE id = $1 FOR UPDATE",
        order_id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("order {order_id}"),
    })?;

    if locked.order_status != "pending" {
        tx.rollback().await.map_err(db_err)?;
        return Err(GelyanError::Conflict {
            code: "order_not_pending".to_owned(),
            message: format!(
                "order {order_id} is no longer pending (status '{}')",
                locked.order_status
            ),
        });
    }

    let desired_session_mins = session_mins.clamp(
        STRIPE_MIN_SESSION_EXPIRY_MINUTES,
        STRIPE_MAX_SESSION_EXPIRY_MINUTES,
    );
    let new_session_exp = now_p2 + Duration::minutes(desired_session_mins);
    let new_order_exp = new_session_exp + buffer;

    if let Some(max_res_mins) = policy.max_reservation_minutes {
        let cap = locked.created_at + Duration::minutes(max_res_mins);
        if new_order_exp > cap {
            // Try tightening down to the 31-minute Stripe minimum before rejecting.
            let min_new_session = now_p2 + min_session;
            let min_new_order = min_new_session + buffer;
            if min_new_order > cap {
                tx.rollback().await.map_err(db_err)?;
                return Err(GelyanError::Conflict {
                    code: "order_expiry_window_exhausted".to_owned(),
                    message: "maximum stock reservation window exceeded; please place a new order"
                        .to_owned(),
                });
            }
            sqlx::query!(
                r#"
                UPDATE orders
                SET expires_at = $1, updated_at = now()
                WHERE id = $2 AND order_status = 'pending'
                "#,
                min_new_order,
                order_id,
            )
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
            tx.commit().await.map_err(db_err)?;
            return Ok((Some(min_new_session), Some(min_new_order)));
        }
    }

    sqlx::query!(
        r#"
        UPDATE orders
        SET expires_at = $1, updated_at = now()
        WHERE id = $2 AND order_status = 'pending'
        "#,
        new_order_exp,
        order_id,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;
    tx.commit().await.map_err(db_err)?;

    Ok((Some(new_session_exp), Some(new_order_exp)))
}

/// Execute the 4-step concurrency-safe payment retry & stale in-flight recovery protocol (`§6.3`).
pub async fn create_order_payment_attempt(
    pool: &PgPool,
    input: &CreatePaymentAttemptInput,
    payment_provider: &dyn PaymentProvider,
) -> Result<PaymentAttemptOutput, GelyanError> {
    create_order_payment_attempt_with_clock(
        pool,
        input,
        payment_provider,
        None,
        IN_FLIGHT_ATTEMPT_STALE_AFTER_SECS,
    )
    .await
}

/// Same as [`create_order_payment_attempt`] with injectable clock and stale-attempt threshold for
/// deterministic verification of T9(b) (Phase-2 drift) and T9(c) (stale in-flight crash recovery).
pub async fn create_order_payment_attempt_with_clock(
    pool: &PgPool,
    input: &CreatePaymentAttemptInput,
    payment_provider: &dyn PaymentProvider,
    now_override: Option<OffsetDateTime>,
    stale_after_secs: i64,
) -> Result<PaymentAttemptOutput, GelyanError> {
    if input.tracking_token.trim().is_empty() {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "tracking_token is required to retry payment".to_owned(),
            fields: BTreeMap::from([(
                "tracking_token".to_owned(),
                vec!["must not be empty".to_owned()],
            )]),
        });
    }
    if input.payment_provider_code.trim() != payment_provider.code() {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "payment_provider_code does not match resolved provider".to_owned(),
            fields: BTreeMap::from([(
                "payment_provider_code".to_owned(),
                vec!["mismatched provider code".to_owned()],
            )]),
        });
    }
    // `m10`: only hosted-session providers (declared through the `PaymentProvider` capability,
    // never by hard-coded provider code) can re-open a payment session.
    if !payment_provider.supports_hosted_session_retry() {
        return Err(GelyanError::Validation {
            code: "payment_provider_not_retryable".to_owned(),
            message: format!(
                "payment provider '{}' has no hosted payment session to retry",
                payment_provider.code()
            ),
            fields: BTreeMap::from([(
                "payment_provider_code".to_owned(),
                vec!["this payment method does not support payment retries".to_owned()],
            )]),
        });
    }

    let token_hash = hash_opaque_token(input.tracking_token.trim());

    enum StepAOutcome {
        ReplayStale {
            order_payment_id: Uuid,
            attempt_number: i32,
            meta: RetryOrderMeta,
        },
        ExpirePriorThenAllocate {
            prior_payment_id: Uuid,
            prior_session_id: String,
            meta: RetryOrderMeta,
        },
        AllocateFresh {
            meta: RetryOrderMeta,
        },
    }

    #[derive(Clone)]
    struct RetryOrderMeta {
        order_number: String,
        channel_id: Uuid,
        store_id: Uuid,
        store_locale: String,
        store_base_url: String,
        customer_email: String,
        currency: CurrencyCode,
        currency_minor_units: u32,
        grand_total: Money,
    }

    // ========================================================================
    // Step A — Short SQL TX 1 (Inspect, Authorize via tracking_token & Guard)
    // ========================================================================
    let step_a = {
        let mut tx = pool.begin().await.map_err(db_err)?;
        let order = sqlx::query!(
            r#"
            SELECT
                o.id,
                o.order_number,
                o.channel_id,
                o.store_id,
                o.tracking_token_hash,
                o.customer_email,
                o.order_status,
                o.payment_status,
                o.expires_at,
                o.currency_code,
                o.grand_total,
                cur.minor_units,
                s.locale AS store_locale,
                s.base_url AS store_base_url,
                now() AS "db_now!"
            FROM orders o
            JOIN currencies cur ON cur.code = o.currency_code
            JOIN stores s ON s.id = o.store_id
            WHERE o.id = $1
            FOR UPDATE OF o
            "#,
            input.order_id,
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_err)?
        .ok_or_else(|| GelyanError::NotFound {
            resource: format!("order {}", input.order_id),
        })?;

        // `m12`: every time comparison uses the PostgreSQL clock (`now()` of this transaction),
        // the same clock that stamps `order_payments.updated_at` and `orders.expires_at`, so an
        // application-server clock drift can never skew the stale-attempt or expiry windows.
        let now_ts = now_override.unwrap_or(order.db_now);
        let stale_cutoff = now_ts - Duration::seconds(stale_after_secs.max(1));

        if order.tracking_token_hash.as_deref() != Some(token_hash.as_slice()) {
            tx.rollback().await.map_err(db_err)?;
            return Err(GelyanError::Forbidden {
                message: "invalid tracking token for this order".to_owned(),
            });
        }

        if order.payment_status == "paid"
            || order.payment_status == "partially_refunded"
            || order.payment_status == "refunded"
        {
            tx.rollback().await.map_err(db_err)?;
            return Err(GelyanError::Conflict {
                code: "order_already_paid".to_owned(),
                message: "order is already paid".to_owned(),
            });
        }

        if order.order_status != "pending"
            || !matches!(order.payment_status.as_str(), "pending" | "failed")
        {
            tx.rollback().await.map_err(db_err)?;
            return Err(GelyanError::Conflict {
                code: "order_not_retryable".to_owned(),
                message: format!(
                    "order {} cannot be retried in state {}/{}",
                    order.order_number, order.order_status, order.payment_status
                ),
            });
        }

        let Some(order_exp) = order.expires_at else {
            tx.rollback().await.map_err(db_err)?;
            return Err(GelyanError::Conflict {
                code: "order_not_retryable".to_owned(),
                message: "order has no active payment window".to_owned(),
            });
        };
        if now_ts >= order_exp {
            tx.rollback().await.map_err(db_err)?;
            return Err(GelyanError::Conflict {
                code: "order_expired".to_owned(),
                message: "order payment window has expired".to_owned(),
            });
        }

        let currency = parse_currency(&order.currency_code)?;
        let minor_units = order.minor_units as u32;
        let meta = RetryOrderMeta {
            order_number: order.order_number.clone(),
            channel_id: order.channel_id,
            store_id: order.store_id,
            store_locale: order.store_locale,
            store_base_url: order.store_base_url,
            customer_email: order.customer_email,
            currency,
            currency_minor_units: minor_units,
            grand_total: Money::rounded(order.grand_total, currency, minor_units),
        };

        // Reject cross-provider retry mismatches (`M3`, e.g., retrying a Bank Transfer order via Stripe).
        let latest_provider: Option<String> = sqlx::query_scalar!(
            r#"
            SELECT provider_code
            FROM order_payments
            WHERE order_id = $1
            ORDER BY attempt_number DESC
            LIMIT 1
            "#,
            input.order_id,
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_err)?;

        if let Some(existing_provider) = latest_provider
            && existing_provider != payment_provider.code()
        {
            tx.rollback().await.map_err(db_err)?;
            return Err(GelyanError::Conflict {
                code: "payment_provider_mismatch".to_owned(),
                message: format!(
                    "order {} was initiated with provider '{}' and cannot be retried with '{}'",
                    order.order_number,
                    existing_provider,
                    payment_provider.code()
                ),
            });
        }

        let pending_attempt = sqlx::query!(
            r#"
            SELECT id, attempt_number, provider_transaction_id, updated_at
            FROM order_payments
            WHERE order_id = $1
              AND provider_code = $2
              AND status = 'pending'
            ORDER BY attempt_number DESC
            LIMIT 1
            FOR UPDATE
            "#,
            input.order_id,
            payment_provider.code(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_err)?;

        let outcome = match pending_attempt {
            Some(row) if row.provider_transaction_id.is_none() => {
                if row.updated_at > stale_cutoff {
                    // Genuinely in-flight concurrent request (`§6.3`).
                    tx.rollback().await.map_err(db_err)?;
                    return Err(GelyanError::Conflict {
                        code: "payment_attempt_in_progress".to_owned(),
                        message: "a payment attempt is already in progress for this order"
                            .to_owned(),
                    });
                }

                // Stale In-Flight Attempt Recovery (`§6.3`): claim recovery slot & replay SAME attempt_number!
                let claimed = sqlx::query_scalar!(
                    r#"
                    UPDATE order_payments
                    SET updated_at = $2
                    WHERE id = $1
                      AND status = 'pending'
                      AND provider_transaction_id IS NULL
                    RETURNING attempt_number
                    "#,
                    row.id,
                    now_ts,
                )
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_err)?;

                let Some(attempt_number) = claimed else {
                    tx.rollback().await.map_err(db_err)?;
                    return Err(GelyanError::Conflict {
                        code: "payment_attempt_in_progress".to_owned(),
                        message: "a concurrent request already claimed payment recovery".to_owned(),
                    });
                };
                StepAOutcome::ReplayStale {
                    order_payment_id: row.id,
                    attempt_number,
                    meta,
                }
            }
            Some(row) => {
                let prior_session_id = row.provider_transaction_id.unwrap_or_default();
                StepAOutcome::ExpirePriorThenAllocate {
                    prior_payment_id: row.id,
                    prior_session_id,
                    meta,
                }
            }
            None => {
                // Also inspect the latest `'failed'` attempt for this provider that still has an
                // un-expired hosted Checkout Session (e.g. after `payment_intent.payment_failed`,
                // where Stripe keeps the Checkout Session open until explicitly expired — `§6.3` / T9(a)).
                let prior_open_failed = sqlx::query!(
                    r#"
                    SELECT id, provider_transaction_id
                    FROM order_payments
                    WHERE order_id = $1
                      AND provider_code = $2
                      AND status = 'failed'
                      AND provider_transaction_id IS NOT NULL
                      AND NOT COALESCE((metadata->>'session_expired')::boolean, false)
                    ORDER BY attempt_number DESC
                    LIMIT 1
                    FOR UPDATE
                    "#,
                    input.order_id,
                    payment_provider.code(),
                )
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_err)?;

                match prior_open_failed {
                    Some(row) => StepAOutcome::ExpirePriorThenAllocate {
                        prior_payment_id: row.id,
                        prior_session_id: row.provider_transaction_id.unwrap_or_default(),
                        meta,
                    },
                    None => StepAOutcome::AllocateFresh { meta },
                }
            }
        };

        tx.commit().await.map_err(db_err)?;
        outcome
    };

    // Validate client-supplied redirect URLs (`M2`) AND provider enabled status (`m6`) STRICTLY
    // BEFORE Step B expires any currently open Checkout Session!
    let step_meta = match &step_a {
        StepAOutcome::ReplayStale { meta, .. }
        | StepAOutcome::ExpirePriorThenAllocate { meta, .. }
        | StepAOutcome::AllocateFresh { meta } => meta,
    };

    let success_url = match input
        .success_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(validate_redirect_url(
            raw,
            &step_meta.store_base_url,
            "success_url",
        )?),
        None => Some(default_success_url(
            &step_meta.store_base_url,
            &step_meta.order_number,
        )),
    };
    let cancel_url = match input
        .cancel_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(validate_redirect_url(
            raw,
            &step_meta.store_base_url,
            "cancel_url",
        )?),
        None => Some(default_cancel_url(
            &step_meta.store_base_url,
            input.order_id,
        )),
    };

    if !payment_provider
        .is_enabled_for_scope(step_meta.channel_id, step_meta.store_id)
        .await?
    {
        return Err(GelyanError::Conflict {
            code: "payment_provider_disabled".to_owned(),
            message: format!(
                "payment provider '{}' is disabled for this channel",
                payment_provider.code()
            ),
        });
    }

    let (meta, mut prior_payment_to_void, replay_slot) = match step_a {
        StepAOutcome::ReplayStale {
            order_payment_id,
            attempt_number,
            meta,
        } => (meta, None, Some((order_payment_id, attempt_number))),
        StepAOutcome::ExpirePriorThenAllocate {
            prior_payment_id,
            prior_session_id,
            meta,
        } => {
            // ================================================================
            // Step B — External Prior-Session Expiration (Strictly Outside TX)
            // ================================================================
            if !prior_session_id.is_empty() {
                match payment_provider
                    .expire_session(meta.channel_id, meta.store_id, &prior_session_id)
                    .await?
                {
                    ExpireSessionOutcome::Expired => {}
                    ExpireSessionOutcome::Processing => {
                        // Asynchronous payment (e.g. SEPA Debit) is still clearing (`C1`):
                        // NEVER reconcile as paid and NEVER open a duplicate session!
                        return Err(GelyanError::Conflict {
                            code: "payment_processing".to_owned(),
                            message: "previous payment is currently processing asynchronously; wait for settlement before retrying".to_owned(),
                        });
                    }
                    ExpireSessionOutcome::AlreadyPaid {
                        provider_transaction_id,
                        amount_minor,
                        currency,
                        payment_intent_id,
                        charge_id,
                    } => {
                        // Reconcile the already-paid session cleanly and abort creating a new attempt!
                        let synthetic_event = StripeWebhookEvent {
                            external_event_id: format!("reconcile:{provider_transaction_id}"),
                            event_type: "checkout.session.completed".to_owned(),
                            raw_payload: json!({
                                "reconciled_from": "expire_session_already_paid",
                                "session_id": provider_transaction_id,
                            }),
                            kind: StripeWebhookEventKind::CheckoutSessionCompleted {
                                session_id: provider_transaction_id,
                                payment_status: "paid".to_owned(),
                                amount_total_minor: amount_minor,
                                currency,
                                order_id: Some(input.order_id),
                                attempt_number: None,
                                payment_intent_id,
                                charge_id,
                            },
                        };
                        let _ = process_stripe_webhook_event(pool, &synthetic_event).await?;
                        return Err(GelyanError::Conflict {
                            code: "order_already_paid".to_owned(),
                            message:
                                "previous payment session was already completed and reconciled"
                                    .to_owned(),
                        });
                    }
                }
            }
            (meta, Some(prior_payment_id), None)
        }
        StepAOutcome::AllocateFresh { meta } => (meta, None, None),
    };

    let policy = payment_provider
        .resolve_expiry_policy(meta.channel_id, meta.store_id)
        .await?;
    let resolved_title = payment_provider
        .resolve_title(meta.channel_id, meta.store_id)
        .await?;

    // If Step A claimed a stale in-flight slot, replay that SAME attempt directly at Step D!
    if let Some((stale_payment_id, stale_attempt)) = replay_slot {
        let now_p2 = database_clock(pool, now_override).await?;
        let (session_exp, order_exp) =
            align_session_expiry_outside_tx(pool, input.order_id, policy, now_p2).await?;
        let init_ctx = PaymentInitiationContext {
            order_id: input.order_id,
            order_number: meta.order_number.clone(),
            channel_id: meta.channel_id,
            store_id: meta.store_id,
            store_locale: meta.store_locale.clone(),
            customer_email: meta.customer_email.clone(),
            attempt_number: stale_attempt,
            grand_total: meta.grand_total,
            currency_minor_units: meta.currency_minor_units,
            session_expires_at_unix: session_exp.map(OffsetDateTime::unix_timestamp),
            success_url: success_url.clone(),
            cancel_url: cancel_url.clone(),
        };

        match payment_provider.initiate_payment(&init_ctx).await {
            Ok(res) => {
                let updated = persist_attempt_session_tx3(
                    pool,
                    stale_payment_id,
                    res.provider_transaction_id.as_deref(),
                    &res.metadata,
                )
                .await?;
                if !updated {
                    cleanup_orphan_session_after_tx3_miss(
                        pool,
                        payment_provider,
                        input.order_id,
                        meta.channel_id,
                        meta.store_id,
                        res.provider_transaction_id.as_deref(),
                    )
                    .await;
                    return Err(GelyanError::Conflict {
                        code: "order_not_retryable".to_owned(),
                        message: "order was canceled or expired while creating payment session"
                            .to_owned(),
                    });
                }
                return Ok(PaymentAttemptOutput {
                    order_id: input.order_id,
                    order_number: meta.order_number,
                    order_payment_id: stale_payment_id,
                    attempt_number: stale_attempt,
                    provider_code: payment_provider.code().to_owned(),
                    provider_transaction_id: res.provider_transaction_id,
                    redirect_url: res.redirect_url,
                    session_expires_at: session_exp,
                    order_expires_at: order_exp,
                });
            }
            Err(GelyanError::Conflict { ref code, .. }) if code == "idempotency_mismatch" => {
                // `§6.3`: if re-aligned `expires_at` caused Stripe to reject the idempotency replay,
                // void the stale row and fall through to Step C with `attempt_number = N + 1`.
                prior_payment_to_void = Some(stale_payment_id);
            }
            Err(err) => {
                if matches!(err, GelyanError::Validation { .. }) {
                    let _ = mark_payment_attempt_failed(pool, stale_payment_id).await;
                }
                return Err(err);
            }
        }
    }

    // ========================================================================
    // Step C — Short SQL TX 2 (Atomic Slot Allocation guarded by partial UNIQUE)
    // ========================================================================
    let now_p2 = database_clock(pool, now_override).await?;
    let (session_exp, order_exp) =
        align_session_expiry_outside_tx(pool, input.order_id, policy, now_p2).await?;

    let (new_payment_id, next_attempt) = {
        let mut tx = pool.begin().await.map_err(db_err)?;
        let locked = sqlx::query!(
            r#"
            SELECT order_status, payment_status, expires_at, now() AS "db_now!"
            FROM orders
            WHERE id = $1
            FOR UPDATE
            "#,
            input.order_id,
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_err)?
        .ok_or_else(|| GelyanError::NotFound {
            resource: format!("order {}", input.order_id),
        })?;

        let now_c = now_override.unwrap_or(locked.db_now);
        if locked.order_status != "pending" || locked.expires_at.is_none_or(|exp| now_c >= exp) {
            tx.rollback().await.map_err(db_err)?;
            return Err(GelyanError::Conflict {
                code: "order_not_retryable".to_owned(),
                message: "order is no longer open for payment retry".to_owned(),
            });
        }

        if let Some(prior_id) = prior_payment_to_void {
            let voided = sqlx::query!(
                r#"
                UPDATE order_payments
                SET status = 'voided',
                    metadata = metadata || '{"session_expired": true}'::jsonb,
                    updated_at = now()
                WHERE id = $1
                  AND status IN ('pending', 'failed')
                  AND NOT COALESCE((metadata->>'session_expired')::boolean, false)
                "#,
                prior_id,
            )
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;

            if voided.rows_affected() == 0 {
                // Another concurrent retry request already superseded this prior attempt (`§6.3` / T9(a)).
                tx.rollback().await.map_err(db_err)?;
                return Err(GelyanError::Conflict {
                    code: "payment_attempt_in_progress".to_owned(),
                    message: "a concurrent payment attempt already superseded the prior session"
                        .to_owned(),
                });
            }
        }

        let next_attempt: i32 = sqlx::query_scalar!(
            r#"SELECT COALESCE(MAX(attempt_number), 0) + 1 AS "next!" FROM order_payments WHERE order_id = $1"#,
            input.order_id,
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(db_err)?;

        let insert_res = sqlx::query_scalar!(
            r#"
            INSERT INTO order_payments (
                order_id, attempt_number, provider_code, method_title,
                currency_code, status, provider_transaction_id
            )
            VALUES ($1, $2, $3, $4, $5, 'pending', NULL)
            RETURNING id
            "#,
            input.order_id,
            next_attempt,
            payment_provider.code(),
            resolved_title.as_str(),
            meta.currency.as_str(),
        )
        .fetch_one(&mut *tx)
        .await;

        let payment_id = match insert_res {
            Ok(id) => id,
            Err(sqlx::Error::Database(ref db_err_info))
                if db_err_info.code().as_deref() == Some("23505") =>
            {
                // Protected by `idx_order_payments_single_pending` (`§6.3`)
                tx.rollback().await.map_err(db_err)?;
                return Err(GelyanError::Conflict {
                    code: "payment_attempt_in_progress".to_owned(),
                    message: "a concurrent payment attempt is already active for this order"
                        .to_owned(),
                });
            }
            Err(err) => return Err(db_err(err)),
        };

        tx.commit().await.map_err(db_err)?;
        (payment_id, next_attempt)
    };

    // ========================================================================
    // Step D — External Session Creation (Outside TX) & Short SQL TX 3
    // ========================================================================
    let init_ctx = PaymentInitiationContext {
        order_id: input.order_id,
        order_number: meta.order_number.clone(),
        channel_id: meta.channel_id,
        store_id: meta.store_id,
        store_locale: meta.store_locale.clone(),
        customer_email: meta.customer_email,
        attempt_number: next_attempt,
        grand_total: meta.grand_total,
        currency_minor_units: meta.currency_minor_units,
        session_expires_at_unix: session_exp.map(OffsetDateTime::unix_timestamp),
        success_url,
        cancel_url,
    };

    let init_res = match payment_provider.initiate_payment(&init_ctx).await {
        Ok(res) => res,
        Err(err) => {
            if matches!(err, GelyanError::Validation { .. }) {
                let _ = mark_payment_attempt_failed(pool, new_payment_id).await;
            }
            return Err(err);
        }
    };

    let updated = persist_attempt_session_tx3(
        pool,
        new_payment_id,
        init_res.provider_transaction_id.as_deref(),
        &init_res.metadata,
    )
    .await?;
    if !updated {
        cleanup_orphan_session_after_tx3_miss(
            pool,
            payment_provider,
            input.order_id,
            meta.channel_id,
            meta.store_id,
            init_res.provider_transaction_id.as_deref(),
        )
        .await;
        return Err(GelyanError::Conflict {
            code: "order_not_retryable".to_owned(),
            message: "order was canceled or expired while creating payment session".to_owned(),
        });
    }

    Ok(PaymentAttemptOutput {
        order_id: input.order_id,
        order_number: meta.order_number,
        order_payment_id: new_payment_id,
        attempt_number: next_attempt,
        provider_code: payment_provider.code().to_owned(),
        provider_transaction_id: init_res.provider_transaction_id,
        redirect_url: init_res.redirect_url,
        session_expires_at: session_exp,
        order_expires_at: order_exp,
    })
}

/// Current PostgreSQL clock (`SELECT now()`), or the deterministic test override (`m12`).
///
/// Payment-window arithmetic done in Rust (session / order expiry alignment) must use the SAME
/// clock as the `now()` stamps written by SQL, never the application server's wall clock.
async fn database_clock(
    pool: &PgPool,
    now_override: Option<OffsetDateTime>,
) -> Result<OffsetDateTime, GelyanError> {
    if let Some(now) = now_override {
        return Ok(now);
    }
    sqlx::query_scalar!(r#"SELECT now() AS "now!""#)
        .fetch_one(pool)
        .await
        .map_err(db_err)
}

async fn cleanup_orphan_session_after_tx3_miss(
    pool: &PgPool,
    payment_provider: &dyn PaymentProvider,
    order_id: Uuid,
    channel_id: Uuid,
    store_id: Uuid,
    provider_transaction_id: Option<&str>,
) {
    let Some(session_id) = provider_transaction_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return;
    };
    if let Err(err) = payment_provider
        .expire_session(channel_id, store_id, session_id)
        .await
    {
        tracing::warn!(
            order_id = %order_id,
            session_id = %session_id,
            error = %err,
            "immediate cleanup of orphan retry session failed; enqueuing async expire job"
        );
        let payload = json!({
            "order_id": order_id,
            "channel_id": channel_id,
            "store_id": store_id,
            "provider_transaction_id": session_id,
        });
        let _ = sqlx::query!(
            r#"
            INSERT INTO async_jobs (queue, job_type, payload, max_attempts)
            VALUES ('default', $1, $2, 5)
            "#,
            JOB_TYPE_STRIPE_EXPIRE_SESSION,
            payload,
        )
        .execute(pool)
        .await;
    }
}

/// Conditionally persist provider session ID/metadata ONLY while the attempt is still `'pending'` (`M1`).
/// Returns `Ok(false)` if a concurrent cancellation or expiration won before TX 3 ran.
pub(crate) async fn persist_attempt_session_tx3(
    pool: &PgPool,
    order_payment_id: Uuid,
    provider_transaction_id: Option<&str>,
    metadata: &serde_json::Value,
) -> Result<bool, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    let order = sqlx::query!(
        r#"
        SELECT o.id, o.order_status, o.payment_status, o.fulfillment_status
        FROM orders o JOIN order_payments p ON p.order_id = o.id
        WHERE p.id = $1 AND o.order_status IN ('pending', 'on_hold')
        FOR UPDATE OF o
        "#,
        order_payment_id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?;
    let Some(order) = order else { return Ok(false) };

    let updated = sqlx::query_scalar!(
        r#"
        UPDATE order_payments
        SET provider_transaction_id = COALESCE($2, provider_transaction_id),
            metadata = metadata || $3,
            updated_at = now()
        WHERE id = $1
          AND status = 'pending'
        RETURNING id
        "#,
        order_payment_id,
        provider_transaction_id,
        metadata,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?;
    if updated.is_some() && provider_transaction_id.is_some() && order.payment_status == "failed" {
        sqlx::query!(
            "UPDATE orders SET payment_status = 'pending', updated_at = now() WHERE id = $1",
            order.id
        )
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
        sqlx::query!(
            r#"
            INSERT INTO order_status_history (
                order_id, order_status, payment_status, fulfillment_status, comment
            )
            VALUES ($1, $2, 'pending', $3, 'Stripe Checkout session reopened')
            "#,
            order.id,
            order.order_status,
            order.fulfillment_status,
        )
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    }
    tx.commit().await.map_err(db_err)?;
    Ok(updated.is_some())
}

pub(crate) async fn mark_payment_attempt_failed(
    pool: &PgPool,
    order_payment_id: Uuid,
) -> Result<(), GelyanError> {
    sqlx::query!(
        r#"
        UPDATE order_payments
        SET status = 'failed', updated_at = now()
        WHERE id = $1 AND status = 'pending'
        "#,
        order_payment_id,
    )
    .execute(pool)
    .await
    .map_err(db_err)?;
    Ok(())
}

pub(crate) fn default_success_url(store_base_url: &str, order_number: &str) -> String {
    let base = store_base_url.trim_end_matches('/');
    format!("{base}/order-confirmation?order={order_number}&payment=stripe_success")
}

pub(crate) fn default_cancel_url(store_base_url: &str, order_id: Uuid) -> String {
    let base = store_base_url.trim_end_matches('/');
    format!("{base}/checkout?retry_order={order_id}&payment=stripe_canceled")
}

// ============================================================================
// Single-Transaction Stripe Webhook Engine & Anomaly Refund Guard (`§6.5–6.6`)
// ============================================================================

/// Parsed Stripe webhook event passed into the atomic single-TX webhook processor.
#[derive(Debug, Clone)]
pub struct StripeWebhookEvent {
    pub external_event_id: String,
    pub event_type: String,
    pub raw_payload: serde_json::Value,
    pub kind: StripeWebhookEventKind,
}

#[derive(Debug, Clone)]
pub enum StripeWebhookEventKind {
    CheckoutSessionCompleted {
        session_id: String,
        payment_status: String,
        amount_total_minor: i64,
        currency: String,
        order_id: Option<Uuid>,
        attempt_number: Option<i32>,
        payment_intent_id: Option<String>,
        charge_id: Option<String>,
    },
    CheckoutSessionAsyncPaymentSucceeded {
        session_id: String,
        amount_total_minor: i64,
        currency: String,
        order_id: Option<Uuid>,
        attempt_number: Option<i32>,
        payment_intent_id: Option<String>,
        charge_id: Option<String>,
    },
    CheckoutSessionAsyncPaymentFailed {
        session_id: String,
        order_id: Option<Uuid>,
        payment_intent_id: Option<String>,
        failure_reason: Option<String>,
    },
    PaymentIntentFailed {
        payment_intent_id: String,
        order_id: Option<Uuid>,
        attempt_number: Option<i32>,
        failure_reason: Option<String>,
    },
    CheckoutSessionExpired {
        session_id: String,
        order_id: Option<Uuid>,
    },
    RefundUpdated {
        provider_refund_id: String,
        status: String,
    },
    Unhandled,
}

/// Outcome returned by [`process_stripe_webhook_event`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebhookProcessOutcome {
    /// Event was already recorded in `webhook_events`; returned immediately without mutating state.
    Duplicate,
    /// Order captured and transitioned cleanly (`pending` -> `confirmed`, `paid`, `expires_at = NULL`).
    Captured { order_id: Uuid },
    /// Late webhook after cancellation/expiry, overpayment, underpayment, or currency mismatch triggered automatic `payment_refunds`.
    AnomalyRefundQueued {
        order_id: Uuid,
        payment_refund_id: Uuid,
        reason: String,
    },
    /// Settled currency is unsupported in `currencies`; high-severity Admin alert enqueued without fabricating an EUR row (`M6`).
    AnomalyAlertOnly { order_id: Uuid, reason: String },
    /// Declined / failed payment recorded; order kept in `pending` with stock reserved for retry.
    PaymentFailed { order_id: Uuid },
    /// Expired checkout session voided on `order_payments`.
    SessionExpired { order_id: Option<Uuid> },
    /// Refund status reconciled in `payment_refunds`.
    RefundReconciled { provider_refund_id: String },
    /// Event recorded in `webhook_events` and ignored (unhandled or non-paid session completion).
    Ignored,
}

/// Process a verified Stripe webhook event inside **ONE SINGLE atomic PostgreSQL transaction** (`§6.5`).
pub async fn process_stripe_webhook_event(
    pool: &PgPool,
    event: &StripeWebhookEvent,
) -> Result<WebhookProcessOutcome, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    let (outcome, settlement) = process_stripe_webhook_event_transaction(&mut tx, event).await?;
    tx.commit().await.map_err(db_err)?;
    if let Some(settlement) = settlement {
        emit_payment_settlement_event(&settlement);
    }
    Ok(outcome)
}

/// Same as [`process_stripe_webhook_event`] over an existing caller-controlled transaction
/// (enables exact mid-transaction rollback verification for T8(b)).
pub async fn process_stripe_webhook_event_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    event: &StripeWebhookEvent,
) -> Result<WebhookProcessOutcome, GelyanError> {
    process_stripe_webhook_event_transaction(tx, event)
        .await
        .map(|(outcome, _)| outcome)
}

async fn process_stripe_webhook_event_transaction(
    tx: &mut Transaction<'_, Postgres>,
    event: &StripeWebhookEvent,
) -> Result<(WebhookProcessOutcome, Option<PaymentSettlementEvent>), GelyanError> {
    // P1.4i: a capture consumes the coupon use, so it takes the price history guard first.
    if let StripeWebhookEventKind::CheckoutSessionCompleted {
        session_id,
        order_id,
        payment_intent_id,
        ..
    }
    | StripeWebhookEventKind::CheckoutSessionAsyncPaymentSucceeded {
        session_id,
        order_id,
        payment_intent_id,
        ..
    } = &event.kind
        && let Some(order_id) = resolve_order_id_tx(
            tx,
            *order_id,
            Some(session_id.as_str()),
            payment_intent_id.as_deref(),
        )
        .await?
    {
        crate::offers::guard_order_tx(tx, crate::offers::OrderSource::Order(order_id)).await?;
    }

    // Layer 1 — Idempotent webhook_events insert inside the SAME transaction (`§6.5`).
    let webhook_event_id: Option<Uuid> = sqlx::query_scalar!(
        r#"
        INSERT INTO webhook_events (provider_code, external_event_id, event_type, payload)
        VALUES ('stripe', $1, $2, $3)
        ON CONFLICT (provider_code, external_event_id) DO NOTHING
        RETURNING id
        "#,
        event.external_event_id.as_str(),
        event.event_type.as_str(),
        &event.raw_payload,
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?;

    let Some(webhook_event_id) = webhook_event_id else {
        return Ok((WebhookProcessOutcome::Duplicate, None));
    };

    let mut settlement = None;
    let outcome = match &event.kind {
        StripeWebhookEventKind::CheckoutSessionCompleted {
            session_id,
            payment_status,
            amount_total_minor,
            currency,
            order_id,
            attempt_number,
            payment_intent_id,
            charge_id,
        } => {
            if !payment_status.eq_ignore_ascii_case("paid")
                && !payment_status.eq_ignore_ascii_case("no_payment_required")
            {
                WebhookProcessOutcome::Ignored
            } else {
                reconcile_stripe_capture_tx(
                    tx,
                    &event.external_event_id,
                    session_id,
                    *amount_total_minor,
                    currency,
                    *order_id,
                    *attempt_number,
                    payment_intent_id.as_deref(),
                    charge_id.as_deref(),
                )
                .await?
            }
        }
        StripeWebhookEventKind::CheckoutSessionAsyncPaymentSucceeded {
            session_id,
            amount_total_minor,
            currency,
            order_id,
            attempt_number,
            payment_intent_id,
            charge_id,
        } => {
            reconcile_stripe_capture_tx(
                tx,
                &event.external_event_id,
                session_id,
                *amount_total_minor,
                currency,
                *order_id,
                *attempt_number,
                payment_intent_id.as_deref(),
                charge_id.as_deref(),
            )
            .await?
        }
        StripeWebhookEventKind::CheckoutSessionAsyncPaymentFailed {
            session_id,
            order_id,
            payment_intent_id,
            failure_reason,
        } => {
            reconcile_stripe_failure_tx(
                tx,
                *order_id,
                Some(session_id.as_str()),
                payment_intent_id.as_deref(),
                None,
                failure_reason.as_deref(),
            )
            .await?
        }
        StripeWebhookEventKind::PaymentIntentFailed {
            payment_intent_id,
            order_id,
            attempt_number,
            failure_reason,
        } => {
            reconcile_stripe_failure_tx(
                tx,
                *order_id,
                None,
                Some(payment_intent_id.as_str()),
                *attempt_number,
                failure_reason.as_deref(),
            )
            .await?
        }
        StripeWebhookEventKind::CheckoutSessionExpired {
            session_id,
            order_id,
        } => {
            let resolved_order_id =
                resolve_order_id_tx(tx, *order_id, Some(session_id.as_str()), None).await?;
            sqlx::query!(
                r#"
                UPDATE order_payments
                SET status = 'voided',
                    metadata = metadata || '{"session_expired": true}'::jsonb,
                    updated_at = now()
                WHERE provider_code = 'stripe'
                  AND provider_transaction_id = $1
                  AND status = 'pending'
                "#,
                session_id.as_str(),
            )
            .execute(&mut **tx)
            .await
            .map_err(db_err)?;
            WebhookProcessOutcome::SessionExpired {
                order_id: resolved_order_id,
            }
        }
        StripeWebhookEventKind::RefundUpdated {
            provider_refund_id,
            status,
        } => {
            let correlation_id = event.raw_payload["payment_refund_id"]
                .as_str()
                .and_then(|id| id.parse::<Uuid>().ok());
            let correlated_order = event.raw_payload["refund_order_id"]
                .as_str()
                .and_then(|id| id.parse::<Uuid>().ok());
            let attempt = event.raw_payload["refund_attempt"]
                .as_str()
                .and_then(|n| n.parse::<i32>().ok());
            let provider_status = status.to_ascii_lowercase();
            let refund = sqlx::query(
                r#"
                SELECT pr.id, pr.credit_memo_id,
                       pr.provider_refund_id = $1 AS by_reference,
                       (pr.metadata->'previous_psp_ids') ? $1 AS previous_reference
                FROM payment_refunds pr JOIN order_payments op ON op.id = pr.order_payment_id
                WHERE pr.provider_code = 'stripe'
                  AND (pr.provider_refund_id = $1 OR (pr.metadata->'previous_psp_ids') ? $1
                       OR (pr.id = $2 AND op.order_id = $3))
                ORDER BY (pr.provider_refund_id = $1) DESC NULLS LAST
                LIMIT 1
                "#,
            )
            .bind(provider_refund_id)
            .bind(correlation_id)
            .bind(correlated_order)
            .fetch_optional(&mut **tx)
            .await
            .map_err(db_err)?;

            if let Some(refund) = refund {
                let refund_id: Uuid = refund.try_get("id").map_err(db_err)?;
                let credit_memo_id: Option<Uuid> =
                    refund.try_get("credit_memo_id").map_err(db_err)?;
                let by_reference = refund
                    .try_get::<Option<bool>, _>("by_reference")
                    .map_err(db_err)?
                    .unwrap_or(false);
                let old_reference = refund
                    .try_get::<Option<bool>, _>("previous_reference")
                    .map_err(db_err)?
                    .unwrap_or(false);
                if credit_memo_id.is_some() {
                    if !old_reference && let Some(row) = lock_credit_refund(tx, refund_id).await? {
                        let amount: Decimal = row.try_get("amount").map_err(db_err)?;
                        let currency =
                            parse_currency(row.try_get("currency_code").map_err(db_err)?)?;
                        let minor_units =
                            row.try_get::<i16, _>("minor_units").map_err(db_err)? as u32;
                        let matches_amount = event.raw_payload["refund_amount"].as_i64()
                            == Money::rounded(amount, currency, minor_units)
                                .to_minor_units(minor_units);
                        let matches_currency = event.raw_payload["refund_currency"]
                            .as_str()
                            .is_some_and(|code| currency.as_str().eq_ignore_ascii_case(code));
                        // Early delivery must carry the refund metadata and the expected amount and currency.
                        if by_reference || (matches_amount && matches_currency) {
                            let attempt = if by_reference {
                                row.try_get("psp_attempt").map_err(db_err)?
                            } else {
                                attempt.unwrap_or(1)
                            };
                            settlement = reconcile_credit_refund(
                                tx,
                                &row,
                                ProviderRefundUpdate {
                                    attempt,
                                    provider_refund_id,
                                    status: &provider_status,
                                    metadata: &json!({}),
                                },
                            )
                            .await?;
                        }
                    }
                } else {
                    reconcile_anomaly_refund_webhook(
                        tx,
                        refund_id,
                        provider_refund_id,
                        &provider_status,
                    )
                    .await?;
                }
            } else if matches!(
                provider_status.as_str(),
                "succeeded" | "failed" | "canceled"
            ) {
                let alert_payload = json!({
                    "reason": "untracked_provider_refund",
                    "provider_code": "stripe",
                    "provider_refund_id": provider_refund_id,
                    "status": provider_status,
                    "stripe_event_id": event.external_event_id,
                });
                sqlx::query!(
                    "INSERT INTO async_jobs (queue, job_type, payload, max_attempts) VALUES ('default', $1, $2, 3)",
                    JOB_TYPE_ADMIN_ALERT_PAYMENT_ANOMALY,
                    alert_payload,
                )
                .execute(&mut **tx)
                .await
                .map_err(db_err)?;
            }
            WebhookProcessOutcome::RefundReconciled {
                provider_refund_id: provider_refund_id.clone(),
            }
        }
        StripeWebhookEventKind::Unhandled => WebhookProcessOutcome::Ignored,
    };

    sqlx::query!(
        "UPDATE webhook_events SET processed_at = now() WHERE id = $1",
        webhook_event_id,
    )
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;

    Ok((outcome, settlement))
}

async fn resolve_order_id_tx(
    tx: &mut Transaction<'_, Postgres>,
    hint_order_id: Option<Uuid>,
    session_id: Option<&str>,
    payment_intent_id: Option<&str>,
) -> Result<Option<Uuid>, GelyanError> {
    if let Some(id) = hint_order_id {
        return Ok(Some(id));
    }
    if let Some(cs) = session_id
        && let Some(id) = sqlx::query_scalar!(
            "SELECT order_id FROM order_payments WHERE provider_code = 'stripe' AND provider_transaction_id = $1 LIMIT 1",
            cs,
        )
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_err)?
    {
        return Ok(Some(id));
    }
    if let Some(pi) = payment_intent_id
        && let Some(id) = sqlx::query_scalar!(
            "SELECT order_id FROM order_payments WHERE provider_code = 'stripe' AND metadata->>'payment_intent_id' = $1 LIMIT 1",
            pi,
        )
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_err)?
    {
        return Ok(Some(id));
    }
    Ok(None)
}

async fn reconcile_anomaly_refund_webhook(
    tx: &mut Transaction<'_, Postgres>,
    refund_id: Uuid,
    provider_refund_id: &str,
    status: &str,
) -> Result<(), GelyanError> {
    let target_status = match status {
        "failed" | "canceled" => "failed",
        "succeeded" => "succeeded",
        _ => "pending",
    };
    let transitioned = sqlx::query(
        "UPDATE payment_refunds SET status = $3, updated_at = now(),
            provider_refund_id = COALESCE(provider_refund_id, $2)
         WHERE id = $1 AND credit_memo_id IS NULL AND status = 'pending'
           AND (provider_refund_id IS NULL OR provider_refund_id = $2) RETURNING id",
    )
    .bind(refund_id)
    .bind(provider_refund_id)
    .bind(target_status)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?;
    if transitioned.is_some() && target_status == "succeeded" {
        let row = sqlx::query(
            "SELECT o.legal_entity_id, o.id AS order_id, pr.order_payment_id, pr.amount,
                    pr.currency_code, c.minor_units, pr.updated_at
             FROM payment_refunds pr JOIN order_payments op ON op.id = pr.order_payment_id
             JOIN orders o ON o.id = op.order_id JOIN currencies c ON c.code = pr.currency_code
             WHERE pr.id = $1",
        )
        .bind(refund_id)
        .fetch_one(&mut **tx)
        .await
        .map_err(db_err)?;
        emit_payment_settlement_event(&PaymentSettlementEvent {
            legal_entity_id: row.try_get("legal_entity_id").map_err(db_err)?,
            order_id: row.try_get("order_id").map_err(db_err)?,
            order_payment_id: row.try_get("order_payment_id").map_err(db_err)?,
            payment_refund_id: Some(refund_id),
            event_kind: "refund_succeeded",
            amount: Money::rounded(
                row.try_get("amount").map_err(db_err)?,
                parse_currency(row.try_get("currency_code").map_err(db_err)?)?,
                row.try_get::<i16, _>("minor_units").map_err(db_err)? as u32,
            ),
            settled_at: row.try_get("updated_at").map_err(db_err)?,
        });
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn reconcile_stripe_capture_tx(
    tx: &mut Transaction<'_, Postgres>,
    stripe_event_id: &str,
    session_id: &str,
    amount_total_minor: i64,
    stripe_currency: &str,
    hint_order_id: Option<Uuid>,
    hint_attempt_number: Option<i32>,
    payment_intent_id: Option<&str>,
    charge_id: Option<&str>,
) -> Result<WebhookProcessOutcome, GelyanError> {
    let Some(order_id) =
        resolve_order_id_tx(tx, hint_order_id, Some(session_id), payment_intent_id).await?
    else {
        return Ok(WebhookProcessOutcome::Ignored);
    };

    // Layer 2 — Lock target order FOR UPDATE (`§6.5`)
    let order = sqlx::query!(
        r#"
        SELECT
            o.id,
            o.order_number,
            o.legal_entity_id,
            o.channel_id,
            o.store_id,
            o.order_status,
            o.payment_status,
            o.fulfillment_status,
            o.currency_code,
            o.grand_total,
            o.total_paid,
            cur.minor_units
        FROM orders o
        JOIN currencies cur ON cur.code = o.currency_code
        WHERE o.id = $1
        FOR UPDATE OF o
        "#,
        order_id,
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?;

    let Some(order) = order else {
        return Ok(WebhookProcessOutcome::Ignored);
    };

    let order_currency = parse_currency(&order.currency_code)?;
    let order_minor_units = order.minor_units as u32;
    let incoming_currency = stripe_currency.trim().to_ascii_uppercase();

    // Look up authoritative `minor_units` for the settled Stripe currency (`M6`):
    // NEVER fabricate an EUR amount when Stripe settled in a different or unsupported currency!
    let settled_minor_units_opt: Option<i16> = sqlx::query_scalar!(
        "SELECT minor_units FROM currencies WHERE code = $1",
        incoming_currency.as_str(),
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?;

    let Some(settled_minor_units_i16) = settled_minor_units_opt else {
        // Settled currency is not seeded in `currencies`: emit high-severity Admin alert +
        // status history warning without fabricating a bogus EUR `order_payments`/`payment_refunds` row.
        let warning_comment = format!(
            "ALERT: Stripe settled unsupported currency {incoming_currency} (amount_minor={amount_total_minor}) for session {session_id}; manual refund required in Stripe Dashboard"
        );
        sqlx::query!(
            r#"
            INSERT INTO order_status_history (
                order_id, order_status, payment_status, fulfillment_status, comment
            )
            VALUES ($1, $2, $3, $4, $5)
            "#,
            order_id,
            order.order_status.as_str(),
            order.payment_status.as_str(),
            order.fulfillment_status.as_str(),
            warning_comment,
        )
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;

        let alert_payload = json!({
            "order_id": order_id,
            "order_number": order.order_number,
            "reason": "unsupported_settled_currency",
            "settled_currency": incoming_currency,
            "amount_minor": amount_total_minor,
            "stripe_session_id": session_id,
            "payment_intent_id": payment_intent_id,
            "charge_id": charge_id,
            "stripe_event_id": stripe_event_id,
        });
        sqlx::query!(
            "INSERT INTO async_jobs (queue, job_type, payload, max_attempts) VALUES ('default', $1, $2, 3)",
            JOB_TYPE_ADMIN_ALERT_PAYMENT_ANOMALY,
            alert_payload,
        )
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;

        return Ok(WebhookProcessOutcome::AnomalyAlertOnly {
            order_id,
            reason: "unsupported_settled_currency".to_owned(),
        });
    };

    let settled_minor_units = settled_minor_units_i16 as u32;
    let settled_currency = parse_currency(&incoming_currency)?;
    let incoming_amount = Decimal::new(amount_total_minor, settled_minor_units);

    if incoming_amount <= Decimal::ZERO {
        return Ok(WebhookProcessOutcome::Ignored);
    }

    let capture_meta = json!({
        "stripe_event_id": stripe_event_id,
        "stripe_session_id": session_id,
        "payment_intent_id": payment_intent_id,
        "charge_id": charge_id,
        "settled_currency": incoming_currency,
    });

    // Find or record the `order_payments` row for this `session_id` (preserving cash arrival audit trail).
    let existing_by_session = sqlx::query!(
        r#"
        SELECT id, status
        FROM order_payments
        WHERE provider_code = 'stripe'
          AND provider_transaction_id = $1
        LIMIT 1
        FOR UPDATE
        "#,
        session_id,
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?;

    let order_payment_id = if let Some(row) = existing_by_session {
        if matches!(
            row.status.as_str(),
            "captured" | "partially_refunded" | "refunded"
        ) {
            // Already captured by an earlier webhook or sync reconciliation — idempotent no-op!
            return Ok(WebhookProcessOutcome::Duplicate);
        }
        sqlx::query!(
            r#"
            UPDATE order_payments
            SET status = 'captured',
                currency_code = $4,
                amount_captured = $2,
                metadata = metadata || $3,
                updated_at = now()
            WHERE id = $1
            "#,
            row.id,
            incoming_amount,
            &capture_meta,
            incoming_currency.as_str(),
        )
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;
        row.id
    } else if let Some(att_num) = hint_attempt_number
        && let Some(row) = sqlx::query!(
            r#"
            SELECT id, status
            FROM order_payments
            WHERE order_id = $1 AND attempt_number = $2
            FOR UPDATE
            "#,
            order_id,
            att_num,
        )
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_err)?
    {
        if matches!(
            row.status.as_str(),
            "captured" | "partially_refunded" | "refunded"
        ) {
            return Ok(WebhookProcessOutcome::Duplicate);
        }
        sqlx::query!(
            r#"
            UPDATE order_payments
            SET status = 'captured',
                currency_code = $5,
                amount_captured = $2,
                provider_transaction_id = COALESCE(provider_transaction_id, $3),
                metadata = metadata || $4,
                updated_at = now()
            WHERE id = $1
            "#,
            row.id,
            incoming_amount,
            session_id,
            &capture_meta,
            incoming_currency.as_str(),
        )
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;
        row.id
    } else {
        let next_attempt: i32 = sqlx::query_scalar!(
            r#"SELECT COALESCE(MAX(attempt_number), 0) + 1 AS "next!" FROM order_payments WHERE order_id = $1"#,
            order_id,
        )
        .fetch_one(&mut **tx)
        .await
        .map_err(db_err)?;
        sqlx::query_scalar!(
            r#"
            INSERT INTO order_payments (
                order_id, attempt_number, provider_code, method_title,
                provider_transaction_id, currency_code, amount_captured, status, metadata
            )
            VALUES ($1, $2, 'stripe', 'Carte bancaire (Stripe)', $3, $4, $5, 'captured', $6)
            RETURNING id
            "#,
            order_id,
            next_attempt,
            session_id,
            incoming_currency.as_str(),
            incoming_amount,
            &capture_meta,
        )
        .fetch_one(&mut **tx)
        .await
        .map_err(db_err)?
    };

    // Determine whether this capture is a normal settlement or triggers §6.6 Anomaly Refund Guard.
    let currency_matches = incoming_currency == order.currency_code.trim();
    let order_accepts_payment = matches!(order.order_status.as_str(), "pending" | "on_hold")
        && !matches!(
            order.payment_status.as_str(),
            "paid" | "partially_refunded" | "refunded"
        );
    let exact_amount_matches = order.total_paid + incoming_amount == order.grand_total;

    if currency_matches && order_accepts_payment && exact_amount_matches {
        let new_order_status = if order.order_status == "on_hold" {
            "on_hold"
        } else {
            "confirmed"
        };
        let new_total_paid = order.total_paid + incoming_amount;

        let payment_settled_at = sqlx::query_scalar!(
            r#"
            UPDATE orders
            SET order_status = $2,
                payment_status = 'paid',
                total_paid = $3,
                payment_settled_at = COALESCE(payment_settled_at, now()),
                expires_at = NULL,
                updated_at = now()
            WHERE id = $1
            RETURNING payment_settled_at AS "payment_settled_at!"
            "#,
            order_id,
            new_order_status,
            new_total_paid,
        )
        .fetch_one(&mut **tx)
        .await
        .map_err(db_err)?;

        // P1.4e: transition any reserved cart-rule/coupon usages for this order to `consumed`.
        crate::promotions::consume_order_usages_tx(tx, order_id).await?;

        // Void any sibling open attempts on this order and enqueue asynchronous expiration of
        // any still-open sibling Stripe Checkout Sessions (`M5`).
        let voided_siblings = sqlx::query!(
            r#"
            UPDATE order_payments
            SET status = 'voided',
                metadata = metadata || '{"session_expired": true, "voided_by_sibling_capture": true}'::jsonb,
                updated_at = now()
            WHERE order_id = $1
              AND id <> $2
              AND (
                  status = 'pending'
                  OR (status = 'failed'
                      AND provider_transaction_id IS NOT NULL
                      AND NOT COALESCE((metadata->>'session_expired')::boolean, false))
              )
            RETURNING provider_code, provider_transaction_id
            "#,
            order_id,
            order_payment_id,
        )
        .fetch_all(&mut **tx)
        .await
        .map_err(db_err)?;

        for sib in voided_siblings {
            if sib.provider_code == "stripe"
                && let Some(sib_session_id) = sib
                    .provider_transaction_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                let expire_payload = json!({
                    "order_id": order_id,
                    "channel_id": order.channel_id,
                    "store_id": order.store_id,
                    "provider_transaction_id": sib_session_id,
                });
                sqlx::query!(
                    "INSERT INTO async_jobs (queue, job_type, payload, max_attempts) VALUES ('default', $1, $2, 5)",
                    JOB_TYPE_STRIPE_EXPIRE_SESSION,
                    expire_payload,
                )
                .execute(&mut **tx)
                .await
                .map_err(db_err)?;
            }
        }

        let auto_delivered = crate::shipments::auto_deliver_virtual_order_tx(tx, order_id).await?;
        let effective_fulfillment = if auto_delivered {
            "delivered"
        } else {
            order.fulfillment_status.as_str()
        };

        let comment = format!(
            "Stripe payment captured (session {session_id}, amount {} {})",
            Money::rounded(incoming_amount, order_currency, order_minor_units)
                .display_with_minor_units(order_minor_units),
            order_currency
        );
        sqlx::query!(
            r#"
            INSERT INTO order_status_history (
                order_id, order_status, payment_status, fulfillment_status, comment
            )
            VALUES ($1, $2, 'paid', $3, $4)
            "#,
            order_id,
            new_order_status,
            effective_fulfillment,
            comment,
        )
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;

        let outbox_payload = json!({
            "order_id": order_id,
            "order_number": order.order_number,
            "provider_code": "stripe",
            "amount_captured": Money::rounded(incoming_amount, order_currency, order_minor_units)
                .display_with_minor_units(order_minor_units),
            "currency_code": order_currency.as_str(),
        });
        sqlx::query!(
            "INSERT INTO async_jobs (queue, job_type, payload) VALUES ('default', 'order.paid', $1)",
            outbox_payload,
        )
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;

        let _ = crate::invoicing::maybe_auto_invoice_on_payment_tx(
            tx,
            order_id,
            order.channel_id,
            None,
            None,
        )
        .await?;

        emit_payment_settlement_event(&PaymentSettlementEvent {
            legal_entity_id: order.legal_entity_id,
            order_id,
            order_payment_id,
            payment_refund_id: None,
            event_kind: "stripe_captured",
            amount: Money::rounded(incoming_amount, order_currency, order_minor_units),
            settled_at: payment_settled_at,
        });

        return Ok(WebhookProcessOutcome::Captured { order_id });
    }

    // ========================================================================
    // §6.6 Anomaly Refund Guard — Late Webhook, Overpayment, Underpayment, or Currency Mismatch
    // ========================================================================
    let (anomaly_reason, refund_amount, refund_amount_minor) = if !currency_matches {
        (
            "currency_mismatch".to_owned(),
            incoming_amount,
            amount_total_minor,
        )
    } else if order.order_status == "canceled" {
        (
            "late_webhook_after_expiry".to_owned(),
            incoming_amount,
            amount_total_minor,
        )
    } else if order_accepts_payment && order.total_paid + incoming_amount < order.grand_total {
        (
            "underpayment".to_owned(),
            incoming_amount,
            amount_total_minor,
        )
    } else {
        (
            "overpayment".to_owned(),
            incoming_amount,
            amount_total_minor,
        )
    };

    let refund_meta = json!({
        "reason": anomaly_reason,
        "order_id": order_id,
        "order_number": order.order_number,
        "stripe_session_id": session_id,
        "payment_intent_id": payment_intent_id,
        "charge_id": charge_id,
        "stripe_event_id": stripe_event_id,
        "settled_currency": incoming_currency,
    });

    let payment_refund_id: Uuid = sqlx::query_scalar!(
        r#"
        INSERT INTO payment_refunds (
            order_payment_id, credit_memo_id, provider_code, currency_code,
            amount, status, metadata
        )
        VALUES ($1, NULL, 'stripe', $2, $3, 'pending', $4)
        RETURNING id
        "#,
        order_payment_id,
        incoming_currency.as_str(),
        refund_amount,
        &refund_meta,
    )
    .fetch_one(&mut **tx)
    .await
    .map_err(db_err)?;

    let refund_amount_str = Money::rounded(refund_amount, settled_currency, settled_minor_units)
        .display_with_minor_units(settled_minor_units);
    let warning_comment = format!(
        "ALERT: Stripe payment anomaly ({anomaly_reason}) for session {session_id}; automatic refund {payment_refund_id} queued for {refund_amount_str} {incoming_currency}"
    );
    sqlx::query!(
        r#"
        INSERT INTO order_status_history (
            order_id, order_status, payment_status, fulfillment_status, comment
        )
        VALUES ($1, $2, $3, $4, $5)
        "#,
        order_id,
        order.order_status.as_str(),
        order.payment_status.as_str(),
        order.fulfillment_status.as_str(),
        warning_comment,
    )
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;

    let execute_refund_payload = json!({
        "payment_refund_id": payment_refund_id,
        "order_id": order_id,
        "order_number": order.order_number,
        "channel_id": order.channel_id,
        "store_id": order.store_id,
        "payment_intent_id": payment_intent_id,
        "charge_id": charge_id,
        "amount_minor": refund_amount_minor,
        "currency": incoming_currency.to_ascii_lowercase(),
        "reason": anomaly_reason,
    });
    sqlx::query!(
        "INSERT INTO async_jobs (queue, job_type, payload, max_attempts) VALUES ('default', $1, $2, 5)",
        JOB_TYPE_STRIPE_EXECUTE_REFUND,
        execute_refund_payload,
    )
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;

    let alert_payload = json!({
        "order_id": order_id,
        "order_number": order.order_number,
        "payment_refund_id": payment_refund_id,
        "reason": anomaly_reason,
        "amount": refund_amount_str,
        "currency": incoming_currency,
        "stripe_event_id": stripe_event_id,
    });
    sqlx::query!(
        "INSERT INTO async_jobs (queue, job_type, payload, max_attempts) VALUES ('default', $1, $2, 3)",
        JOB_TYPE_ADMIN_ALERT_PAYMENT_ANOMALY,
        alert_payload,
    )
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;

    Ok(WebhookProcessOutcome::AnomalyRefundQueued {
        order_id,
        payment_refund_id,
        reason: anomaly_reason,
    })
}

async fn reconcile_stripe_failure_tx(
    tx: &mut Transaction<'_, Postgres>,
    hint_order_id: Option<Uuid>,
    session_id: Option<&str>,
    payment_intent_id: Option<&str>,
    attempt_number: Option<i32>,
    failure_reason: Option<&str>,
) -> Result<WebhookProcessOutcome, GelyanError> {
    let Some(order_id) =
        resolve_order_id_tx(tx, hint_order_id, session_id, payment_intent_id).await?
    else {
        return Ok(WebhookProcessOutcome::Ignored);
    };

    let order = sqlx::query!(
        r#"
        SELECT id, order_status, payment_status, fulfillment_status
        FROM orders
        WHERE id = $1
        FOR UPDATE
        "#,
        order_id,
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?;

    let Some(order) = order else {
        return Ok(WebhookProcessOutcome::Ignored);
    };

    let fail_meta = json!({
        "payment_intent_id": payment_intent_id,
        "failure_reason": failure_reason,
    });

    if let Some(cs) = session_id {
        sqlx::query!(
            r#"
            UPDATE order_payments
            SET status = 'failed',
                metadata = metadata || $2,
                updated_at = now()
            WHERE order_id = $1
              AND provider_code = 'stripe'
              AND provider_transaction_id = $3
              AND status = 'pending'
            "#,
            order_id,
            &fail_meta,
            cs,
        )
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;
    } else if let Some(att) = attempt_number {
        sqlx::query!(
            r#"
            UPDATE order_payments
            SET status = 'failed',
                metadata = metadata || $2,
                updated_at = now()
            WHERE order_id = $1
              AND attempt_number = $3
              AND status = 'pending'
            "#,
            order_id,
            &fail_meta,
            att,
        )
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;
    } else {
        sqlx::query!(
            r#"
            UPDATE order_payments
            SET status = 'failed',
                metadata = metadata || $2,
                updated_at = now()
            WHERE order_id = $1
              AND provider_code = 'stripe'
              AND status = 'pending'
            "#,
            order_id,
            &fail_meta,
        )
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;
    }

    // `§6.4`: Keep `order_status = 'pending'` and keep stock reserved until `expires_at`!
    if order.order_status == "pending"
        && matches!(
            order.payment_status.as_str(),
            "unpaid" | "pending" | "failed"
        )
    {
        sqlx::query!(
            "UPDATE orders SET payment_status = 'failed', updated_at = now() WHERE id = $1",
            order_id,
        )
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;

        let reason_txt = failure_reason.unwrap_or("card declined or async payment failed");
        let comment = format!(
            "Stripe payment attempt failed ({reason_txt}); order remains pending and retryable until expires_at"
        );
        sqlx::query!(
            r#"
            INSERT INTO order_status_history (
                order_id, order_status, payment_status, fulfillment_status, comment
            )
            VALUES ($1, 'pending', 'failed', $2, $3)
            "#,
            order_id,
            order.fulfillment_status.as_str(),
            comment,
        )
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;
    }

    Ok(WebhookProcessOutcome::PaymentFailed { order_id })
}

/// Check whether a `payment_refunds` row is still `'pending'` before calling an external PSP (`M12`).
pub async fn is_payment_refund_pending(
    pool: &PgPool,
    payment_refund_id: Uuid,
) -> Result<bool, GelyanError> {
    let status: Option<String> = sqlx::query_scalar!(
        "SELECT status FROM payment_refunds WHERE id = $1",
        payment_refund_id,
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    Ok(status.as_deref() == Some("pending"))
}

/// Record the PSP's `provider_refund_id` on a still-`'pending'` refund row when Stripe returns
/// an asynchronous/pending refund status (`M12` — finalized later by `refund.updated`).
pub async fn record_payment_refund_provider_id(
    pool: &PgPool,
    payment_refund_id: Uuid,
    provider_refund_id: &str,
) -> Result<(), GelyanError> {
    sqlx::query!(
        r#"
        UPDATE payment_refunds
        SET provider_refund_id = COALESCE($2, provider_refund_id),
            updated_at = now()
        WHERE id = $1
          AND status = 'pending' AND credit_memo_id IS NULL
        "#,
        payment_refund_id,
        provider_refund_id,
    )
    .execute(pool)
    .await
    .map_err(db_err)?;
    Ok(())
}

/// Mark a `'pending'` `payment_refunds` row as `succeeded` after Stripe `/v1/refunds` confirms
/// `status = "succeeded"` (`M12` — strictly guarded by `AND pr.status = 'pending'`).
pub async fn mark_payment_refund_succeeded(
    pool: &PgPool,
    payment_refund_id: Uuid,
    provider_refund_id: Option<&str>,
) -> Result<(), GelyanError> {
    let row = sqlx::query!(
        r#"
        UPDATE payment_refunds pr
        SET provider_refund_id = COALESCE($2, pr.provider_refund_id),
            status = 'succeeded',
            updated_at = now()
        FROM order_payments op
        JOIN orders o ON o.id = op.order_id,
        currencies cur
        WHERE pr.id = $1
          AND pr.status = 'pending' AND pr.credit_memo_id IS NULL
          AND pr.order_payment_id = op.id
          AND cur.code = pr.currency_code
        RETURNING
            o.legal_entity_id,
            o.id AS order_id,
            pr.order_payment_id,
            pr.amount,
            pr.currency_code,
            cur.minor_units,
            now() AS "settled_at!"
        "#,
        payment_refund_id,
        provider_refund_id,
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;

    if let Some(r) = row {
        let currency = parse_currency(&r.currency_code)?;
        emit_payment_settlement_event(&PaymentSettlementEvent {
            legal_entity_id: r.legal_entity_id,
            order_id: r.order_id,
            order_payment_id: r.order_payment_id,
            payment_refund_id: Some(payment_refund_id),
            event_kind: "refund_succeeded",
            amount: Money::rounded(r.amount, currency, r.minor_units as u32),
            settled_at: r.settled_at,
        });
    }
    Ok(())
}

/// Mark a `'pending'` `payment_refunds` row as `failed`, record the failure diagnostic in `metadata`
/// and enqueue an `admin.alert_payment_anomaly` job (`refund_failed`).
pub async fn mark_payment_refund_failed(
    pool: &PgPool,
    payment_refund_id: Uuid,
    error_message: &str,
) -> Result<(), GelyanError> {
    let patch = json!({ "last_error": error_message });
    // Lot D `m11` (spec §6.6 step 2): a permanently failed refund escalates an Admin alert in the
    // same statement, so the failure and its alert are recorded atomically, exactly once.
    sqlx::query!(
        r#"
        WITH failed AS (
            UPDATE payment_refunds
            SET status = 'failed',
                metadata = metadata || $2,
                updated_at = now()
            WHERE id = $1
              AND status = 'pending' AND credit_memo_id IS NULL
            RETURNING id, order_payment_id, provider_code, amount, currency_code
        )
        INSERT INTO async_jobs (queue, job_type, payload, max_attempts)
        SELECT
            'default',
            $3,
            jsonb_build_object(
                'reason', 'refund_failed',
                'order_id', op.order_id,
                'payment_refund_id', f.id,
                'provider_code', f.provider_code,
                'amount', f.amount::text,
                'currency', f.currency_code,
                'last_error', $4::text
            ),
            3
        FROM failed f
        JOIN order_payments op ON op.id = f.order_payment_id
        "#,
        payment_refund_id,
        patch,
        JOB_TYPE_ADMIN_ALERT_PAYMENT_ANOMALY,
        error_message,
    )
    .execute(pool)
    .await
    .map_err(db_err)?;
    Ok(())
}

fn db_err(err: sqlx::Error) -> GelyanError {
    GelyanError::Internal {
        message: format!("payment database error: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_redirect_url_enforces_exact_store_origin() {
        let base = "https://shop.gelyan.fr";

        assert_eq!(
            validate_redirect_url(
                "https://shop.gelyan.fr/order-confirmation?order=ORD-2026-000001",
                base,
                "success_url"
            )
            .unwrap(),
            "https://shop.gelyan.fr/order-confirmation?order=ORD-2026-000001"
        );
        assert!(validate_redirect_url("https://evil.example/phish", base, "success_url").is_err());
        assert!(
            validate_redirect_url("https://shop.gelyan.fr.evil.example/x", base, "success_url")
                .is_err()
        );
        assert!(
            validate_redirect_url("https://shop.gelyan.fr@evil.example/x", base, "success_url")
                .is_err()
        );
        assert!(validate_redirect_url("//evil.example/x", base, "success_url").is_err());
        assert!(
            validate_redirect_url("http://shop.gelyan.fr/downgrade", base, "success_url").is_err()
        );
        assert!(validate_redirect_url("javascript:alert(1)", base, "success_url").is_err());
    }
}
