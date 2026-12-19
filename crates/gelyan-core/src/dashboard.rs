//! Admin dashboard aggregation (`GET /api/admin/v1/dashboard`, `docs/design/gelyan-admin/README.md §6.1 & §10.1`).
//!
//! Strictly reuses the shared `needs_action` order predicate from [`crate::orders`], the product
//! completeness query from [`crate::products`], and the EU OSS status query from [`crate::tax`],
//! so the dashboard, sidebar and list use the same eligibility rules.

use std::collections::BTreeMap;
use std::sync::Arc;

pub use gelyan_ext::PaymentServiceMode as StripeServiceMode;
use gelyan_ext::{PaymentProvider, SearchEngine};
use gelyan_types::{
    CurrencyCode, DEFAULT_DISPLAY_LOCALE, GelyanError, Money, OrderNextAction, round_currency,
};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Postgres, QueryBuilder, Transaction};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::attributes::JOB_TYPE_SEARCH_SYNC_SETTINGS;
use crate::catalog::parse_currency;
use crate::orders::{
    AdminOrderListFilter, AdminOrderSummary, AdminOrderView, LATEST_ORDER_PAYMENT_LATERAL_SQL,
    begin_admin_read, read_admin_order_page,
};
use crate::payment_alerts::{
    AdminPaymentAlertView, PaymentAlertListFilter, PaymentAlertStatusFilter, list_payment_alerts,
};
use crate::pricing::{JOB_TYPE_SEARCH_DELETE_PRODUCT, JOB_TYPE_SEARCH_UPSERT_PRODUCT};
use crate::products::{ProductCompletenessIssue, load_dashboard_catalog};
use crate::tax::{OssLegalEntityStatusView, list_oss_status};
use crate::worker::WorkerHeartbeat;

/// Maximum rows returned in the dashboard "À traiter" action queue (`§6.1`).
pub const DASHBOARD_TODO_LIMIT: i64 = 8;
/// Maximum rows returned in "Dernières commandes" (`§6.1`).
pub const DASHBOARD_RECENT_ORDERS_LIMIT: i64 = 5;
/// Maximum rows returned in "Stock bas" / "Produits à compléter" (`§6.1`).
pub const DASHBOARD_CATALOG_WATCH_LIMIT: i64 = 5;
/// Age threshold above which a worker heartbeat is reported as `stalled`.
pub const WORKER_STALLED_AFTER_SECS: i64 = 90;
/// Maximum number of open payment anomaly alerts surfaced on the dashboard.
pub const DASHBOARD_PAYMENT_ALERTS_LIMIT: i64 = 5;

/// Pending search job count above which search is reported as `lagging` instead of `ok`.
pub const SEARCH_LAGGING_PENDING_THRESHOLD: i64 = 20;

/// Single actionable order item surfaced in the dashboard "À traiter" queue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminDashboardTodoItem {
    pub next_action: OrderNextAction,
    pub order_id: Uuid,
    pub order_number: String,
    pub customer_display: String,
    pub amount_display: String,
    pub deadline_at: Option<OffsetDateTime>,
    pub detail: String,
}

/// Collected, net-of-refunds sales for one currency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminDashboardCurrencyActivity {
    pub currency_code: CurrencyCode,
    pub revenue_display: String,
    pub average_basket_display: String,
    pub orders_count: i64,
}

/// Activity of orders first settled in the rolling 168-hour window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminDashboardActivity7d {
    pub by_currency: Vec<AdminDashboardCurrencyActivity>,
    pub orders_count: i64,
    pub items_per_order: String,
    pub items_per_order_display: String,
    /// Current outstanding payments, irrespective of creation date.
    pub pending_bank_transfers: i64,
    pub open_stripe_sessions: i64,
}

/// Low-stock or out-of-stock tracked product surfaced in "Catalogue à surveiller".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminDashboardLowStockItem {
    pub product_id: Uuid,
    pub sku: String,
    pub name: String,
    pub available_qty: String,
    pub low_stock_threshold: Option<String>,
}

/// Incomplete draft product surfaced in "Catalogue à surveiller".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminDashboardIncompleteProduct {
    pub product_id: Uuid,
    pub sku: String,
    pub name: String,
    pub completeness_issues: Vec<ProductCompletenessIssue>,
}

/// Live health status for the Meilisearch CE search service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchServiceStatus {
    Ok,
    Lagging,
    Down,
}

/// Search service status block on the dashboard.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminDashboardSearchService {
    pub status: SearchServiceStatus,
    pub last_synced_at: Option<OffsetDateTime>,
    pub pending_jobs: i64,
}

/// Live health status for the PostgreSQL `SKIP LOCKED` async worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerServiceStatus {
    Ok,
    Stalled,
    Starting,
    Disabled,
}

/// Async worker status block on the dashboard.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminDashboardWorkerService {
    pub status: WorkerServiceStatus,
    pub last_heartbeat_at: Option<OffsetDateTime>,
}

/// Combined service health snapshot for the dashboard side column.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminDashboardServices {
    pub search: AdminDashboardSearchService,
    pub worker: AdminDashboardWorkerService,
    pub stripe_mode: StripeServiceMode,
    pub last_webhook_at: Option<OffsetDateTime>,
}

/// Missing seller fields of one legal entity, shown as a dashboard alert outside demo mode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminLegalAlertView {
    pub legal_entity_id: Uuid,
    pub legal_entity_name: String,
    pub missing_fields: Vec<crate::seller::SellerGap>,
}

/// Full Admin dashboard aggregate (`GET /api/admin/v1/dashboard`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminDashboardView {
    pub demo_mode: bool,
    pub todo: Vec<AdminDashboardTodoItem>,
    pub todo_total: i64,
    pub activity_7d: AdminDashboardActivity7d,
    pub recent_orders: Vec<AdminOrderSummary>,
    pub oss: Vec<OssLegalEntityStatusView>,
    pub low_stock: Vec<AdminDashboardLowStockItem>,
    pub incomplete_products: Vec<AdminDashboardIncompleteProduct>,
    /// Newest unacknowledged payment anomaly alerts (review Lot D, `m11`).
    pub payment_alerts: Vec<AdminPaymentAlertView>,
    /// Install-wide count of unacknowledged payment anomaly alerts.
    pub payment_alerts_open: i64,
    /// Legal entities whose generated legal blocks still miss a field (empty in demo mode).
    pub legal_alerts: Vec<AdminLegalAlertView>,
    pub services: AdminDashboardServices,
}

/// Optional dependencies needed to probe live service health on the dashboard.
pub struct DashboardContext<'a> {
    pub demo_mode: bool,
    pub search_engine: Option<Arc<dyn SearchEngine>>,
    pub stripe_provider: Option<Arc<dyn PaymentProvider>>,
    pub worker_heartbeat: Option<&'a WorkerHeartbeat>,
}

/// Assemble the full Admin dashboard payload using the single shared `needs_action` predicate.
pub async fn get_admin_dashboard(
    pool: &PgPool,
    ctx: &DashboardContext<'_>,
) -> Result<AdminDashboardView, GelyanError> {
    let mut tx = begin_admin_read(pool).await?;
    let now: OffsetDateTime = sqlx::query_scalar("SELECT now()")
        .fetch_one(&mut *tx)
        .await
        .map_err(db_err)?;
    let (todo_orders, todo_total) = read_admin_order_page(
        &mut tx,
        &AdminOrderListFilter {
            view: Some(AdminOrderView::NeedsAction),
            limit: DASHBOARD_TODO_LIMIT,
            ..Default::default()
        },
        true,
    )
    .await?;
    let mut refund_amounts = load_todo_refund_amounts(&mut tx, &todo_orders).await?;
    let todo = todo_orders
        .into_iter()
        .map(|order| {
            let refunds = refund_amounts.remove(&order.id).unwrap_or_default();
            order_summary_to_todo_item(order, &refunds)
        })
        .collect();
    let activity_7d = load_activity_7d(&mut tx, now).await?;
    let (recent_orders, _) = read_admin_order_page(
        &mut tx,
        &AdminOrderListFilter {
            limit: DASHBOARD_RECENT_ORDERS_LIMIT,
            exclude_drafts: true,
            ..Default::default()
        },
        false,
    )
    .await?;
    let (low_stock, incomplete_products) =
        load_dashboard_catalog(&mut tx, DASHBOARD_CATALOG_WATCH_LIMIT).await?;
    tx.commit().await.map_err(db_err)?;

    let mut legal_alerts = Vec::new();
    if !ctx.demo_mode {
        for entity_id in crate::seller::active_legal_entity_ids(pool).await? {
            let gaps = crate::seller::seller_gaps_admin(pool, entity_id).await?;
            if gaps.is_empty() {
                continue;
            }
            let info = crate::seller::load_admin_seller_info(pool, entity_id).await?;
            legal_alerts.push(AdminLegalAlertView {
                legal_entity_id: entity_id,
                legal_entity_name: info.legal_name,
                missing_fields: gaps,
            });
        }
    }

    let (oss, services, alerts) = tokio::try_join!(
        list_oss_status(pool),
        load_services_status(pool, ctx),
        list_payment_alerts(
            pool,
            &PaymentAlertListFilter {
                status: PaymentAlertStatusFilter::Open,
                order_id: None,
                limit: DASHBOARD_PAYMENT_ALERTS_LIMIT,
            },
        ),
    )?;

    Ok(AdminDashboardView {
        demo_mode: ctx.demo_mode,
        todo,
        todo_total,
        activity_7d,
        recent_orders,
        oss,
        low_stock,
        incomplete_products,
        payment_alerts: alerts.items,
        payment_alerts_open: alerts.open_total,
        legal_alerts,
        services,
    })
}

fn order_summary_to_todo_item(
    order: AdminOrderSummary,
    refunds: &[String],
) -> AdminDashboardTodoItem {
    let customer_display = format_customer_display(&order);
    let amount_display = if order.next_action == OrderNextAction::ReviewRefund {
        refunds.join(" + ")
    } else {
        order.grand_total_display.clone()
    };
    let deadline_at = match order.next_action {
        OrderNextAction::ConfirmBankTransfer => order.expires_at,
        _ => None,
    };
    let detail = match order.next_action {
        OrderNextAction::ReviewRefund => {
            format!("Remboursement à vérifier · {amount_display}")
        }
        OrderNextAction::ConfirmBankTransfer => {
            format!("Virement bancaire attendu · {amount_display}")
        }
        OrderNextAction::ResumeOnHold => {
            format!("Commande suspendue · {amount_display}")
        }
        OrderNextAction::IssueInvoice => {
            format!("Payée · facture à émettre · {amount_display}")
        }
        OrderNextAction::PrepareShipment => {
            format!("Payée · prête à expédier · {amount_display}")
        }
        OrderNextAction::Complete => {
            format!("Prête à clôturer · {amount_display}")
        }
        OrderNextAction::None => amount_display.clone(),
    };

    AdminDashboardTodoItem {
        next_action: order.next_action,
        order_id: order.id,
        order_number: order.order_number,
        customer_display,
        amount_display,
        deadline_at,
        detail,
    }
}

fn format_customer_display(order: &AdminOrderSummary) -> String {
    let full_name = format!(
        "{} {}",
        order.customer_first_name.trim(),
        order.customer_last_name.trim()
    );
    let name = full_name.trim();
    let company = order
        .buyer_company_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match (company, !name.is_empty()) {
        (Some(c), true) => format!("{c} ({name})"),
        (Some(c), false) => c.to_owned(),
        (None, true) => name.to_owned(),
        (None, false) => order.customer_email.clone(),
    }
}

async fn load_todo_refund_amounts(
    tx: &mut Transaction<'_, Postgres>,
    orders: &[AdminOrderSummary],
) -> Result<BTreeMap<Uuid, Vec<String>>, GelyanError> {
    let ids: Vec<_> = orders
        .iter()
        .filter(|o| o.next_action == OrderNextAction::ReviewRefund)
        .map(|o| o.id)
        .collect();
    let mut formatted: BTreeMap<Uuid, Vec<String>> = BTreeMap::new();
    if ids.is_empty() {
        return Ok(formatted);
    }
    let rows = sqlx::query!(
        r#"
        SELECT op.order_id, pr.currency_code, cur.minor_units, SUM(pr.amount) AS "amount!: Decimal"
        FROM payment_refunds pr
        JOIN order_payments op ON op.id = pr.order_payment_id
        JOIN currencies cur ON cur.code = pr.currency_code
        WHERE op.order_id = ANY($1) AND pr.status IN ('pending', 'failed')
        GROUP BY op.order_id, pr.currency_code, cur.minor_units
        ORDER BY op.order_id, pr.currency_code
        "#,
        &ids[..]
    )
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;
    for row in rows {
        let currency = parse_currency(&row.currency_code)?;
        let minor = u32::from(row.minor_units.unsigned_abs());
        let money = Money::rounded(row.amount, currency, minor);
        formatted
            .entry(row.order_id)
            .or_default()
            .push(money.display_for_locale_with_minor_units(DEFAULT_DISPLAY_LOCALE, minor));
    }
    Ok(formatted)
}

async fn load_activity_7d(
    tx: &mut Transaction<'_, Postgres>,
    now: OffsetDateTime,
) -> Result<AdminDashboardActivity7d, GelyanError> {
    let since = now - Duration::days(7);
    let rows = sqlx::query!(
        r#"
        WITH scoped_orders AS MATERIALIZED (
            SELECT o.id, o.currency_code, GREATEST(o.total_paid - o.total_refunded, 0) AS collected
            -- Fiscal projections: restricted (archived) orders keep counting.
            FROM order_fiscal_facts o
            WHERE o.order_status NOT IN ('draft', 'canceled') AND o.total_paid > 0
              AND o.payment_settled_at >= $1 AND o.payment_settled_at < $2
        ),
        item_totals AS (
            SELECT o.currency_code, SUM(i.qty_ordered - i.qty_canceled) AS total
            FROM scoped_orders o JOIN order_item_quantity_facts i ON i.order_id = o.id
            GROUP BY o.currency_code
        )
        SELECT o.currency_code AS "currency_code!", c.minor_units, COUNT(*) AS "orders_count!",
               SUM(o.collected) AS "revenue!: Decimal",
               COALESCE(it.total, 0) AS "total_items!: Decimal"
        FROM scoped_orders o JOIN currencies c ON c.code = o.currency_code
        LEFT JOIN item_totals it ON it.currency_code = o.currency_code
        GROUP BY o.currency_code, c.minor_units, it.total
        ORDER BY o.currency_code
        "#,
        since,
        now
    )
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;

    let mut pending = QueryBuilder::new(
        r#"SELECT COUNT(*) FILTER (
                  WHERE o.payment_status = 'pending' AND lp.provider_code = 'bank_transfer'
              ) AS bank_transfers,
              COUNT(*) FILTER (
                  WHERE lp.provider_code = 'stripe'
                    AND o.payment_status IN ('pending', 'failed')
                    AND lp.provider_transaction_id IS NOT NULL
                    AND lp.metadata->'session_expired' IS DISTINCT FROM 'true'::jsonb
                    AND CASE WHEN jsonb_typeof(lp.metadata->'expires_at') = 'number'
                             THEN (lp.metadata->>'expires_at')::numeric > EXTRACT(EPOCH FROM now())
                             ELSE FALSE END
              ) AS stripe_sessions FROM orders o "#,
    );
    pending.push(LATEST_ORDER_PAYMENT_LATERAL_SQL);
    pending.push(" WHERE o.order_status IN ('pending', 'on_hold') AND lp.status = 'pending'");
    let (pending_bank_transfers, open_stripe_sessions): (i64, i64) = pending
        .build_query_as()
        .fetch_one(&mut **tx)
        .await
        .map_err(db_err)?;

    let mut by_currency = Vec::with_capacity(rows.len());
    let mut orders_count = 0;
    let mut total_items = Decimal::ZERO;
    for row in rows {
        let currency_code = parse_currency(&row.currency_code)?;
        let minor = u32::from(row.minor_units.unsigned_abs());
        let display = |amount| {
            Money::rounded(amount, currency_code, minor)
                .display_for_locale_with_minor_units(DEFAULT_DISPLAY_LOCALE, minor)
        };
        by_currency.push(AdminDashboardCurrencyActivity {
            currency_code,
            revenue_display: display(row.revenue),
            average_basket_display: display(row.revenue / Decimal::from(row.orders_count)),
            orders_count: row.orders_count,
        });
        orders_count += row.orders_count;
        total_items += row.total_items;
    }
    let items_per_order = if orders_count > 0 {
        round_currency(total_items / Decimal::from(orders_count), 1)
            .normalize()
            .to_string()
    } else {
        "0".to_owned()
    };
    Ok(AdminDashboardActivity7d {
        by_currency,
        orders_count,
        items_per_order_display: items_per_order.replace('.', ","),
        items_per_order,
        pending_bank_transfers,
        open_stripe_sessions,
    })
}

async fn load_services_status(
    pool: &PgPool,
    ctx: &DashboardContext<'_>,
) -> Result<AdminDashboardServices, GelyanError> {
    let search_job_types = [
        JOB_TYPE_SEARCH_UPSERT_PRODUCT.to_owned(),
        JOB_TYPE_SEARCH_DELETE_PRODUCT.to_owned(),
        JOB_TYPE_SEARCH_SYNC_SETTINGS.to_owned(),
        crate::search::JOB_TYPE_SEARCH_REINDEX_STORE.to_owned(),
    ];

    let search_row = sqlx::query!(
        r#"
        SELECT
            -- A full reindex completes when it is only deferred behind a running one (no engine
            -- call): its own success is `search_index_states.documents_indexed_at` (below).
            GREATEST(
                MAX(completed_at) FILTER (WHERE status = 'completed' AND job_type <> $2),
                (SELECT MAX(documents_indexed_at) FROM search_index_states)
            ) AS "last_synced_at: OffsetDateTime",
            COUNT(*) FILTER (WHERE status = 'processing' OR (status = 'pending' AND run_at <= now())) AS "pending_jobs!",
            -- A reindex superseded by its pending twin (worker outcome `Superseded`) is not a failure.
            COUNT(*) FILTER (WHERE status IN ('failed', 'dead')
                             AND NOT (status = 'dead'
                                      AND COALESCE(last_error, '') LIKE 'superseded by a pending job%')) AS "failed_jobs!",
            MIN(run_at) FILTER (WHERE status = 'processing' OR (status = 'pending' AND run_at <= now())) AS "oldest_due_at: OffsetDateTime"
        FROM async_jobs
        WHERE job_type = ANY($1)
        "#,
        &search_job_types[..],
        crate::search::JOB_TYPE_SEARCH_REINDEX_STORE,
    )
    .fetch_one(pool)
    .await
    .map_err(db_err)?;

    let now = OffsetDateTime::now_utc();
    let search_status = match &ctx.search_engine {
        Some(engine) => {
            let healthy =
                tokio::time::timeout(std::time::Duration::from_secs(2), engine.is_healthy())
                    .await
                    .unwrap_or(false);
            if !healthy {
                SearchServiceStatus::Down
            } else if search_row.pending_jobs >= SEARCH_LAGGING_PENDING_THRESHOLD
                || search_row.failed_jobs > 0
                || search_row
                    .oldest_due_at
                    .is_some_and(|at| now - at >= Duration::minutes(2))
            {
                SearchServiceStatus::Lagging
            } else {
                SearchServiceStatus::Ok
            }
        }
        None => SearchServiceStatus::Down,
    };

    let last_heartbeat_at = ctx.worker_heartbeat.and_then(WorkerHeartbeat::last_at);
    let worker_status = match ctx.worker_heartbeat {
        Some(hb) if hb.enabled() && hb.healthy_at(now) => WorkerServiceStatus::Ok,
        Some(hb) if hb.enabled() && hb.starting_at(now) => WorkerServiceStatus::Starting,
        Some(hb) if hb.enabled() => WorkerServiceStatus::Stalled,
        _ => WorkerServiceStatus::Disabled,
    };

    let stripe_mode = load_stripe_service_mode(pool, ctx.stripe_provider.as_deref()).await?;

    let last_webhook_at: Option<OffsetDateTime> = sqlx::query_scalar!(
        r#"
        SELECT MAX(COALESCE(processed_at, created_at)) AS "last_webhook_at: OffsetDateTime"
        FROM webhook_events
        WHERE provider_code = 'stripe'
        "#
    )
    .fetch_one(pool)
    .await
    .map_err(db_err)?;

    Ok(AdminDashboardServices {
        search: AdminDashboardSearchService {
            status: search_status,
            last_synced_at: search_row.last_synced_at,
            pending_jobs: search_row.pending_jobs,
        },
        worker: AdminDashboardWorkerService {
            status: worker_status,
            last_heartbeat_at,
        },
        stripe_mode,
        last_webhook_at,
    })
}

async fn load_stripe_service_mode(
    pool: &PgPool,
    provider: Option<&dyn PaymentProvider>,
) -> Result<StripeServiceMode, GelyanError> {
    let Some(provider) = provider else {
        return Ok(StripeServiceMode::Disabled);
    };
    let stores: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT s.channel_id, s.id FROM stores s JOIN channels c ON c.id = s.channel_id WHERE s.is_active AND c.is_active",
    ).fetch_all(pool).await.map_err(db_err)?;
    if stores.is_empty() {
        return Ok(provider.service_mode(None, None).await);
    }
    let mut mode = StripeServiceMode::Disabled;
    for (channel, store) in stores {
        let current = provider.service_mode(Some(channel), Some(store)).await;
        mode = match (mode, current) {
            (StripeServiceMode::Unavailable, _) | (_, StripeServiceMode::Unavailable) => {
                StripeServiceMode::Unavailable
            }
            (StripeServiceMode::Disabled, mode) | (mode, StripeServiceMode::Disabled) => mode,
            (left, right) if left == right => left,
            _ => StripeServiceMode::Mixed,
        };
    }
    Ok(mode)
}

fn db_err(err: sqlx::Error) -> GelyanError {
    tracing::error!(error = %err, "dashboard database query failed");
    GelyanError::Internal {
        message: format!("database error: {err}"),
    }
}
