//! Admin dashboard aggregation (`GET /api/admin/v1/dashboard`, `docs/design/gelyan-admin/README.md §6.1 & §10.1`).
//!
//! Strictly reuses the shared `needs_action` order predicate from [`crate::orders`], the product
//! completeness query from [`crate::products`], and the EU OSS status query from [`crate::tax`],
//! ensuring 100 % numeric consistency between the dashboard, the sidebar badge, and the list views.

use std::sync::Arc;

use gelyan_ext::{ConfigResolver, SearchEngine};
use gelyan_types::{
    CurrencyCode, DEFAULT_DISPLAY_LOCALE, GelyanError, Money, OrderNextAction, Scope,
    round_currency,
};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::attributes::JOB_TYPE_SEARCH_SYNC_SETTINGS;
use crate::catalog::parse_currency;
use crate::config::ConfigService;
use crate::orders::{AdminOrderListFilter, AdminOrderSummary, AdminOrderView, list_admin_orders};
use crate::pricing::{JOB_TYPE_SEARCH_DELETE_PRODUCT, JOB_TYPE_SEARCH_UPSERT_PRODUCT};
use crate::products::{
    AdminProductListFilter, AdminProductView, ProductCompletenessIssue, list_admin_products,
};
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

/// Rolling 7-day store activity KPIs (all money formatted server-side as `*_display`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminDashboardActivity7d {
    pub revenue_display: String,
    pub orders_count: i64,
    pub average_basket_display: String,
    pub items_per_order: String,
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

/// Incomplete draft or active product surfaced in "Catalogue à surveiller".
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
}

/// Async worker status block on the dashboard.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminDashboardWorkerService {
    pub status: WorkerServiceStatus,
    pub last_heartbeat_at: Option<OffsetDateTime>,
}

/// Effective Stripe payment mode surfaced on the dashboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StripeServiceMode {
    Disabled,
    Test,
    Live,
}

/// Combined service health snapshot for the dashboard side column.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminDashboardServices {
    pub search: AdminDashboardSearchService,
    pub worker: AdminDashboardWorkerService,
    pub stripe_mode: StripeServiceMode,
    pub last_webhook_at: Option<OffsetDateTime>,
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
    pub services: AdminDashboardServices,
}

/// Optional dependencies needed to probe live service health on the dashboard.
pub struct DashboardContext<'a> {
    pub demo_mode: bool,
    pub search_engine: Option<Arc<dyn SearchEngine>>,
    pub config_service: Option<&'a ConfigService>,
    pub worker_heartbeat: Option<&'a WorkerHeartbeat>,
}

/// Assemble the full Admin dashboard payload using the single shared `needs_action` predicate.
pub async fn get_admin_dashboard(
    pool: &PgPool,
    ctx: &DashboardContext<'_>,
) -> Result<AdminDashboardView, GelyanError> {
    // 1. "À traiter" queue (max 8 rows + exact total via the shared `needs_action` predicate).
    let (todo_orders, todo_total) = list_admin_orders(
        pool,
        &AdminOrderListFilter {
            view: Some(AdminOrderView::NeedsAction),
            limit: DASHBOARD_TODO_LIMIT,
            offset: 0,
            ..AdminOrderListFilter::default()
        },
    )
    .await?;

    let todo = todo_orders
        .into_iter()
        .map(order_summary_to_todo_item)
        .collect();

    // 2. Rolling 7-day activity KPIs + open pending payments split.
    let activity_7d = load_activity_7d(pool).await?;

    // 3. Five most recent orders (reusing the standard list query).
    let (recent_orders, _) = list_admin_orders(
        pool,
        &AdminOrderListFilter {
            view: Some(AdminOrderView::All),
            limit: DASHBOARD_RECENT_ORDERS_LIMIT,
            offset: 0,
            ..AdminOrderListFilter::default()
        },
    )
    .await?;

    // 4. EU OSS threshold tracking per legal entity.
    let oss = list_oss_status(pool).await?;

    // 5. Low-stock / out-of-stock tracked non-archived products (max 5).
    let low_stock = load_low_stock_products(pool, DASHBOARD_CATALOG_WATCH_LIMIT).await?;

    // 6. Incomplete products (max 5, reusing the shared `needs_completion` query).
    let (incomplete_rows, _) = list_admin_products(
        pool,
        &AdminProductListFilter {
            view: Some(AdminProductView::NeedsCompletion),
            limit: DASHBOARD_CATALOG_WATCH_LIMIT,
            offset: 0,
            ..AdminProductListFilter::default()
        },
    )
    .await?;
    let incomplete_products = incomplete_rows
        .into_iter()
        .map(|row| AdminDashboardIncompleteProduct {
            product_id: row.id,
            sku: row.sku,
            name: row.name,
            completeness_issues: row.completeness_issues,
        })
        .collect();

    // 7. Live service health (Meilisearch CE, async worker, Stripe mode, last webhook).
    let services = load_services_status(pool, ctx).await?;

    Ok(AdminDashboardView {
        demo_mode: ctx.demo_mode,
        todo,
        todo_total,
        activity_7d,
        recent_orders,
        oss,
        low_stock,
        incomplete_products,
        services,
    })
}

fn order_summary_to_todo_item(order: AdminOrderSummary) -> AdminDashboardTodoItem {
    let customer_display = format_customer_display(&order);
    let amount_display = order.grand_total_display.clone();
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

async fn load_activity_7d(pool: &PgPool) -> Result<AdminDashboardActivity7d, GelyanError> {
    let since = OffsetDateTime::now_utc() - Duration::days(7);

    let row = sqlx::query!(
        r#"
        SELECT
            COUNT(*)::BIGINT AS "orders_count!",
            COALESCE(SUM(o.grand_total), 0)::NUMERIC(19, 4) AS "revenue!: Decimal",
            COALESCE(
                (SELECT SUM(oi.qty_ordered)
                 FROM order_items oi
                 JOIN orders o2 ON o2.id = oi.order_id
                 WHERE o2.created_at >= $1
                   AND o2.order_status NOT IN ('draft', 'canceled')),
                0
            )::NUMERIC(19, 4) AS "total_items!: Decimal",
            COALESCE(
                (SELECT o3.currency_code
                 FROM orders o3
                 WHERE o3.created_at >= $1
                   AND o3.order_status NOT IN ('draft', 'canceled')
                 ORDER BY o3.created_at DESC
                 LIMIT 1),
                'EUR'
            ) AS "currency_code!"
        FROM orders o
        WHERE o.created_at >= $1
          AND o.order_status NOT IN ('draft', 'canceled')
        "#,
        since
    )
    .fetch_one(pool)
    .await
    .map_err(db_err)?;

    let pending_counts = sqlx::query!(
        r#"
        SELECT
            COUNT(*) FILTER (
                WHERE o.payment_status = 'pending'
                  AND o.order_status NOT IN ('canceled', 'completed')
                  AND latest_pay.provider_code = 'bank_transfer'
            )::BIGINT AS "pending_bank_transfers!",
            COUNT(*) FILTER (
                WHERE o.payment_status = 'pending'
                  AND o.order_status NOT IN ('canceled', 'completed')
                  AND latest_pay.provider_code = 'stripe'
            )::BIGINT AS "open_stripe_sessions!"
        FROM orders o
        LEFT JOIN LATERAL (
            SELECT op.provider_code
            FROM order_payments op
            WHERE op.order_id = o.id
              AND op.status IN ('pending', 'authorized')
            ORDER BY op.attempt_number DESC, op.created_at DESC
            LIMIT 1
        ) latest_pay ON TRUE
        WHERE o.payment_status = 'pending'
          AND o.order_status NOT IN ('canceled', 'completed')
        "#
    )
    .fetch_one(pool)
    .await
    .map_err(db_err)?;

    let currency = parse_currency(&row.currency_code).unwrap_or(CurrencyCode::EUR);
    let revenue = Money::rounded(row.revenue, currency, currency.default_minor_units());
    let average_basket = if row.orders_count > 0 {
        Money::rounded(
            row.revenue / Decimal::from(row.orders_count),
            currency,
            currency.default_minor_units(),
        )
    } else {
        Money::rounded(Decimal::ZERO, currency, currency.default_minor_units())
    };
    let items_per_order = if row.orders_count > 0 {
        let ratio = round_currency(row.total_items / Decimal::from(row.orders_count), 1);
        ratio.normalize().to_string().replace('.', ",")
    } else {
        "0".to_owned()
    };

    Ok(AdminDashboardActivity7d {
        revenue_display: revenue.display_for_locale(DEFAULT_DISPLAY_LOCALE),
        orders_count: row.orders_count,
        average_basket_display: average_basket.display_for_locale(DEFAULT_DISPLAY_LOCALE),
        items_per_order,
        pending_bank_transfers: pending_counts.pending_bank_transfers,
        open_stripe_sessions: pending_counts.open_stripe_sessions,
    })
}

async fn load_low_stock_products(
    pool: &PgPool,
    limit: i64,
) -> Result<Vec<AdminDashboardLowStockItem>, GelyanError> {
    let rows = sqlx::query!(
        r#"
        SELECT
            p.id,
            p.sku,
            COALESCE(
                (SELECT pt.name
                 FROM product_translations pt
                 JOIN stores s ON s.id = pt.store_id
                 WHERE pt.product_id = p.id
                 ORDER BY (s.code = 'fr') DESC, s.code ASC
                 LIMIT 1),
                p.sku
            ) AS "name!",
            (inv.quantity - inv.reserved_qty) AS "available_qty!: Decimal",
            inv.low_stock_threshold AS "low_stock_threshold: Decimal"
        FROM products p
        JOIN inventory_items inv
          ON inv.product_id = p.id
         AND inv.source_code = 'default'
        WHERE p.status <> 'archived'
          AND inv.manage_stock = TRUE
          AND (inv.quantity - inv.reserved_qty) <= COALESCE(inv.low_stock_threshold, 0)
        ORDER BY (inv.quantity - inv.reserved_qty) ASC, p.sku ASC
        LIMIT $1
        "#,
        limit
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    Ok(rows
        .into_iter()
        .map(|row| AdminDashboardLowStockItem {
            product_id: row.id,
            sku: row.sku,
            name: row.name,
            available_qty: row.available_qty.normalize().to_string(),
            low_stock_threshold: row.low_stock_threshold.map(|d| d.normalize().to_string()),
        })
        .collect())
}

async fn load_services_status(
    pool: &PgPool,
    ctx: &DashboardContext<'_>,
) -> Result<AdminDashboardServices, GelyanError> {
    let search_job_types = [
        JOB_TYPE_SEARCH_UPSERT_PRODUCT.to_owned(),
        JOB_TYPE_SEARCH_DELETE_PRODUCT.to_owned(),
        JOB_TYPE_SEARCH_SYNC_SETTINGS.to_owned(),
    ];

    let search_row = sqlx::query!(
        r#"
        SELECT
            MAX(COALESCE(locked_at, created_at)) FILTER (WHERE status = 'completed') AS "last_synced_at: OffsetDateTime",
            COUNT(*) FILTER (WHERE status IN ('pending', 'processing'))::BIGINT AS "pending_jobs!"
        FROM async_jobs
        WHERE job_type = ANY($1)
        "#,
        &search_job_types[..]
    )
    .fetch_one(pool)
    .await
    .map_err(db_err)?;

    let search_status = match &ctx.search_engine {
        Some(engine) => {
            if !engine.is_healthy().await {
                SearchServiceStatus::Down
            } else if search_row.pending_jobs >= SEARCH_LAGGING_PENDING_THRESHOLD {
                SearchServiceStatus::Lagging
            } else {
                SearchServiceStatus::Ok
            }
        }
        None => SearchServiceStatus::Down,
    };

    let last_heartbeat_at = ctx.worker_heartbeat.and_then(WorkerHeartbeat::last_at);
    let worker_status = match last_heartbeat_at {
        Some(ts)
            if (OffsetDateTime::now_utc() - ts) <= Duration::seconds(WORKER_STALLED_AFTER_SECS) =>
        {
            WorkerServiceStatus::Ok
        }
        _ => WorkerServiceStatus::Stalled,
    };

    let stripe_mode = resolve_stripe_service_mode(ctx.demo_mode, ctx.config_service).await;

    let last_webhook_at: Option<OffsetDateTime> = sqlx::query_scalar!(
        r#"
        SELECT MAX(COALESCE(processed_at, created_at)) AS "last_webhook_at: OffsetDateTime"
        FROM webhook_events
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

async fn resolve_stripe_service_mode(
    demo_mode: bool,
    config_service: Option<&ConfigService>,
) -> StripeServiceMode {
    let Some(cfg) = config_service else {
        return StripeServiceMode::Disabled;
    };
    let Ok(entries) = cfg.get_resolved_values(Scope::Global).await else {
        return StripeServiceMode::Disabled;
    };

    let stripe_entries: Vec<_> = entries
        .into_iter()
        .filter(|e| e.module_id == "gelyan-payment-stripe")
        .collect();
    if stripe_entries.is_empty() {
        return StripeServiceMode::Disabled;
    }

    let enabled = stripe_entries
        .iter()
        .find(|e| e.path == "enabled")
        .and_then(|e| e.value.as_ref())
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    if !enabled {
        return StripeServiceMode::Disabled;
    }
    if demo_mode {
        return StripeServiceMode::Test;
    }

    let publishable_key = stripe_entries
        .iter()
        .find(|e| e.path == "publishable_key")
        .and_then(|e| e.value.as_ref())
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .trim();
    if publishable_key.starts_with("pk_live_") {
        return StripeServiceMode::Live;
    }

    if let Ok(Some(secret_key)) = cfg
        .get_secret(Scope::Global, "gelyan-payment-stripe", "secret_key")
        .await
        && secret_key.trim().starts_with("sk_live_")
    {
        return StripeServiceMode::Live;
    }

    StripeServiceMode::Test
}

fn db_err(err: sqlx::Error) -> GelyanError {
    tracing::error!(error = %err, "dashboard database query failed");
    GelyanError::Internal {
        message: format!("database error: {err}"),
    }
}
