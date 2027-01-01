//! Embedded frontend hosting (SPEC §4.2): the Svelte SPA in `web/dist`
//! is baked into the binary with rust-embed. Hashed assets get a long
//! immutable cache, `index.html` is no-cache, SPA fallback applies to
//! non-`/api` GETs only, pre-compressed `.gz` siblings are served when
//! the client accepts gzip, and a self-hosted CSP forbids any external
//! script/style/font (offline LAN use is a hard requirement).

use axum::{
    body::Body,
    http::{HeaderMap, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "../../web/dist"]
struct Assets;

pub const CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
img-src 'self' data:; font-src 'self'; connect-src 'self'; object-src 'none'; \
base-uri 'self'; frame-ancestors 'none'; form-action 'self'";

fn content_type(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "json" => "application/json",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    }
}

fn is_hashed_asset(path: &str) -> bool {
    // Vite emits assets/<name>-<hash>.<ext>; those are immutable.
    path.starts_with("assets/") && !path.ends_with(".gz")
}

fn serve(path: &str, accept_gzip: bool) -> Option<Response> {
    let gz_path = format!("{path}.gz");
    let (file, gzipped) = if accept_gzip {
        match Assets::get(&gz_path) {
            Some(f) => (f, true),
            None => (Assets::get(path)?, false),
        }
    } else {
        (Assets::get(path)?, false)
    };
    let cache = if path == "index.html" {
        "no-cache"
    } else if is_hashed_asset(path) {
        "public, max-age=31536000, immutable"
    } else {
        "public, max-age=3600"
    };
    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type(path))
        .header(header::CACHE_CONTROL, cache)
        .header("content-security-policy", CSP)
        .header(header::VARY, "Accept-Encoding");
    if gzipped {
        builder = builder.header(header::CONTENT_ENCODING, "gzip");
    }
    Some(
        builder
            .body(Body::from(file.data.into_owned()))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response()),
    )
}

/// Fallback for every non-API GET: exact asset, else the SPA shell so
/// `/simple/*` and `/advanced/*` deep links work. Unknown `/api/*`
/// paths stay JSON 404s (never the SPA shell).
pub async fn fallback(uri: Uri, headers: HeaderMap) -> Response {
    let path = uri.path().trim_start_matches('/');
    if path.starts_with("api/") {
        return (
            StatusCode::NOT_FOUND,
            axum::Json(serde_json::json!({
                "status": "error", "code": "not_found", "message": "unknown api path"
            })),
        )
            .into_response();
    }
    let accept_gzip = headers
        .get(header::ACCEPT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.split(',').any(|p| p.trim().starts_with("gzip")))
        .unwrap_or(false);
    if !path.is_empty()
        && let Some(resp) = serve(path, accept_gzip)
    {
        return resp;
    }
    // SPA shell (also `/`).
    serve("index.html", accept_gzip).unwrap_or_else(|| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "frontend bundle missing from this build",
        )
            .into_response()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_and_hashed_assets_embedded() {
        let index = Assets::get("index.html").expect("web/dist/index.html embedded");
        let html = String::from_utf8_lossy(&index.data);
        assert!(html.contains("/assets/"), "index references hashed assets");
        assert!(!html.contains("https://cdn"), "no external CDN");
        let names: Vec<String> = Assets::iter().map(|n| n.into_owned()).collect();
        assert!(
            names
                .iter()
                .any(|n| n.starts_with("assets/") && n.ends_with(".js")),
            "js asset embedded: {names:?}"
        );
        assert!(
            names.iter().any(|n| n.ends_with(".js.gz")),
            "pre-compressed gzip sibling embedded"
        );
    }

    #[test]
    fn cache_policy_split() {
        assert!(is_hashed_asset("assets/index-abc123.js"));
        assert!(!is_hashed_asset("index.html"));
        assert!(!is_hashed_asset("assets/index-abc123.js.gz"));
    }
}
