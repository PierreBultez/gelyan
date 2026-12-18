//! Public contact form endpoints (`docs/specs/legal-cms-sitemap-and-contact.md §4`).

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use gelyan_core::contact::{
    CONTACT_MIN_FILL_SECONDS, ContactMessageInput, ContactSubject, create_contact_message,
    hashed_counter_key, validate_contact_message,
};
use gelyan_types::{GelyanError, ProblemDetails};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use crate::error::AdminJson;
use crate::security::{OptionalPeerAddr, client_ip_from_request};
use crate::{ApiError, AppState};

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ContactStoreQuery {
    /// Optional store code (defaults to the active default store).
    pub store: Option<String>,
}

/// Signed duration token served when the contact form is displayed.
#[derive(Debug, Serialize, ToSchema)]
pub struct ContactFormTokenDto {
    /// Server-signed token proving when the form was served (never an editable timestamp).
    pub token: String,
    /// Minimum fill time in seconds before the server accepts the submission.
    pub min_fill_seconds: i64,
}

async fn resolve_store_id(state: &AppState, store_code: Option<&str>) -> Result<Uuid, ApiError> {
    let store_id: Option<Uuid> = sqlx::query_scalar(
        "SELECT s.id FROM stores s JOIN channels c ON c.id = s.channel_id
         WHERE s.is_active AND c.is_active
           AND ($1::text IS NULL OR s.code = $1)
         ORDER BY s.is_default DESC, s.code ASC LIMIT 1",
    )
    .bind(store_code.map(str::trim).filter(|v| !v.is_empty()))
    .fetch_optional(&state.db)
    .await
    .map_err(|err| {
        ApiError::from(GelyanError::Internal {
            message: format!("store lookup failed: {err}"),
        })
        .with_instance("/api/store/v1/contact-form-token")
    })?;
    store_id.ok_or_else(|| {
        ApiError::from(GelyanError::NotFound {
            resource: "store".to_owned(),
        })
        .with_instance("/api/store/v1/contact-form-token")
    })
}

/// Issue a signed minimum-fill token for the contact form. Never cached.
#[utoipa::path(
    get,
    path = "/api/store/v1/contact-form-token",
    operation_id = "getContactFormToken",
    tag = "storefront",
    params(ContactStoreQuery),
    responses(
        (status = 200, description = "Signed form token and minimum fill delay (never cached)", body = ContactFormTokenDto),
        (status = 404, description = "Store not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_contact_form_token(
    State(state): State<AppState>,
    Query(query): Query<ContactStoreQuery>,
) -> Result<Response, ApiError> {
    let store_id = resolve_store_id(&state, query.store.as_deref()).await?;
    let token = state
        .contact_token_key
        .issue(store_id, OffsetDateTime::now_utc());
    let mut response = (
        StatusCode::OK,
        Json(ContactFormTokenDto {
            token,
            min_fill_seconds: CONTACT_MIN_FILL_SECONDS,
        }),
    )
        .into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    Ok(response)
}

/// Submitted contact form.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ContactMessageRequestDto {
    pub name: String,
    pub email: String,
    /// `order`, `product`, `return_withdrawal` or `other`.
    pub subject: String,
    #[serde(default)]
    pub order_reference: Option<String>,
    pub message: String,
    /// Honeypot field: real visitors leave it empty.
    #[serde(default)]
    pub website: Option<String>,
    /// Optional store code matching the token; defaults to the active default store.
    #[serde(default)]
    pub store: Option<String>,
    /// Signed token returned by `GET /contact-form-token`.
    #[serde(default)]
    pub form_token: Option<String>,
}

/// Accepted contact submission (same response for a stored message and a silently discarded
/// honeypot hit).
#[derive(Debug, Serialize, ToSchema)]
pub struct ContactMessageAcceptedDto {
    pub accepted: bool,
}

fn validation(code: &str, field: &str, message: &str) -> ApiError {
    let mut fields = std::collections::BTreeMap::new();
    fields.insert(field.to_owned(), vec![message.to_owned()]);
    ApiError::from(GelyanError::Validation {
        code: code.to_owned(),
        message: message.to_owned(),
        fields,
    })
    .with_instance("/api/store/v1/contact-messages")
}

/// Store one contact message and enqueue the merchant email intent in the same transaction.
///
/// A honeypot submission is silently accepted (`202`) and stores nothing. The minimum fill time
/// is proven by the signed token, never by a client timestamp. Counters are keyed by one-way
/// hashes of the IP and address, never by the clear value.
#[utoipa::path(
    post,
    path = "/api/store/v1/contact-messages",
    operation_id = "createContactMessage",
    tag = "storefront",
    request_body = ContactMessageRequestDto,
    responses(
        (status = 202, description = "Message received (or silently discarded when the honeypot is filled)", body = ContactMessageAcceptedDto),
        (status = 403, description = "Origin not allowed (csrf)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "The merchant has no valid contact address (merchant_contact_email_unavailable)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Invalid message, token or fill time", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 429, description = "Too many messages (per IP or per email address)", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_contact_message(
    State(state): State<AppState>,
    OptionalPeerAddr(peer_addr): OptionalPeerAddr,
    headers: HeaderMap,
    AdminJson(body): AdminJson<ContactMessageRequestDto>,
) -> Result<Response, ApiError> {
    // Honeypot first: bots get the same 202 and nothing is stored or counted.
    if body
        .website
        .as_deref()
        .is_some_and(|value| !value.trim().is_empty())
    {
        return Ok((
            StatusCode::ACCEPTED,
            Json(ContactMessageAcceptedDto { accepted: true }),
        )
            .into_response());
    }
    let store_id = resolve_store_id(&state, body.store.as_deref()).await?;
    let subject = ContactSubject::parse(&body.subject).ok_or_else(|| {
        validation(
            "invalid_contact_message",
            "subject",
            "le sujet n’est pas proposé",
        )
    })?;
    let input = ContactMessageInput {
        name: body.name,
        email: body.email,
        subject,
        order_reference: body.order_reference,
        message: body.message,
    };
    let validated = validate_contact_message(&input)
        .map_err(|err| ApiError::from(err).with_instance("/api/store/v1/contact-messages"))?;
    let Some(token) = body.form_token.as_deref().filter(|t| !t.trim().is_empty()) else {
        return Err(validation(
            "invalid_contact_form_token",
            "form_token",
            "le jeton du formulaire est manquant",
        ));
    };
    let age = state
        .contact_token_key
        .age_seconds(token, store_id, OffsetDateTime::now_utc())
        .ok_or_else(|| {
            validation(
                "invalid_contact_form_token",
                "form_token",
                "le jeton du formulaire est invalide ou expiré",
            )
        })?;
    if age < CONTACT_MIN_FILL_SECONDS {
        return Err(validation(
            "contact_form_too_fast",
            "form_token",
            "le formulaire a été envoyé trop rapidement",
        ));
    }
    let ip = client_ip_from_request(peer_addr, &headers, &state.trusted_proxies)
        .map(|ip| ip.to_string())
        .unwrap_or_else(|| "unknown".to_owned());
    let ip_key = hashed_counter_key(&state.contact_rate_secret, &ip);
    let email_key = hashed_counter_key(&state.contact_rate_secret, &validated.email);
    if let Err(retry) = state.contact_ip_limiter.check(ip_key) {
        return Err(ApiError::from(GelyanError::TooManyRequests {
            code: "too_many_requests".to_owned(),
            message: "trop de messages envoyés ; réessayez plus tard".to_owned(),
            retry_after_secs: Some(retry),
        })
        .with_instance("/api/store/v1/contact-messages"));
    }
    if let Err(retry) = state.contact_email_limiter.check(email_key) {
        return Err(ApiError::from(GelyanError::TooManyRequests {
            code: "too_many_requests".to_owned(),
            message: "trop de messages envoyés ; réessayez plus tard".to_owned(),
            retry_after_secs: Some(retry),
        })
        .with_instance("/api/store/v1/contact-messages"));
    }
    create_contact_message(&state.db, store_id, &validated, OffsetDateTime::now_utc())
        .await
        .map_err(|err| ApiError::from(err).with_instance("/api/store/v1/contact-messages"))?;
    let mut response = (
        StatusCode::ACCEPTED,
        Json(ContactMessageAcceptedDto { accepted: true }),
    )
        .into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    Ok(response)
}
