//! P1.4a Admin « Clients » (`/api/admin/v1/customers*`, spec §7).
//!
//! Every Admin role can list and open customers; the address, phone and full email are shown
//! only to the customer-data roles (`super_admin`, `admin`). Actions need that permission and
//! are logged with the actor. An operator never sets or reads a password and never sees a token.

use axum::Json;
use axum::extract::State;
use gelyan_core::accounts::admin::{
    ADMIN_PAGE_SIZE, AdminActionOutcome, AdminActor, AdminCustomerAction, AdminCustomerDetail,
    AdminCustomerSummary, CUSTOMER_ORDERS_PAGE_SIZE, CustomerListFilter, can_manage_customers,
};
use gelyan_types::{GelyanError, ProblemDetails};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use crate::customer::{SavedAddressDto, account_problem};
use crate::error::{AdminJson, AdminPath, AdminQuery};
use crate::security::AuthenticatedAdmin;
use crate::{ApiError, AppState};

#[derive(Debug, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct AdminCustomerQuery {
    /// Part of the email address or of the name.
    pub q: Option<String>,
    pub verified: Option<bool>,
    pub active: Option<bool>,
    /// 1-based page.
    pub page: Option<i64>,
}

/// One customer of the Admin list.
#[derive(Debug, Serialize, ToSchema)]
pub struct AdminCustomerSummaryDto {
    pub id: Uuid,
    /// Partly masked when `email_masked` is true.
    pub email: String,
    pub email_masked: bool,
    pub first_name: String,
    pub last_name: String,
    pub channel_name: String,
    pub is_active: bool,
    pub is_verified: bool,
    pub order_count: i64,
    #[schema(format = DateTime)]
    pub created_at: String,
}

fn rfc3339(t: time::OffsetDateTime) -> String {
    t.format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}

impl From<AdminCustomerSummary> for AdminCustomerSummaryDto {
    fn from(s: AdminCustomerSummary) -> Self {
        Self {
            id: s.id,
            email: s.email,
            email_masked: s.email_masked,
            first_name: s.first_name,
            last_name: s.last_name,
            channel_name: s.channel_name,
            is_active: s.is_active,
            is_verified: s.is_verified,
            order_count: s.order_count,
            created_at: rfc3339(s.created_at),
        }
    }
}

/// Paginated customers.
#[derive(Debug, Serialize, ToSchema)]
pub struct AdminCustomerPageDto {
    pub customers: Vec<AdminCustomerSummaryDto>,
    pub total: i64,
    pub page: i64,
    pub page_size: i64,
    /// The caller may run the account actions and see full contact data.
    pub can_manage: bool,
}

/// One order of the customer.
#[derive(Debug, Serialize, ToSchema)]
pub struct AdminCustomerOrderDto {
    pub id: Uuid,
    pub order_number: String,
    #[schema(format = DateTime)]
    pub created_at: String,
    pub order_status: String,
    pub grand_total_display: String,
}

/// Customer detail.
#[derive(Debug, Serialize, ToSchema)]
pub struct AdminCustomerDetailDto {
    pub customer: AdminCustomerSummaryDto,
    pub phone: Option<String>,
    pub company_name: Option<String>,
    pub siren: Option<String>,
    pub vat_number: Option<String>,
    #[schema(format = DateTime)]
    pub email_verified_at: Option<String>,
    #[schema(format = DateTime)]
    pub last_login_at: Option<String>,
    #[schema(format = DateTime)]
    pub password_changed_at: Option<String>,
    pub active_session_count: i64,
    pub addresses: Vec<SavedAddressDto>,
    /// One page of orders, newest first.
    pub orders: Vec<AdminCustomerOrderDto>,
    /// Orders of the account (all pages).
    pub orders_total: i64,
    /// 1-based page of `orders`.
    pub orders_page: i64,
    pub orders_page_size: i64,
    pub can_manage: bool,
}

#[derive(Debug, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct AdminCustomerDetailQuery {
    /// 1-based page of the customer's orders (50 per page).
    pub orders_page: Option<i64>,
}

fn detail_dto(d: AdminCustomerDetail, can_manage: bool) -> AdminCustomerDetailDto {
    let orders_total = d.summary.order_count;
    AdminCustomerDetailDto {
        orders_total,
        orders_page: d.orders_page,
        orders_page_size: CUSTOMER_ORDERS_PAGE_SIZE,
        customer: d.summary.into(),
        phone: d.phone,
        company_name: d.company_name,
        siren: d.siren,
        vat_number: d.vat_number,
        email_verified_at: d.email_verified_at.map(rfc3339),
        last_login_at: d.last_login_at.map(rfc3339),
        password_changed_at: d.password_changed_at.map(rfc3339),
        active_session_count: d.active_session_count,
        addresses: d.addresses.into_iter().map(Into::into).collect(),
        orders: d
            .orders
            .into_iter()
            .map(|o| AdminCustomerOrderDto {
                id: o.id,
                order_number: o.order_number,
                created_at: rfc3339(o.created_at),
                order_status: o.order_status,
                grand_total_display: o.grand_total_display,
            })
            .collect(),
        can_manage,
    }
}

/// Admin action on an account.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AdminCustomerActionDto {
    /// `send_password_reset`, `resend_verification`, `deactivate`, `reactivate` or
    /// `revoke_sessions`.
    pub action: String,
}

/// List customers.
#[utoipa::path(
    get, path = "/api/admin/v1/customers", operation_id = "listAdminCustomers", tag = "admin",
    params(AdminCustomerQuery),
    responses(
        (status = 200, description = "Customers, newest first", body = AdminCustomerPageDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn list_customers(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminQuery(q): AdminQuery<AdminCustomerQuery>,
) -> Result<Json<AdminCustomerPageDto>, ApiError> {
    let role = auth.session.admin.role_code.as_str();
    let page = q.page.unwrap_or(1).clamp(1, 100_000);
    let filter = CustomerListFilter {
        q: q.q,
        verified: q.verified,
        active: q.active,
        page,
    };
    let (customers, total) = state
        .accounts
        .admin_list_customers(role, &filter)
        .await
        .map_err(|e| account_problem(e, "/api/admin/v1/customers"))?;
    Ok(Json(AdminCustomerPageDto {
        customers: customers.into_iter().map(Into::into).collect(),
        total,
        page,
        page_size: ADMIN_PAGE_SIZE,
        can_manage: can_manage_customers(role),
    }))
}

/// Open a customer.
#[utoipa::path(
    get, path = "/api/admin/v1/customers/{id}", operation_id = "getAdminCustomer", tag = "admin",
    params(("id" = Uuid, Path, description = "Customer id"), AdminCustomerDetailQuery),
    responses(
        (status = 200, description = "Customer detail", body = AdminCustomerDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Unknown or erased customer", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_customer(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    AdminQuery(q): AdminQuery<AdminCustomerDetailQuery>,
) -> Result<Json<AdminCustomerDetailDto>, ApiError> {
    let role = auth.session.admin.role_code.as_str();
    state
        .accounts
        .admin_customer_detail(role, id, q.orders_page.unwrap_or(1))
        .await
        .map(|d| Json(detail_dto(d, can_manage_customers(role))))
        .map_err(|e| account_problem(e, &format!("/api/admin/v1/customers/{id}")))
}

/// Outcome of an Admin account action.
#[derive(Debug, Serialize, ToSchema)]
pub struct AdminCustomerActionResultDto {
    /// `done`, or `reset_embargoed` when the reset link is suspended after an email change
    /// (nothing was sent).
    pub outcome: String,
    /// End of the suspension, for `reset_embargoed`.
    #[schema(format = DateTime)]
    pub reset_available_at: Option<String>,
}

/// Run an account action (customer-data permission; logged with the actor).
#[utoipa::path(
    post, path = "/api/admin/v1/customers/{id}/actions", operation_id = "postAdminCustomerAction", tag = "admin",
    params(("id" = Uuid, Path, description = "Customer id")),
    request_body = AdminCustomerActionDto,
    responses(
        (status = 200, description = "Done, or nothing sent because the reset is suspended", body = AdminCustomerActionResultDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "urn:gelyan:error:insufficient_role", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Unknown or erased customer", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Unknown action or urn:gelyan:error:customer_action_not_applicable", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_customer_action(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    AdminJson(body): AdminJson<AdminCustomerActionDto>,
) -> Result<Json<AdminCustomerActionResultDto>, ApiError> {
    let instance = format!("/api/admin/v1/customers/{id}/actions");
    let admin = &auth.session.admin;
    if !can_manage_customers(&admin.role_code) {
        return Err(ApiError::from(GelyanError::ForbiddenCode {
            code: "insufficient_role".to_owned(),
            message: "customer management requires the customer-data permission".to_owned(),
        })
        .with_instance(instance));
    }
    let action = match body.action.as_str() {
        "send_password_reset" => AdminCustomerAction::SendPasswordReset,
        "resend_verification" => AdminCustomerAction::ResendVerification,
        "deactivate" => AdminCustomerAction::Deactivate,
        "reactivate" => AdminCustomerAction::Reactivate,
        "revoke_sessions" => AdminCustomerAction::RevokeSessions,
        _ => {
            return Err(account_problem(
                gelyan_core::accounts::AccountError::field(
                    "validation_failed",
                    "action",
                    "unknown customer action",
                ),
                &instance,
            ));
        }
    };
    let actor = AdminActor {
        admin_id: admin.id,
        display_name: format!("{} {}", admin.first_name, admin.last_name)
            .trim()
            .to_owned(),
        role_code: admin.role_code.clone(),
    };
    state
        .accounts
        .admin_customer_action(&actor, id, action)
        .await
        .map(|outcome| {
            Json(match outcome {
                AdminActionOutcome::Done => AdminCustomerActionResultDto {
                    outcome: "done".to_owned(),
                    reset_available_at: None,
                },
                AdminActionOutcome::ResetEmbargoed { until } => AdminCustomerActionResultDto {
                    outcome: "reset_embargoed".to_owned(),
                    reset_available_at: Some(rfc3339(until)),
                },
            })
        })
        .map_err(|e| account_problem(e, &instance))
}
