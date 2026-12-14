//! Guest order tracking links (spec §6).
//!
//! A link is created in the `PlaceOrder` transaction of every guest order; only the SHA-256 of
//! the credential is stored, and the mail worker mints the link from the row id. It stays valid
//! until 180 days after the order settles (set by `settle_order_tracking_tokens`), and is revoked
//! at once by a newer link, the restricted archive and anonymisation (database triggers).
//! Every failed lookup is the same `tracking_link_invalid`.

use std::net::IpAddr;

use sqlx::{Postgres, Transaction};
use time::Duration;
use uuid::Uuid;

use super::area::{CustomerOrderDetail, document_of_order, load_order_detail};
use super::mail::enqueue_tracking_link_tx;
use super::{AccountError, AccountTokenKey, AccountsService, StoreScope, TokenPurpose, throttle};
use crate::accounting::facturx::PrivatePdf;
use gelyan_ext::AccountingDocumentKind;
use gelyan_ext::MediaStorage;

/// Silent quota of new-link requests per address.
pub const LINKS_PER_ADDRESS_PER_HOUR: i32 = 5;
/// Silent quota of new-link requests per client IP.
pub const LINKS_PER_IP_PER_HOUR: i32 = 20;

/// Create the tracking link of a guest order and queue its message, inside the caller's
/// transaction (`PlaceOrder` phase 1, or a renewal). Older links of the order are revoked.
///
/// The deadline is a business date, not the request date: a renewal inherits the deadline the
/// settlement gave the previous link (settlement + 180 days), so asking again never extends it.
/// An order settled before any link existed (historical order) starts its 180 days at the
/// renewal. Once the settled deadline has passed, no link is issued and `None` is returned.
pub async fn issue_tracking_link_tx(
    tx: &mut Transaction<'_, Postgres>,
    key: &AccountTokenKey,
    scope: &StoreScope,
    order_id: Uuid,
    recipient_email: &str,
) -> Result<Option<Uuid>, AccountError> {
    // (settled, deadline of the latest link, deadline already passed)
    let (settled, deadline, expired): (bool, Option<time::OffsetDateTime>, bool) = sqlx::query_as(
        "SELECT settled, deadline, deadline IS NOT NULL AND deadline <= transaction_timestamp()
           FROM (SELECT (o.order_status IN ('completed', 'canceled')
                         OR o.fulfillment_status IN ('delivered', 'returned')) AS settled,
                        (SELECT t.expires_at FROM order_tracking_tokens t
                          WHERE t.order_id = o.id
                          ORDER BY t.created_at DESC, t.id DESC LIMIT 1) AS deadline
                   FROM orders o WHERE o.id = $1) s",
    )
    .bind(order_id)
    .fetch_one(&mut **tx)
    .await?;
    if settled && expired {
        return Ok(None);
    }
    sqlx::query(
        "UPDATE order_tracking_tokens SET revoked_at = transaction_timestamp()
          WHERE order_id = $1 AND revoked_at IS NULL",
    )
    .bind(order_id)
    .execute(&mut **tx)
    .await?;
    let id = Uuid::now_v7();
    let token = key.issue(TokenPurpose::OrderTracking, id);
    let expires_at = match (settled, deadline) {
        (true, Some(deadline)) => Some(deadline),
        (true, None) => Some(
            sqlx::query_scalar::<_, time::OffsetDateTime>(
                "SELECT transaction_timestamp() + interval '180 days'",
            )
            .fetch_one(&mut **tx)
            .await?,
        ),
        (false, _) => None,
    };
    sqlx::query(
        "INSERT INTO order_tracking_tokens (id, order_id, token_hash, expires_at)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(id)
    .bind(order_id)
    .bind(token.digest())
    .bind(expires_at)
    .execute(&mut **tx)
    .await?;
    enqueue_tracking_link_tx(tx, scope, recipient_email, order_id, id).await?;
    Ok(Some(id))
}

impl AccountsService {
    /// Order designated by a valid tracking credential.
    async fn tracked_order(&self, raw_token: &str) -> Result<Uuid, AccountError> {
        let id = self
            .keys
            .tokens
            .open(TokenPurpose::OrderTracking, raw_token)
            .ok_or(AccountError::TrackingLinkInvalid)?;
        let order: Option<Uuid> = sqlx::query_scalar(
            "SELECT t.order_id FROM order_tracking_tokens t JOIN orders o ON o.id = t.order_id
              WHERE t.id = $1 AND t.token_hash = $2 AND t.revoked_at IS NULL
                AND (t.expires_at IS NULL OR t.expires_at > $3)
                AND o.restricted_at IS NULL AND o.anonymized_at IS NULL",
        )
        .bind(id)
        .bind(super::tokens::digest(raw_token))
        .bind(self.now())
        .fetch_optional(&self.pool)
        .await?;
        order.ok_or(AccountError::TrackingLinkInvalid)
    }

    /// `POST /order-tracking/lookup`.
    pub async fn tracking_lookup(
        &self,
        raw_token: &str,
    ) -> Result<CustomerOrderDetail, AccountError> {
        let order = self.tracked_order(raw_token).await?;
        let detail = load_order_detail(&self.pool, order)
            .await?
            .ok_or(AccountError::TrackingLinkInvalid)?;
        // Audit trail of guest access: the order id only, never the link or the address.
        tracing::info!(target: "gelyan::audit", order_id = %order, "order opened with a tracking link");
        Ok(detail)
    }

    /// `POST /order-tracking/documents/{id}`.
    pub async fn tracking_document(
        &self,
        storage: &dyn MediaStorage,
        raw_token: &str,
        kind: AccountingDocumentKind,
        document_id: Uuid,
    ) -> Result<PrivatePdf, AccountError> {
        let order = self.tracked_order(raw_token).await?;
        document_of_order(&self.pool, storage, order, kind, document_id)
            .await
            .map_err(|err| match err {
                AccountError::NotFound => AccountError::TrackingLinkInvalid,
                other => other,
            })
    }

    /// `POST /order-tracking/links`: a fresh link to the order's own address when the number
    /// and the address match a guest order that is not archived. Always the same outcome.
    pub async fn request_tracking_link(
        &self,
        scope: &StoreScope,
        order_number: &str,
        raw_email: &str,
        ip: Option<IpAddr>,
    ) -> Result<(), AccountError> {
        let number = order_number.trim();
        let email = raw_email.trim();
        if number.is_empty() || number.len() > 64 || email.is_empty() || email.len() > 254 {
            return Ok(());
        }
        let now = self.now();
        let hour = Duration::hours(1);
        if let Some(ip) = ip {
            let subject = self.keys.throttle.subject(
                "tracking-link-ip",
                scope.channel_id,
                &ip.to_canonical().to_string(),
            );
            if !throttle::consume_quota(&self.pool, &subject, LINKS_PER_IP_PER_HOUR, hour, now)
                .await?
            {
                return Ok(());
            }
        }
        let subject = self
            .keys
            .throttle
            .subject("tracking-link", scope.channel_id, email);
        if !throttle::consume_quota(&self.pool, &subject, LINKS_PER_ADDRESS_PER_HOUR, hour, now)
            .await?
        {
            return Ok(());
        }
        let mut tx = self.pool.begin().await?;
        let order: Option<(Uuid, String)> = sqlx::query_as(
            "SELECT id, customer_email FROM orders
              WHERE channel_id = $1 AND order_number = $2 AND LOWER(customer_email) = LOWER($3)
                AND is_guest_order AND customer_id IS NULL
                AND restricted_at IS NULL AND anonymized_at IS NULL
              FOR UPDATE",
        )
        .bind(scope.channel_id)
        .bind(number)
        .bind(email)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some((order_id, order_email)) = order {
            let order_scope: Option<(Uuid, Uuid, String)> = sqlx::query_as(
                "SELECT o.store_id, o.legal_entity_id, s.base_url FROM orders o
                   JOIN stores s ON s.id = o.store_id WHERE o.id = $1",
            )
            .bind(order_id)
            .fetch_optional(&mut *tx)
            .await?;
            if let Some((store_id, legal_entity_id, origin)) = order_scope {
                let scope = StoreScope {
                    store_id,
                    channel_id: scope.channel_id,
                    legal_entity_id,
                    origin,
                };
                let issued = issue_tracking_link_tx(
                    &mut tx,
                    &self.keys.tokens,
                    &scope,
                    order_id,
                    &order_email,
                )
                .await?;
                if issued.is_some() {
                    tracing::info!(target: "gelyan::audit", %order_id, "guest tracking link renewed");
                }
            }
        }
        tx.commit().await?;
        Ok(())
    }
}
