//! Admin « Clients » (spec §7). An operator never reads or sets a password and never sees a
//! credential. Addresses are masked for roles without the customer-data permission, with the
//! P1.3 rule (`l•••@example.org`). Each action is traced with its actor in the `gelyan::audit`
//! log (P1.6 moves it to `admin_audit_logs`).

use serde::Serialize;
use time::OffsetDateTime;
use uuid::Uuid;

use super::addresses::SavedAddress;
use super::sessions::revoke_all;
use super::{AccountError, AccountsService, StoreScope};
use crate::privacy::handling::mask_email;

/// Roles allowed to see customer addresses in full and to act on accounts.
pub const CUSTOMER_DATA_ROLES: &[&str] = &["super_admin", "admin"];

/// Whether `role_code` holds the customer-data permission.
#[must_use]
pub fn can_manage_customers(role_code: &str) -> bool {
    CUSTOMER_DATA_ROLES.contains(&role_code)
}

/// List filters.
#[derive(Debug, Clone, Default)]
pub struct CustomerListFilter {
    /// Matches the address or the name (case ignored).
    pub q: Option<String>,
    pub verified: Option<bool>,
    pub active: Option<bool>,
    pub page: i64,
}

/// Customers per Admin page.
pub const ADMIN_PAGE_SIZE: i64 = 25;
/// Orders shown per page on a customer's detail, newest first.
pub const CUSTOMER_ORDERS_PAGE_SIZE: i64 = 50;

/// One row of the Admin list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AdminCustomerSummary {
    pub id: Uuid,
    pub email: String,
    pub email_masked: bool,
    pub first_name: String,
    pub last_name: String,
    pub channel_name: String,
    pub is_active: bool,
    pub is_verified: bool,
    pub order_count: i64,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

/// One order of the customer (links to the existing order detail).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AdminCustomerOrder {
    pub id: Uuid,
    pub order_number: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    pub order_status: String,
    pub grand_total_display: String,
}

/// Admin detail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AdminCustomerDetail {
    #[serde(flatten)]
    pub summary: AdminCustomerSummary,
    pub phone: Option<String>,
    pub company_name: Option<String>,
    pub siren: Option<String>,
    pub vat_number: Option<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub email_verified_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_login_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub password_changed_at: Option<OffsetDateTime>,
    pub active_session_count: i64,
    /// Addresses are shown only with the customer-data permission.
    pub addresses: Vec<SavedAddress>,
    /// One page of [`CUSTOMER_ORDERS_PAGE_SIZE`] orders, newest first; the total is
    /// `summary.order_count`.
    pub orders: Vec<AdminCustomerOrder>,
    pub orders_page: i64,
}

/// Outcome of an Admin account action shown to the operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdminActionOutcome {
    Done,
    /// The reset link is suspended after an email change; nothing was sent.
    ResetEmbargoed {
        until: OffsetDateTime,
    },
}

/// Admin account actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdminCustomerAction {
    SendPasswordReset,
    ResendVerification,
    Deactivate,
    Reactivate,
    RevokeSessions,
}

impl AdminCustomerAction {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SendPasswordReset => "send_password_reset",
            Self::ResendVerification => "resend_verification",
            Self::Deactivate => "deactivate",
            Self::Reactivate => "reactivate",
            Self::RevokeSessions => "revoke_sessions",
        }
    }
}

/// Who performs an Admin action.
#[derive(Debug, Clone)]
pub struct AdminActor {
    pub admin_id: Uuid,
    pub display_name: String,
    pub role_code: String,
}

type SummaryRow = (
    Uuid,
    String,
    String,
    String,
    String,
    bool,
    Option<OffsetDateTime>,
    i64,
    OffsetDateTime,
);

fn summary(row: SummaryRow, full: bool) -> AdminCustomerSummary {
    let (
        id,
        email,
        first_name,
        last_name,
        channel_name,
        is_active,
        verified,
        order_count,
        created_at,
    ) = row;
    AdminCustomerSummary {
        id,
        email: if full { email } else { mask_email(&email) },
        email_masked: !full,
        first_name,
        last_name,
        channel_name,
        is_active,
        is_verified: verified.is_some(),
        order_count,
        created_at,
    }
}

macro_rules! summary_select {
    () => {
        "SELECT c.id, c.email, c.first_name, c.last_name, ch.name,
        c.is_active, c.email_verified_at,
        (SELECT COUNT(*) FROM orders o WHERE o.customer_id = c.id),
        c.created_at
   FROM customers c JOIN channels ch ON ch.id = c.channel_id
  WHERE c.anonymized_at IS NULL"
    };
}

macro_rules! list_conditions {
    () => {
        " AND ($1::text IS NULL OR ($4::bool AND c.email ILIKE $1)
              OR (c.first_name || ' ' || c.last_name) ILIKE $1
              OR (c.last_name || ' ' || c.first_name) ILIKE $1)
          AND ($2::bool IS NULL OR (c.email_verified_at IS NOT NULL) = $2)
          AND ($3::bool IS NULL OR c.is_active = $3)"
    };
}

fn escape_like(q: &str) -> String {
    q.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

impl AccountsService {
    /// Admin list (newest first).
    pub async fn admin_list_customers(
        &self,
        role_code: &str,
        filter: &CustomerListFilter,
    ) -> Result<(Vec<AdminCustomerSummary>, i64), AccountError> {
        let q = filter
            .q
            .as_deref()
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .map(|q| {
                format!(
                    "%{}%",
                    escape_like(&q.chars().take(100).collect::<String>())
                )
            });
        // A role that only sees masked addresses searches by name: matching on the address
        // would confirm a full address it is not allowed to read (spec §7).
        let full = can_manage_customers(role_code);
        let total: i64 = sqlx::query_scalar(concat!(
            "SELECT COUNT(*) FROM customers c WHERE c.anonymized_at IS NULL",
            list_conditions!()
        ))
        .bind(&q)
        .bind(filter.verified)
        .bind(filter.active)
        .bind(full)
        .fetch_one(&self.pool)
        .await?;
        let page = filter.page.max(1);
        let rows: Vec<SummaryRow> = sqlx::query_as(concat!(
            summary_select!(),
            list_conditions!(),
            " ORDER BY c.created_at DESC, c.id DESC LIMIT $5 OFFSET $6"
        ))
        .bind(&q)
        .bind(filter.verified)
        .bind(filter.active)
        .bind(full)
        .bind(ADMIN_PAGE_SIZE)
        .bind((page - 1).saturating_mul(ADMIN_PAGE_SIZE))
        .fetch_all(&self.pool)
        .await?;
        Ok((rows.into_iter().map(|r| summary(r, full)).collect(), total))
    }

    /// Admin detail.
    pub async fn admin_customer_detail(
        &self,
        role_code: &str,
        customer_id: Uuid,
        orders_page: i64,
    ) -> Result<AdminCustomerDetail, AccountError> {
        let orders_page = orders_page.clamp(1, 100_000);
        let row: Option<SummaryRow> = sqlx::query_as(concat!(summary_select!(), " AND c.id = $1"))
            .bind(customer_id)
            .fetch_optional(&self.pool)
            .await?;
        let full = can_manage_customers(role_code);
        let summary = summary(row.ok_or(AccountError::NotFound)?, full);
        #[allow(clippy::type_complexity)]
        let extra: (
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<OffsetDateTime>,
            Option<OffsetDateTime>,
            Option<OffsetDateTime>,
        ) = sqlx::query_as(
            "SELECT phone, company_name, siren, vat_number, email_verified_at, last_login_at,
                    password_changed_at
               FROM customers WHERE id = $1",
        )
        .bind(customer_id)
        .fetch_one(&self.pool)
        .await?;
        let now = self.now();
        let sessions: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sessions
              WHERE subject_type = 'customer' AND subject_id = $1 AND revoked_at IS NULL
                AND expires_at > $2
                AND COALESCE(last_seen_at, created_at) > $3",
        )
        .bind(customer_id)
        .bind(now)
        .bind(now - super::SESSION_IDLE_TTL)
        .fetch_one(&self.pool)
        .await?;
        let addresses = if full {
            self.list_addresses(customer_id).await?
        } else {
            Vec::new()
        };
        #[allow(clippy::type_complexity)]
        let orders: Vec<(
            Uuid,
            String,
            OffsetDateTime,
            String,
            rust_decimal::Decimal,
            String,
            i32,
            String,
        )> = sqlx::query_as(
            "SELECT o.id, o.order_number, o.created_at, o.order_status, o.grand_total,
                        o.currency_code::text, cur.minor_units::int, s.locale
                   FROM orders o JOIN currencies cur ON cur.code = o.currency_code
                   JOIN stores s ON s.id = o.store_id
                  WHERE o.customer_id = $1
                  ORDER BY o.created_at DESC, o.id DESC LIMIT $2 OFFSET $3",
        )
        .bind(customer_id)
        .bind(CUSTOMER_ORDERS_PAGE_SIZE)
        .bind((orders_page - 1) * CUSTOMER_ORDERS_PAGE_SIZE)
        .fetch_all(&self.pool)
        .await?;
        let orders = orders
            .into_iter()
            .map(
                |(id, order_number, created_at, order_status, total, currency, minor, locale)| {
                    let code = gelyan_types::CurrencyCode::parse(&currency)
                        .unwrap_or(gelyan_types::CurrencyCode::EUR);
                    AdminCustomerOrder {
                        id,
                        order_number,
                        created_at,
                        order_status,
                        grand_total_display: gelyan_types::Money::new(total, code)
                            .display_for_locale_with_minor_units(
                                &locale,
                                u32::try_from(minor).unwrap_or(2),
                            ),
                    }
                },
            )
            .collect();
        let (
            phone,
            company_name,
            siren,
            vat_number,
            email_verified_at,
            last_login_at,
            password_changed_at,
        ) = extra;
        Ok(AdminCustomerDetail {
            summary,
            phone: if full { phone } else { None },
            company_name,
            siren,
            vat_number,
            email_verified_at,
            last_login_at,
            password_changed_at,
            active_session_count: sessions,
            addresses,
            orders,
            orders_page,
        })
    }

    /// Run an Admin action. The caller has already checked [`can_manage_customers`]; it is
    /// checked again here.
    pub async fn admin_customer_action(
        &self,
        actor: &AdminActor,
        customer_id: Uuid,
        action: AdminCustomerAction,
    ) -> Result<AdminActionOutcome, AccountError> {
        if !can_manage_customers(&actor.role_code) {
            return Err(AccountError::Internal(
                gelyan_types::GelyanError::Forbidden {
                    message: "customer management requires the customer-data permission".to_owned(),
                },
            ));
        }
        let account: Option<(Uuid, String, bool, Option<OffsetDateTime>)> = sqlx::query_as(
            "SELECT channel_id, email, is_active, email_verified_at FROM customers
              WHERE id = $1 AND anonymized_at IS NULL",
        )
        .bind(customer_id)
        .fetch_optional(&self.pool)
        .await?;
        let (channel_id, email, is_active, verified) = account.ok_or(AccountError::NotFound)?;
        let now = self.now();
        let mut outcome = AdminActionOutcome::Done;
        match action {
            AdminCustomerAction::SendPasswordReset | AdminCustomerAction::ResendVerification => {
                // Reset: verified and active accounts only. Resend: unverified active accounts.
                if !is_active
                    || (action == AdminCustomerAction::ResendVerification) != verified.is_none()
                {
                    return Err(AccountError::field(
                        "customer_action_not_applicable",
                        "action",
                        "this action does not apply to the account's verification state",
                    ));
                }
                let scope = channel_scope(&self.pool, channel_id).await?;
                // The link always goes to the registered address only.
                if action == AdminCustomerAction::ResendVerification {
                    self.send_verification_to(&scope, &email, now).await?;
                } else if let super::lifecycle::ResetOutcome::Embargoed { until } =
                    self.send_reset(&scope, &email, now).await?
                {
                    outcome = AdminActionOutcome::ResetEmbargoed { until };
                }
            }
            AdminCustomerAction::Deactivate => {
                let mut tx = self.pool.begin().await?;
                sqlx::query(
                    "UPDATE customers SET is_active = FALSE, updated_at = $2 WHERE id = $1",
                )
                .bind(customer_id)
                .bind(now)
                .execute(&mut *tx)
                .await?;
                revoke_all(&mut *tx, customer_id, None, now).await?;
                sqlx::query(
                    "DELETE FROM customer_tokens WHERE customer_id = $1 AND consumed_at IS NULL",
                )
                .bind(customer_id)
                .execute(&mut *tx)
                .await?;
                tx.commit().await?;
            }
            AdminCustomerAction::Reactivate => {
                sqlx::query("UPDATE customers SET is_active = TRUE, updated_at = $2 WHERE id = $1")
                    .bind(customer_id)
                    .bind(now)
                    .execute(&self.pool)
                    .await?;
            }
            AdminCustomerAction::RevokeSessions => {
                revoke_all(&self.pool, customer_id, None, now).await?;
            }
        }
        tracing::info!(
            target: "gelyan::audit",
            admin_id = %actor.admin_id,
            actor = %actor.display_name,
            %customer_id,
            action = action.as_str(),
            embargoed = matches!(outcome, AdminActionOutcome::ResetEmbargoed { .. }),
            "admin customer action"
        );
        Ok(outcome)
    }
}

/// Scope of the default store of a channel (Admin-triggered messages).
async fn channel_scope(pool: &sqlx::PgPool, channel_id: Uuid) -> Result<StoreScope, AccountError> {
    let row: Option<(Uuid, Uuid, String)> = sqlx::query_as(
        "SELECT s.id, c.legal_entity_id, s.base_url FROM stores s
           JOIN channels c ON c.id = s.channel_id
          WHERE s.channel_id = $1 AND s.is_active
          ORDER BY s.is_default DESC, s.created_at, s.id LIMIT 1",
    )
    .bind(channel_id)
    .fetch_optional(pool)
    .await?;
    let (store_id, legal_entity_id, origin) = row.ok_or(AccountError::NotFound)?;
    Ok(StoreScope {
        store_id,
        channel_id,
        legal_entity_id,
        origin,
    })
}
