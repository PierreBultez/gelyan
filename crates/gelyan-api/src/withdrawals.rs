//! Public confirmation and authenticated withdrawal review.

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use gelyan_core::withdrawals::{self, Declaration, RequestedItem, review};
use gelyan_types::{GelyanError, ProblemDetails};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{ApiError, AppState, error::AdminJson};

#[derive(Clone, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct WithdrawalItemDto {
    #[schema(max_length = 300)]
    pub description: String,
    #[schema(minimum = 1, maximum = 9999)]
    pub qty: u32,
}

#[derive(Clone, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct WithdrawalDeclarationDto {
    #[schema(max_length = 100)]
    pub given_name: String,
    #[schema(max_length = 100)]
    pub family_name: String,
    #[schema(max_length = 2000)]
    pub submitted_order_reference: String,
    #[schema(format = Email, max_length = 254)]
    pub receipt_email: String,
    #[schema(min_items = 1, max_items = 20)]
    pub requested_items: Option<Vec<WithdrawalItemDto>>,
    #[schema(max_length = 2000)]
    pub reason: Option<String>,
}

impl From<WithdrawalDeclarationDto> for Declaration {
    fn from(dto: WithdrawalDeclarationDto) -> Self {
        Self {
            given_name: dto.given_name,
            family_name: dto.family_name,
            submitted_order_reference: dto.submitted_order_reference,
            receipt_email: dto.receipt_email,
            requested_items: dto.requested_items.map(|items| {
                items
                    .into_iter()
                    .map(|item| RequestedItem {
                        description: item.description,
                        qty: item.qty,
                    })
                    .collect()
            }),
            reason: dto.reason,
        }
    }
}

impl From<Declaration> for WithdrawalDeclarationDto {
    fn from(value: Declaration) -> Self {
        Self {
            given_name: value.given_name,
            family_name: value.family_name,
            submitted_order_reference: value.submitted_order_reference,
            receipt_email: value.receipt_email,
            requested_items: value.requested_items.map(|items| {
                items
                    .into_iter()
                    .map(|item| WithdrawalItemDto {
                        description: item.description,
                        qty: item.qty,
                    })
                    .collect()
            }),
            reason: value.reason,
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct WithdrawalReceiptDto {
    pub case_reference: Uuid,
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub confirmed_at: OffsetDateTime,
    pub confirmed_at_display: String,
    pub merchant_name: String,
    pub declaration: WithdrawalDeclarationDto,
}

impl From<withdrawals::Receipt> for WithdrawalReceiptDto {
    fn from(receipt: withdrawals::Receipt) -> Self {
        Self {
            case_reference: receipt.case_reference,
            confirmed_at: receipt.confirmed_at,
            confirmed_at_display: receipt.confirmed_at_display,
            merchant_name: receipt.merchant_name,
            declaration: receipt.declaration.into(),
        }
    }
}

#[utoipa::path(
    post,
    path = "/api/store/v1/withdrawals",
    operation_id = "submitWithdrawal",
    tag = "storefront",
    params(("Idempotency-Key" = Uuid, Header, description = "Random UUID v4 retained across identical retries")),
    request_body = WithdrawalDeclarationDto,
    responses(
        (status = 201, description = "Declaration recorded or identical replay", body = WithdrawalReceiptDto),
        (status = 400, description = "Malformed JSON", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "The key belongs to a different declaration", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 413, description = "Body exceeds the request limit", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 415, description = "Expected JSON", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Invalid field", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 429, description = "Submission rate exceeded", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 503, description = "Native intake unavailable", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_withdrawal(
    State(state): State<AppState>,
    headers: HeaderMap,
    AdminJson(body): AdminJson<WithdrawalDeclarationDto>,
) -> Result<Response, ApiError> {
    let instance = "/api/store/v1/withdrawals";
    if !state.native_withdrawal || state.withdrawal_url.is_some() {
        return Err(ApiError::from(GelyanError::ServiceUnavailable {
            message: "native withdrawal intake is unavailable".to_owned(),
        })
        .with_instance(instance));
    }
    let key = headers
        .get("idempotency-key")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| Uuid::parse_str(value).ok())
        .ok_or_else(|| {
            ApiError::from(withdrawals::invalid_field("Idempotency-Key")).with_instance(instance)
        })?;
    let receipt = withdrawals::submit(&state.db, key, body.into())
        .await
        .map_err(|error| ApiError::from(error).with_instance(instance))?;
    Ok((
        StatusCode::CREATED,
        Json(WithdrawalReceiptDto::from(receipt)),
    )
        .into_response())
}

#[derive(Serialize, ToSchema)]
pub struct WithdrawalSummaryDto {
    pub id: Uuid,
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub confirmed_at: OffsetDateTime,
    pub status: String,
    pub order_id: Option<Uuid>,
    pub order_number: Option<String>,
    #[schema(format = Date)]
    pub deadline: Option<String>,
    pub review_flags: Vec<String>,
    pub receipt_status: Option<String>,
    pub receipt_transport: Option<String>,
    /// Same values as the `state` of a message in the e-mail queue.
    pub receipt_state: Option<String>,
    pub receipt_needs_attention: bool,
    /// Sent through a KulaMail test space, which only simulates deliveries.
    pub receipt_simulated: bool,
    /// A first attempt failed and another one is planned automatically.
    pub receipt_retrying: bool,
}

impl From<review::Summary> for WithdrawalSummaryDto {
    fn from(domain: review::Summary) -> Self {
        Self {
            id: domain.id,
            confirmed_at: domain.confirmed_at,
            status: domain.status,
            order_id: domain.order_id,
            order_number: domain.order_number,
            deadline: domain.deadline.map(|date| date.to_string()),
            review_flags: domain.review_flags,
            receipt_status: domain.receipt_status,
            receipt_transport: domain.receipt_transport,
            receipt_state: domain.receipt_state,
            receipt_needs_attention: domain.receipt_needs_attention,
            receipt_simulated: domain.receipt_simulated,
            receipt_retrying: domain.receipt_retrying,
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct WithdrawalOrderLineDto {
    pub id: Uuid,
    pub product_name: String,
    pub ordered_qty: String,
    pub exclusion_reason: Option<String>,
}

impl From<review::OrderLine> for WithdrawalOrderLineDto {
    fn from(domain: review::OrderLine) -> Self {
        Self {
            id: domain.id,
            product_name: domain.product_name,
            ordered_qty: domain.ordered_qty,
            exclusion_reason: domain.exclusion_reason,
        }
    }
}

#[derive(Deserialize, Serialize, ToSchema)]
pub struct WithdrawalLineDecisionDto {
    pub order_item_id: Uuid,
    pub accepted_qty: i32,
    pub rejected_qty: i32,
    pub reason: String,
}

impl From<review::LineDecision> for WithdrawalLineDecisionDto {
    fn from(domain: review::LineDecision) -> Self {
        Self {
            order_item_id: domain.order_item_id,
            accepted_qty: domain.accepted_qty,
            rejected_qty: domain.rejected_qty,
            reason: domain.reason,
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct WithdrawalActionDto {
    pub actor_name: String,
    pub kind: String,
    pub reason: String,
    pub evidence: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub recorded_at: OffsetDateTime,
}

impl From<review::Action> for WithdrawalActionDto {
    fn from(domain: review::Action) -> Self {
        Self {
            actor_name: domain.actor_name,
            kind: domain.kind,
            reason: domain.reason,
            evidence: domain.evidence,
            recorded_at: domain.recorded_at,
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct WithdrawalMailEventDto {
    pub attempt: i32,
    pub status: String,
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub recorded_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(value_type = Option<String>, format = DateTime)]
    pub accepted_at: Option<OffsetDateTime>,
    /// Provider time of a remote outcome.
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(value_type = Option<String>, format = DateTime)]
    pub occurred_at: Option<OffsetDateTime>,
    pub failure_code: Option<String>,
}

/// The receipt reached the customer by another durable channel.
#[derive(Serialize, ToSchema)]
pub struct WithdrawalHandoffDto {
    pub actor_name: String,
    /// `email` | `post` | `in_person` | `other`.
    pub channel: String,
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub handed_at: OffsetDateTime,
    pub evidence: String,
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub recorded_at: OffsetDateTime,
}

impl From<review::Handoff> for WithdrawalHandoffDto {
    fn from(domain: review::Handoff) -> Self {
        Self {
            actor_name: domain.actor_name,
            channel: domain.channel,
            handed_at: domain.handed_at,
            evidence: domain.evidence,
            recorded_at: domain.recorded_at,
        }
    }
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct WithdrawalHandoffRequest {
    /// `email` | `post` | `in_person` | `other`.
    pub channel: String,
    /// Actual date and time of the handoff, between the filing and now.
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub handed_at: OffsetDateTime,
    pub evidence: String,
}

impl From<review::MailEvent> for WithdrawalMailEventDto {
    fn from(domain: review::MailEvent) -> Self {
        Self {
            attempt: domain.attempt,
            status: domain.status,
            recorded_at: domain.recorded_at,
            accepted_at: domain.accepted_at,
            occurred_at: domain.occurred_at,
            failure_code: domain.failure_code,
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct WithdrawalCreditDto {
    pub id: Uuid,
    pub number: String,
    pub refund_id: Option<Uuid>,
    pub refund_mode: Option<String>,
    pub refund_status: Option<String>,
}

impl From<review::Credit> for WithdrawalCreditDto {
    fn from(domain: review::Credit) -> Self {
        Self {
            id: domain.id,
            number: domain.number,
            refund_id: domain.refund_id,
            refund_mode: domain.refund_mode,
            refund_status: domain.refund_status,
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct WithdrawalDetailDto {
    pub summary: WithdrawalSummaryDto,
    pub receipt: WithdrawalReceiptDto,
    pub revision: i32,
    pub order_lines: Vec<WithdrawalOrderLineDto>,
    pub decisions: Vec<WithdrawalLineDecisionDto>,
    pub actions: Vec<WithdrawalActionDto>,
    pub credits: Vec<WithdrawalCreditDto>,
    pub email_id: Option<Uuid>,
    pub email_history: Vec<WithdrawalMailEventDto>,
    pub handoffs: Vec<WithdrawalHandoffDto>,
    /// Original text of the receipt frozen at the filing.
    pub receipt_text: String,
    pub invoice_required: bool,
}

impl From<review::Detail> for WithdrawalDetailDto {
    fn from(domain: review::Detail) -> Self {
        Self {
            summary: domain.summary.into(),
            receipt: domain.receipt.into(),
            revision: domain.revision,
            order_lines: domain.order_lines.into_iter().map(Into::into).collect(),
            decisions: domain.decisions.into_iter().map(Into::into).collect(),
            actions: domain.actions.into_iter().map(Into::into).collect(),
            credits: domain.credits.into_iter().map(Into::into).collect(),
            email_id: domain.email_id,
            email_history: domain.email_history.into_iter().map(Into::into).collect(),
            handoffs: domain.handoffs.into_iter().map(Into::into).collect(),
            receipt_text: domain.receipt_text,
            invoice_required: domain.invoice_required,
        }
    }
}

use crate::{
    error::{AdminPath, AdminQuery},
    security::AuthenticatedAdmin,
};

/// P0 Admin roles are global. The default sales channel scopes ordinary Admin users;
/// the deployment owner (super_admin) may handle cases across all channels.
pub(crate) async fn admin_channel(
    state: &AppState,
    auth: &AuthenticatedAdmin,
    write: bool,
) -> Result<Option<Uuid>, ApiError> {
    match auth.session.admin.role_code.as_str() {
        "super_admin" => Ok(None),
        "admin" => Ok(Some(review::default_channel(&state.db).await?)),
        "operator" if !write => Ok(Some(review::default_channel(&state.db).await?)),
        _ => Err(GelyanError::ForbiddenCode {
            code: "insufficient_role".to_owned(),
            message: "withdrawal cases require an authorised case handler".to_owned(),
        }
        .into()),
    }
}

#[derive(Deserialize, utoipa::IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct WithdrawalQuery {
    pub status: Option<String>,
    pub unmatched: Option<bool>,
    pub due_soon: Option<bool>,
    pub receipt_failed: Option<bool>,
    pub order_id: Option<Uuid>,
    pub offset: Option<i64>,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct WithdrawalMatchRequest {
    pub revision: i32,
    pub reason: String,
    /// Omit the number to record a follow-up attempt without linking an order.
    pub order_number: Option<String>,
    /// Corroboration beyond the order number, or details of the follow-up attempt.
    pub evidence: String,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct WithdrawalDecisionRequest {
    pub revision: i32,
    pub reason: String,
    pub lines: Vec<WithdrawalLineDecisionDto>,
    /// Instructions to provide further information when closing an unmatched case.
    pub further_information: Option<String>,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct WithdrawalCompleteRequest {
    pub revision: i32,
    pub reason: String,
    /// Record receipt, evidence of dispatch, or why no physical return is due.
    pub return_evidence: String,
}

#[utoipa::path(
    get, path = "/api/admin/v1/withdrawals", operation_id = "listAdminWithdrawals", tag = "admin",
    params(WithdrawalQuery),
    responses(
        (status = 200, description = "Scoped review queue without customer contact details", body = [WithdrawalSummaryDto]),
        (status = 401, description = "Authentication required", body = ProblemDetails),
        (status = 403, description = "Access denied", body = ProblemDetails),
        (status = 422, description = "Invalid filter", body = ProblemDetails),
    )
)]
pub async fn list_withdrawals(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminQuery(query): AdminQuery<WithdrawalQuery>,
) -> Result<Json<Vec<WithdrawalSummaryDto>>, ApiError> {
    let channel_id = admin_channel(&state, &auth, false).await?;
    let filter = review::Filter {
        channel_id,
        status: query.status,
        unmatched: query.unmatched.unwrap_or_default(),
        due_soon: query.due_soon.unwrap_or_default(),
        receipt_failed: query.receipt_failed.unwrap_or_default(),
        order_id: query.order_id,
        offset: query.offset.unwrap_or_default(),
    };
    Ok(Json(
        review::list(&state.db, &filter)
            .await?
            .into_iter()
            .map(Into::into)
            .collect(),
    ))
}

#[utoipa::path(
    get, path = "/api/admin/v1/withdrawals/{id}", operation_id = "getAdminWithdrawal", tag = "admin",
    params(("id" = Uuid, Path)),
    responses(
        (status = 200, description = "Private case file", body = WithdrawalDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails),
        (status = 403, description = "Case handler permission required", body = ProblemDetails),
        (status = 404, description = "Case unavailable", body = ProblemDetails),
    )
)]
pub async fn get_withdrawal(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
) -> Result<Json<WithdrawalDetailDto>, ApiError> {
    let channel = admin_channel(&state, &auth, true).await?;
    Ok(Json(review::detail(&state.db, id, channel).await?.into()))
}

async fn command(
    state: &AppState,
    auth: &AuthenticatedAdmin,
    id: Uuid,
    revision: i32,
    reason: String,
) -> Result<review::Command, ApiError> {
    Ok(review::Command {
        id,
        actor_id: auth.session.admin.id,
        channel: admin_channel(state, auth, true).await?,
        revision,
        reason,
    })
}

#[utoipa::path(
    post, path = "/api/admin/v1/withdrawals/{id}/match", operation_id = "matchAdminWithdrawal", tag = "admin",
    params(("id" = Uuid, Path)), request_body = WithdrawalMatchRequest,
    responses(
        (status = 204, description = "Match or follow-up recorded"),
        (status = 403, description = "Case handler permission required", body = ProblemDetails),
        (status = 404, description = "Case unavailable", body = ProblemDetails),
        (status = 409, description = "Case changed or cannot be matched", body = ProblemDetails),
        (status = 422, description = "Invalid evidence", body = ProblemDetails),
    )
)]
pub async fn match_withdrawal(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    AdminJson(body): AdminJson<WithdrawalMatchRequest>,
) -> Result<StatusCode, ApiError> {
    let command = command(&state, &auth, id, body.revision, body.reason).await?;
    review::match_order(
        &state.db,
        command,
        body.order_number.as_deref(),
        &body.evidence,
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post, path = "/api/admin/v1/withdrawals/{id}/decision", operation_id = "decideAdminWithdrawal", tag = "admin",
    params(("id" = Uuid, Path)), request_body = WithdrawalDecisionRequest,
    responses(
        (status = 204, description = "Decision recorded"),
        (status = 403, description = "Case handler permission required", body = ProblemDetails),
        (status = 404, description = "Case unavailable", body = ProblemDetails),
        (status = 409, description = "Case changed or decision is unavailable", body = ProblemDetails),
        (status = 422, description = "Invalid decision", body = ProblemDetails),
    )
)]
pub async fn decide_withdrawal(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    AdminJson(body): AdminJson<WithdrawalDecisionRequest>,
) -> Result<StatusCode, ApiError> {
    let command = command(&state, &auth, id, body.revision, body.reason).await?;
    let lines = body
        .lines
        .into_iter()
        .map(|line| review::LineDecision {
            order_item_id: line.order_item_id,
            accepted_qty: line.accepted_qty,
            rejected_qty: line.rejected_qty,
            reason: line.reason,
        })
        .collect();
    review::decide(
        &state.db,
        command,
        lines,
        body.further_information.as_deref(),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post, path = "/api/admin/v1/withdrawals/{id}/complete", operation_id = "completeAdminWithdrawal", tag = "admin",
    params(("id" = Uuid, Path)), request_body = WithdrawalCompleteRequest,
    responses(
        (status = 204, description = "Case completed"),
        (status = 403, description = "Case handler permission required", body = ProblemDetails),
        (status = 404, description = "Case unavailable", body = ProblemDetails),
        (status = 409, description = "Case changed or return and financial outcome are incomplete", body = ProblemDetails),
        (status = 422, description = "Invalid evidence", body = ProblemDetails),
    )
)]
pub async fn complete_withdrawal(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    AdminJson(body): AdminJson<WithdrawalCompleteRequest>,
) -> Result<StatusCode, ApiError> {
    let command = command(&state, &auth, id, body.revision, body.reason).await?;
    review::complete(&state.db, command, &body.return_evidence).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post, path = "/api/admin/v1/withdrawals/{id}/receipt-handoffs", operation_id = "recordAdminWithdrawalHandoff", tag = "admin",
    params(("id" = Uuid, Path)), request_body = WithdrawalHandoffRequest,
    responses(
        (status = 204, description = "Alternative handoff recorded; the filing time is unchanged"),
        (status = 403, description = "Case handler permission required", body = ProblemDetails),
        (status = 404, description = "Case unavailable", body = ProblemDetails),
        (status = 422, description = "Invalid channel, date or evidence", body = ProblemDetails),
    )
)]
pub async fn record_receipt_handoff(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    AdminJson(body): AdminJson<WithdrawalHandoffRequest>,
) -> Result<StatusCode, ApiError> {
    let channel = admin_channel(&state, &auth, true).await?;
    review::record_handoff(
        &state.db,
        id,
        channel,
        auth.session.admin.id,
        &body.channel,
        body.handed_at,
        &body.evidence,
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}
