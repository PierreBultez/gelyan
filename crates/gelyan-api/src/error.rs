use axum::http::{HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use gelyan_types::{GelyanError, ProblemDetails};

/// Axum HTTP error wrapper rendering every failure as RFC 9457 `application/problem+json`
/// with neutral URN `urn:gelyan:error:<code>`.
#[derive(Debug)]
pub struct ApiError {
    problem: Box<ProblemDetails>,
}

impl ApiError {
    #[must_use]
    pub fn from_problem(problem: ProblemDetails) -> Self {
        Self {
            problem: Box::new(problem),
        }
    }

    #[must_use]
    pub fn with_instance(mut self, instance: impl Into<String>) -> Self {
        self.problem = Box::new((*self.problem).with_instance(instance));
        self
    }

    #[must_use]
    pub fn problem(&self) -> &ProblemDetails {
        &self.problem
    }
}

impl From<GelyanError> for ApiError {
    fn from(err: GelyanError) -> Self {
        match &err {
            GelyanError::Internal { message } => {
                tracing::error!(error = %message, "internal server error");
            }
            GelyanError::ServiceUnavailable { message } => {
                tracing::warn!(error = %message, "service unavailable");
            }
            GelyanError::ServiceUnavailableCode { code, .. } => {
                tracing::warn!(code = %code, "service unavailable");
            }
            GelyanError::PaymentInitiationRetryable { code, message, .. } => {
                tracing::warn!(code = %code, error = %message, "retryable payment initiation error");
            }
            _ => {}
        }
        Self {
            problem: Box::new(err.to_problem_details()),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status =
            StatusCode::from_u16(self.problem.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let body = serde_json::to_string(self.problem.as_ref()).unwrap_or_else(|_| {
            r#"{"type":"urn:gelyan:error:internal_error","title":"Internal Server Error","status":500}"#
                .to_owned()
        });

        let mut response = (status, body).into_response();
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static(ProblemDetails::CONTENT_TYPE),
        );
        if status == StatusCode::TOO_MANY_REQUESTS
            && let Some(secs) = self
                .problem
                .extensions
                .get("retry_after_seconds")
                .and_then(serde_json::Value::as_u64)
            && let Ok(val) = HeaderValue::from_str(&secs.to_string())
        {
            response.headers_mut().insert(header::RETRY_AFTER, val);
        }
        response
    }
}

/// Fallback handler returning RFC 9457 `404 Not Found` for unknown paths.
pub async fn not_found_fallback(uri: Uri) -> ApiError {
    ApiError::from(GelyanError::NotFound {
        resource: format!("route {}", uri.path()),
    })
    .with_instance(uri.path().to_owned())
}

/// Admin inputs report Axum extraction failures in the same format as domain validation errors.
pub struct AdminQuery<T>(pub T);
pub struct AdminPath<T>(pub T);
pub struct AdminJson<T>(pub T);

fn admin_input_error(status: StatusCode, instance: &str, code: &str, detail: &str) -> ApiError {
    ApiError::from_problem(
        ProblemDetails::new(
            code,
            status.canonical_reason().unwrap_or("Invalid request"),
            status.as_u16(),
        )
        .with_detail(detail),
    )
    .with_instance(instance)
}

impl<T, S> axum::extract::FromRequestParts<S> for AdminQuery<T>
where
    T: serde::de::DeserializeOwned + Send,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &S,
    ) -> Result<Self, Self::Rejection> {
        axum::extract::Query::from_request_parts(parts, state)
            .await
            .map(|axum::extract::Query(value)| Self(value))
            .map_err(|err| {
                admin_input_error(
                    err.status(),
                    parts.uri.path(),
                    "invalid_query",
                    "invalid query parameters",
                )
            })
    }
}

impl<T, S> axum::extract::FromRequestParts<S> for AdminPath<T>
where
    T: serde::de::DeserializeOwned + Send,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &S,
    ) -> Result<Self, Self::Rejection> {
        axum::extract::Path::from_request_parts(parts, state)
            .await
            .map(|axum::extract::Path(value)| Self(value))
            .map_err(|err| {
                admin_input_error(
                    err.status(),
                    parts.uri.path(),
                    "invalid_path",
                    "invalid path parameters",
                )
            })
    }
}

impl<T, S> axum::extract::FromRequest<S> for AdminJson<T>
where
    T: serde::de::DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request(
        request: axum::extract::Request,
        state: &S,
    ) -> Result<Self, Self::Rejection> {
        let path = request.uri().path().to_owned();
        axum::Json::from_request(request, state)
            .await
            .map(|axum::Json(value)| Self(value))
            .map_err(|err| {
                admin_input_error(
                    err.status(),
                    &path,
                    "invalid_body",
                    "expected a JSON body matching the request schema",
                )
            })
    }
}

pub struct AdminMultipart(pub axum::extract::Multipart);

impl<S: Send + Sync> axum::extract::FromRequest<S> for AdminMultipart {
    type Rejection = ApiError;

    async fn from_request(
        request: axum::extract::Request,
        state: &S,
    ) -> Result<Self, Self::Rejection> {
        let path = request.uri().path().to_owned();
        axum::extract::Multipart::from_request(request, state)
            .await
            .map(Self)
            .map_err(|error| {
                tracing::debug!(%error, "invalid Admin multipart request");
                admin_input_error(
                    error.status(),
                    &path,
                    "invalid_multipart",
                    "expected multipart/form-data with a file",
                )
            })
    }
}

pub(crate) fn admin_multipart_error(
    error: axum::extract::multipart::MultipartError,
    instance: &str,
) -> ApiError {
    tracing::debug!(%error, "failed to read Admin multipart request");
    admin_input_error(
        error.status(),
        instance,
        "invalid_multipart",
        "invalid multipart file payload",
    )
}

#[cfg(test)]
mod tests {
    use axum::body::to_bytes;
    use axum::http::header;

    use super::*;

    #[tokio::test]
    async fn api_error_renders_rfc9457_problem_json() {
        let err = ApiError::from(GelyanError::Conflict {
            code: "price_changed".to_owned(),
            message: "Grand total changed".to_owned(),
        })
        .with_instance("/api/store/v1/checkout");

        let response = err.into_response();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            ProblemDetails::CONTENT_TYPE
        );

        let bytes = to_bytes(response.into_body(), 16 * 1024).await.unwrap();
        let problem: ProblemDetails = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(problem.problem_type, "urn:gelyan:error:price_changed");
        assert_eq!(problem.status, 409);
        assert_eq!(problem.instance.as_deref(), Some("/api/store/v1/checkout"));
    }

    #[tokio::test]
    async fn api_error_masks_internal_and_service_unavailable_details() {
        let err = ApiError::from(GelyanError::ServiceUnavailable {
            message: "postgres://gelyan_app@10.0.0.5:5432/gelyan failed".to_owned(),
        })
        .with_instance("/health");

        let response = err.into_response();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let bytes = to_bytes(response.into_body(), 16 * 1024).await.unwrap();
        let body_str = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(!body_str.contains("gelyan_app"));
        assert!(!body_str.contains("10.0.0.5"));
        assert!(body_str.contains("urn:gelyan:error:service_unavailable"));
    }
}
