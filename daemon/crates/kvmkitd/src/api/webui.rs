use axum::body::Body;
use axum::http::header::{ALLOW, CACHE_CONTROL, CONTENT_LENGTH, CONTENT_TYPE};
use axum::http::{HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "$OUT_DIR/webui"]
struct WebAssets;

pub async fn serve_embedded_ui(method: Method, uri: Uri) -> Response {
    let raw_path = uri.path().trim_start_matches('/');
    let requested = if raw_path.is_empty() {
        "index.html"
    } else {
        raw_path
    };

    if requested.starts_with("api/") || requested == "api" {
        return StatusCode::NOT_FOUND.into_response();
    }

    if method != Method::GET && method != Method::HEAD {
        let mut resp = StatusCode::METHOD_NOT_ALLOWED.into_response();
        resp.headers_mut()
            .insert(ALLOW, HeaderValue::from_static("GET, HEAD"));
        return resp;
    }

    let is_head = method == Method::HEAD;

    if let Some(asset) = WebAssets::get(requested) {
        return asset_response(requested, asset.data.into_owned(), is_head);
    }

    // SPA fallback for client-side routes without file extensions.
    if !requested.contains('.')
        && let Some(index) = WebAssets::get("index.html")
    {
        return asset_response("index.html", index.data.into_owned(), is_head);
    }

    StatusCode::NOT_FOUND.into_response()
}

fn asset_response(path: &str, body: Vec<u8>, is_head: bool) -> Response {
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    let cache = if path.starts_with("assets/") {
        HeaderValue::from_static("public, max-age=31536000, immutable")
    } else {
        HeaderValue::from_static("no-store")
    };
    let content_len = body.len();

    let mut resp = if is_head {
        (StatusCode::OK, Body::empty()).into_response()
    } else {
        (StatusCode::OK, body).into_response()
    };
    if let Ok(ct) = HeaderValue::from_str(mime.as_ref()) {
        resp.headers_mut().insert(CONTENT_TYPE, ct);
    }
    resp.headers_mut().insert(CACHE_CONTROL, cache);
    if is_head {
        resp.headers_mut()
            .insert(CONTENT_LENGTH, HeaderValue::from(content_len));
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn allows_get_and_head_and_preserves_head_headers_with_empty_body() {
        let get_resp = serve_embedded_ui(Method::GET, "/".parse().unwrap()).await;
        assert_eq!(get_resp.status(), StatusCode::OK);
        let get_ct = get_resp.headers().get(CONTENT_TYPE).cloned();
        let get_cc = get_resp.headers().get(CACHE_CONTROL).cloned();
        let get_body = axum::body::to_bytes(get_resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        assert!(!get_body.is_empty());

        let head_resp = serve_embedded_ui(Method::HEAD, "/".parse().unwrap()).await;
        assert_eq!(head_resp.status(), StatusCode::OK);
        assert_eq!(head_resp.headers().get(CONTENT_TYPE).cloned(), get_ct);
        assert_eq!(head_resp.headers().get(CACHE_CONTROL).cloned(), get_cc);
        assert_eq!(
            head_resp
                .headers()
                .get(CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok()),
            Some(get_body.len().to_string().as_str())
        );
        let head_body = axum::body::to_bytes(head_resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        assert!(head_body.is_empty());
    }

    #[tokio::test]
    async fn rejects_non_get_head_methods_with_405_and_allow_header() {
        for method in [Method::POST, Method::PUT, Method::DELETE, Method::PATCH] {
            let resp = serve_embedded_ui(method, "/".parse().unwrap()).await;
            assert_eq!(resp.status(), StatusCode::METHOD_NOT_ALLOWED);
            assert_eq!(
                resp.headers().get(ALLOW),
                Some(&HeaderValue::from_static("GET, HEAD"))
            );
        }

        // Unknown /api/* paths still return 404 rather than 405.
        let api_resp = serve_embedded_ui(Method::POST, "/api/unknown".parse().unwrap()).await;
        assert_eq!(api_resp.status(), StatusCode::NOT_FOUND);
    }
}
