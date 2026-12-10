use axum::extract::{Path, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::Json;
use tokio::fs;

use crate::pxls::render_pxls_overlay;
use crate::store::{load_template_meta, record_template_open, safe_filename, sanitize_slug, AppState};

use super::helpers::{absolutize_document, base_url, client_ip, json_error};

const INDEX_HTML: &str = include_str!("../web/index.html");
const APP_CSS: &str = include_str!("../web/app.css");
const APP_JS: &str = include_str!("../web/app.js");

pub async fn index() -> impl IntoResponse {
    (
        [
            (CONTENT_TYPE, "text/html; charset=utf-8"),
            (CACHE_CONTROL, "no-store"),
        ],
        Html(INDEX_HTML),
    )
}

pub async fn app_css() -> impl IntoResponse {
    (
        [
            (CONTENT_TYPE, "text/css; charset=utf-8"),
            (CACHE_CONTROL, "no-store"),
        ],
        APP_CSS,
    )
}

pub async fn app_js() -> impl IntoResponse {
    (
        [
            (CONTENT_TYPE, "application/javascript; charset=utf-8"),
            (CACHE_CONTROL, "no-store"),
        ],
        APP_JS,
    )
}

enum TemplateFileKind {
    PublishedJson,
    DraftJson,
    PublishedPxlsPng,
    DraftPxlsPng,
}

fn parse_template_file(file: &str) -> (String, TemplateFileKind) {
    if let Some(s) = file.strip_suffix(".draft.pxls.png") {
        return (s.to_string(), TemplateFileKind::DraftPxlsPng);
    }
    if let Some(s) = file.strip_suffix(".pxls.png") {
        return (s.to_string(), TemplateFileKind::PublishedPxlsPng);
    }
    if let Some(s) = file.strip_suffix(".draft.json") {
        return (s.to_string(), TemplateFileKind::DraftJson);
    }
    let slug = file.strip_suffix(".json").unwrap_or(file).to_string();
    (slug, TemplateFileKind::PublishedJson)
}

pub async fn public_template_json(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(file): Path<String>,
) -> Response {
    let (slug_raw, kind) = parse_template_file(&file);

    let slug = match sanitize_slug(&slug_raw) {
        Some(s) => s,
        None => return json_error(StatusCode::BAD_REQUEST, "invalid slug"),
    };

    let meta = match load_template_meta(&state.data_dir, &slug) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return json_error(StatusCode::NOT_FOUND, "template not found")
        }
        Err(e) => {
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                &format!("failed to load template: {e}"),
            )
        }
    };

    let is_draft = matches!(kind, TemplateFileKind::DraftJson | TemplateFileKind::DraftPxlsPng);
    let is_pxls = matches!(kind, TemplateFileKind::PublishedPxlsPng | TemplateFileKind::DraftPxlsPng);

    if !is_draft {
        let ip = client_ip(&headers);
        let country = headers
            .get("cf-ipcountry")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let ua = headers
            .get("user-agent")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let path = if is_pxls {
            format!("/t/{slug}.pxls.png")
        } else {
            format!("/t/{slug}.json")
        };
        record_template_open(&state, &slug, &ip, &country, &ua, &path).await;
    }

    let base = base_url(&state, &headers);
    let doc = if is_draft {
        meta.draft_document.unwrap_or(meta.document)
    } else {
        meta.document
    };

    if is_pxls {
        match render_pxls_overlay(&doc, &state.data_dir).await {
            Ok(overlay) => {
                let mut headers = HeaderMap::new();
                headers.insert(CONTENT_TYPE, HeaderValue::from_static("image/png"));
                headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store, no-cache, must-revalidate"));
                headers.insert(HeaderName::from_static("x-pxls-ox"), HeaderValue::from_str(&overlay.ox.to_string()).unwrap());
                headers.insert(HeaderName::from_static("x-pxls-oy"), HeaderValue::from_str(&overlay.oy.to_string()).unwrap());
                headers.insert(HeaderName::from_static("x-pxls-width"), HeaderValue::from_str(&overlay.width.to_string()).unwrap());
                headers.insert(HeaderName::from_static("x-pxls-height"), HeaderValue::from_str(&overlay.height.to_string()).unwrap());
                return (headers, overlay.png).into_response();
            }
            Err(e) => {
                return json_error(StatusCode::BAD_REQUEST, &format!("failed to render pxls overlay: {e}"));
            }
        }
    }

    let doc = absolutize_document(doc, &base);

    (
        [
            (CONTENT_TYPE, "application/json; charset=utf-8"),
            (CACHE_CONTROL, "no-store, no-cache, must-revalidate"),
        ],
        Json(doc),
    )
        .into_response()
}

pub async fn public_image(State(state): State<AppState>, Path(file): Path<String>) -> Response {
    let Some(filename) = safe_filename(&file) else {
        return json_error(StatusCode::BAD_REQUEST, "invalid filename");
    };

    let path = state.image_path(&filename);
    let bytes = match fs::read(&path).await {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return json_error(StatusCode::NOT_FOUND, "image not found")
        }
        Err(e) => {
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                &format!("failed to read image: {e}"),
            )
        }
    };

    let mime = mime_guess::from_path(&filename).first_or_octet_stream();
    (
        [
            (CONTENT_TYPE, mime.as_ref().to_string()),
            (CACHE_CONTROL, "public, max-age=31536000, immutable".to_string()),
        ],
        bytes,
    )
        .into_response()
}
