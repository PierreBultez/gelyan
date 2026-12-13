//! Enqueue helpers of the account and tracking messages (identifier-only payloads; the
//! recipient goes to the erasable private copy, the link is minted at dispatch).

use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::{AccountError, StoreScope};
use crate::mail::account::AccountMailIds;
use crate::mail::outbox::{
    EmailIntent, EmailTemplateId, RecipientRole, enqueue_email_tx, stable_message_id,
};

fn slug(template: EmailTemplateId) -> String {
    template.as_str().replace('_', "-")
}

/// Queue one message to an account holder.
pub(crate) async fn enqueue_account_mail_tx(
    tx: &mut Transaction<'_, Postgres>,
    template: EmailTemplateId,
    scope: &StoreScope,
    recipient_email: &str,
    ids: AccountMailIds,
    event_id: Uuid,
) -> Result<(), AccountError> {
    let intent = EmailIntent {
        template,
        recipient_role: RecipientRole::AccountHolder,
        recipient_email: recipient_email.trim().to_owned(),
        legal_entity_id: scope.legal_entity_id,
        channel_id: scope.channel_id,
        store_id: scope.store_id,
        payload: ids.payload(),
        event_id,
        message_id: stable_message_id(&slug(template), event_id, &scope.origin),
    };
    enqueue_email_tx(tx, &intent).await?;
    Ok(())
}

/// Queue the guest tracking link of an order (recipient: the order's contact address).
pub(crate) async fn enqueue_tracking_link_tx(
    tx: &mut Transaction<'_, Postgres>,
    scope: &StoreScope,
    recipient_email: &str,
    order_id: Uuid,
    tracking_token_id: Uuid,
) -> Result<(), AccountError> {
    let template = EmailTemplateId::GuestTrackingLink;
    let intent = EmailIntent {
        template,
        recipient_role: RecipientRole::OrderContact,
        recipient_email: recipient_email.trim().to_owned(),
        legal_entity_id: scope.legal_entity_id,
        channel_id: scope.channel_id,
        store_id: scope.store_id,
        payload: serde_json::json!({
            "order_id": order_id,
            "order_tracking_token_id": tracking_token_id,
        }),
        event_id: tracking_token_id,
        message_id: stable_message_id(&slug(template), tracking_token_id, &scope.origin),
    };
    enqueue_email_tx(tx, &intent).await?;
    Ok(())
}
