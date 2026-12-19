//! Storefront files served through the API for the SSR server: `robots.txt` and sitemap files
//! (`docs/specs/legal-cms-sitemap-and-contact.md §3`).

use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use gelyan_core::cms::load_cms_settings_for_store;
use gelyan_core::robots::render_robots_txt;
use gelyan_core::sitemap::{is_valid_sitemap_file_name, store_for_host};
use gelyan_types::GelyanError;
use serde::Deserialize;
use tokio::io::AsyncReadExt;
use tokio_stream::wrappers::ReceiverStream;
use utoipa::IntoParams;

use crate::{ApiError, AppState};

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct HostQuery {
    /// Public host of the request (`host[:port]`), matched against `stores.base_url`.
    pub host: Option<String>,
}

fn host_of(query: &HostQuery, headers: &HeaderMap) -> String {
    query
        .host
        .as_deref()
        .or_else(|| headers.get(header::HOST).and_then(|v| v.to_str().ok()))
        .unwrap_or("")
        .trim()
        .to_owned()
}

async fn target_store(
    state: &AppState,
    host: &str,
    instance: &str,
) -> Result<Option<gelyan_core::sitemap::StorefrontHostStore>, ApiError> {
    store_for_host(&state.db, host)
        .await
        .map_err(|err| ApiError::from(err).with_instance(instance))
}

fn not_found(instance: &str) -> ApiError {
    ApiError::from(GelyanError::NotFound {
        resource: "storefront file".to_owned(),
    })
    .with_instance(instance)
}

fn text_response(body: String, content_type: &'static str, cache: &'static str) -> Response {
    let mut response = (StatusCode::OK, body).into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    response
}

/// `robots.txt` for the store matching the request host.
#[utoipa::path(
    get,
    path = "/api/store/v1/storefront/robots.txt",
    operation_id = "getStorefrontRobots",
    tag = "storefront",
    params(HostQuery),
    responses(
        (status = 200, description = "robots.txt of the store matching the host", body = String),
        (status = 404, description = "Unknown host or store", body = gelyan_types::ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_robots_txt(
    State(state): State<AppState>,
    Query(query): Query<HostQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let instance = "/api/store/v1/storefront/robots.txt";
    let host = host_of(&query, &headers);
    let Some(store) = target_store(&state, &host, instance).await? else {
        return Err(not_found(instance));
    };
    if state.demo_mode {
        return Ok(text_response(
            render_robots_txt(&store.base_url, &[], true),
            "text/plain; charset=utf-8",
            "public, max-age=300",
        ));
    }
    let settings = load_cms_settings_for_store(&state.db, store.store_id)
        .await
        .map_err(|err| ApiError::from(err).with_instance(instance))?;
    Ok(text_response(
        render_robots_txt(&store.base_url, &settings.robots_extra_lines, false),
        "text/plain; charset=utf-8",
        "public, max-age=600",
    ))
}

async fn sitemap_file(
    state: &AppState,
    host: &str,
    file_name: &str,
    method: &Method,
    instance: &str,
) -> Result<Response, ApiError> {
    let Some(store) = target_store(state, host, instance).await? else {
        return Err(not_found(instance));
    };
    if state.demo_mode {
        return Err(not_found(instance));
    }
    let storage = state
        .registry
        .media_storage()
        .ok_or_else(|| not_found(instance))?;
    let key = format!("sitemaps/{}/{}", store.store_code, file_name);
    let body = if method == Method::HEAD {
        let size = storage
            .metadata(&key)
            .await
            .map_err(|err| ApiError::from(err).with_instance(instance))?
            .ok_or_else(|| not_found(instance))?;
        let mut response = StatusCode::OK.into_response();
        let headers = response.headers_mut();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/xml; charset=utf-8"),
        );
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=900"),
        );
        let size = HeaderValue::from_str(&size.to_string()).map_err(|err| {
            ApiError::from(GelyanError::Internal {
                message: format!("sitemap size header: {err}"),
            })
            .with_instance(instance)
        })?;
        headers.insert(header::CONTENT_LENGTH, size);
        return Ok(response);
    } else {
        let reader = storage
            .open(&key)
            .await
            .map_err(|err| ApiError::from(err).with_instance(instance))?
            .ok_or_else(|| not_found(instance))?;
        let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(4);
        tokio::spawn(async move {
            let mut reader = reader;
            let mut buffer = vec![0_u8; 64 * 1024];
            loop {
                match reader.read(&mut buffer).await {
                    Ok(0) => break,
                    Ok(n) => {
                        if tx
                            .send(Ok(Bytes::copy_from_slice(&buffer[..n])))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(err) => {
                        let _ = tx.send(Err(err)).await;
                        break;
                    }
                }
            }
        });
        Body::from_stream(ReceiverStream::new(rx))
    };
    let mut response = Response::new(body);
    *response.status_mut() = StatusCode::OK;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/xml; charset=utf-8"),
    );
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=900"),
    );
    Ok(response)
}

/// Sitemap index (`/sitemap.xml`) for the store matching the request host. Unavailable in demo.
#[utoipa::path(
    get,
    path = "/api/store/v1/storefront/sitemap-index",
    operation_id = "getStorefrontSitemapIndex",
    tag = "storefront",
    params(HostQuery),
    responses(
        (status = 200, description = "Sitemap index of the store matching the host", body = String),
        (status = 404, description = "Unknown host, demo store or missing sitemap", body = gelyan_types::ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_sitemap_index(
    State(state): State<AppState>,
    method: Method,
    Query(query): Query<HostQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let instance = "/api/store/v1/storefront/sitemap-index";
    let host = host_of(&query, &headers);
    sitemap_file(&state, &host, "sitemap.xml", &method, instance).await
}

/// Child sitemap (`/sitemaps/<file>`) for the store matching the request host. The file name is
/// checked against the closed list generated by the job; no path can escape the store folder.
#[utoipa::path(
    get,
    path = "/api/store/v1/storefront/sitemaps/{file}",
    operation_id = "getStorefrontSitemap",
    tag = "storefront",
    params(("file" = String, Path, description = "Generated sitemap file name"), HostQuery),
    responses(
        (status = 200, description = "Child sitemap of the store matching the host", body = String),
        (status = 404, description = "Unknown host, demo store, invalid or missing file", body = gelyan_types::ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_sitemap_child(
    State(state): State<AppState>,
    method: Method,
    Path(file): Path<String>,
    Query(query): Query<HostQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let instance = "/api/store/v1/storefront/sitemaps";
    if !is_valid_sitemap_file_name(&file) {
        return Err(not_found(instance));
    }
    let host = host_of(&query, &headers);
    sitemap_file(&state, &host, &file, &method, instance).await
}
