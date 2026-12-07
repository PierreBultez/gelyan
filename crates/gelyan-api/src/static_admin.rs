//! Safe static file + SPA fallback router serving the compiled Angular v22 Admin UI
//! (`dist/admin/browser`) under `/admin` and `/admin/*` without ever touching `/api/*`
//! or allowing path traversal outside the configured directory.

use std::path::{Component, Path, PathBuf};

use axum::Router;
use axum::extract::Path as AxumPath;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use gelyan_types::GelyanError;

use crate::{ApiError, AppState};

/// Build an Axum sub-router serving compiled static Admin assets under `/admin/*`
/// with SPA fallback to `index.html`.
///
/// Security invariants:
/// - Rejects any path containing `..`, `\`, NUL bytes, or root prefixes.
/// - Canonicalizes candidate file paths and verifies `starts_with(canonical_root)`.
/// - Never serves files when `index.html` is absent (returns RFC 9457 404).
pub fn build_static_admin_router(static_dir: PathBuf) -> Router<AppState> {
    let canonical_root = std::fs::canonicalize(&static_dir).unwrap_or(static_dir);
    let root_index = canonical_root.clone();
    let root_wildcard = canonical_root;

    Router::new()
        .route("/admin", get(|| async { Redirect::permanent("/admin/") }))
        .route(
            "/admin/",
            get(move || {
                let root = root_index.clone();
                async move { serve_admin_index(&root).await }
            }),
        )
        .route(
            "/admin/{*path}",
            get(move |AxumPath(rel_path): AxumPath<String>| {
                let root = root_wildcard.clone();
                async move { serve_admin_path(&root, &rel_path).await }
            }),
        )
}

async fn serve_admin_index(root: &Path) -> Response {
    let index_path = root.join("index.html");
    match tokio::fs::read(&index_path).await {
        Ok(bytes) => {
            let mut resp = (StatusCode::OK, bytes).into_response();
            resp.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/html; charset=utf-8"),
            );
            resp.headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
            apply_security_headers(&mut resp);
            resp
        }
        Err(_) => ApiError::from(GelyanError::NotFound {
            resource: "admin bundle index.html (run `npm run build:admin`)".to_owned(),
        })
        .with_instance("/admin/")
        .into_response(),
    }
}

async fn serve_admin_path(root: &Path, rel_path: &str) -> Response {
    if rel_path.contains('\0')
        || rel_path.contains('\\')
        || rel_path.contains("..")
        || rel_path.starts_with('/')
    {
        return ApiError::from(GelyanError::ForbiddenCode {
            code: "invalid_path".to_owned(),
            message: "path traversal is forbidden".to_owned(),
        })
        .with_instance(format!("/admin/{rel_path}"))
        .into_response();
    }

    let mut clean_rel = PathBuf::new();
    for component in Path::new(rel_path).components() {
        match component {
            Component::Normal(part) => clean_rel.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return ApiError::from(GelyanError::ForbiddenCode {
                    code: "invalid_path".to_owned(),
                    message: "path traversal is forbidden".to_owned(),
                })
                .with_instance(format!("/admin/{rel_path}"))
                .into_response();
            }
        }
    }

    let candidate = root.join(&clean_rel);
    if let Ok(canon_root) = tokio::fs::canonicalize(root).await
        && let Ok(canon_file) = tokio::fs::canonicalize(&candidate).await
        && canon_file.starts_with(&canon_root)
        && let Ok(meta) = tokio::fs::metadata(&canon_file).await
        && meta.is_file()
        && let Ok(bytes) = tokio::fs::read(&canon_file).await
    {
        let mime = content_type_for_path(&canon_file);
        let cache = if rel_path.ends_with(".html") {
            "no-cache"
        } else if is_fingerprinted(&canon_file) {
            "public, max-age=31536000, immutable"
        } else {
            // Non-hashed files (favicon.ico, robots.txt, assets/…) may change between releases.
            "public, max-age=3600"
        };
        let mut resp = (StatusCode::OK, bytes).into_response();
        resp.headers_mut()
            .insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
        resp.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
        apply_security_headers(&mut resp);
        return resp;
    }

    // Missing static file with an explicit asset extension -> 404 (avoid returning HTML for missing .js/.css).
    if has_asset_extension(&clean_rel) {
        return ApiError::from(GelyanError::NotFound {
            resource: format!("admin asset /admin/{rel_path}"),
        })
        .with_instance(format!("/admin/{rel_path}"))
        .into_response();
    }

    // Client-side Angular SPA route (e.g. `/admin/orders`, `/admin/settings`, `/admin/login`).
    serve_admin_index(root).await
}

/// Hardened Content-Security-Policy for the static Angular v22 Admin SPA (`S8`):
/// - `script-src 'self'` (no inline scripts; `angular.json` disables Beasties `inlineCritical` on Admin)
/// - `style-src 'self' 'unsafe-inline'` (required for Angular component / CDK overlay dynamic styles)
/// - `frame-ancestors 'none'` + `X-Frame-Options: DENY` (anti-clickjacking)
pub const ADMIN_SPA_CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'";

/// Anti-clickjacking & hardening headers for every Admin static response: the Admin UI exposes
/// sensitive one-click actions (confirm bank transfer, cancel order, change IBAN) and must
/// never be framed by another origin.
fn apply_security_headers(resp: &mut Response) {
    let headers = resp.headers_mut();
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(ADMIN_SPA_CSP),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("same-origin"),
    );
}

/// Angular CLI emits content-hashed bundles such as `main-ABCD1234.js` / `styles-WXYZ9876.css`.
fn is_fingerprinted(path: &Path) -> bool {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .and_then(|stem| stem.rsplit_once('-'))
        .is_some_and(|(_, hash)| hash.len() >= 8 && hash.bytes().all(|b| b.is_ascii_alphanumeric()))
}

fn has_asset_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "js" | "mjs"
                    | "css"
                    | "map"
                    | "json"
                    | "svg"
                    | "png"
                    | "jpg"
                    | "jpeg"
                    | "webp"
                    | "avif"
                    | "ico"
                    | "woff"
                    | "woff2"
                    | "ttf"
                    | "txt"
            )
        })
}

fn content_type_for_path(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("html") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("map") => "application/json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("avif") => "image/avif",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_content_hashed_bundles_are_immutable() {
        assert!(is_fingerprinted(Path::new("main-ABCD1234.js")));
        assert!(is_fingerprinted(Path::new("styles-WXYZ9876.css")));
        assert!(!is_fingerprinted(Path::new("favicon.ico")));
        assert!(!is_fingerprinted(Path::new("my-logo.svg")));
    }
}
