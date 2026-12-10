use axum::body::Bytes;
use axum::extract::{Multipart, Path, Query, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use tokio::fs;
use uuid::Uuid;

use crate::models::{PublicTemplateSummary, TemplateDocument, TemplateMeta};
use crate::store::{
    collect_referenced_owned, list_template_metas, load_template_meta, normalize_document,
    now_secs, sanitize_slug, save_template_meta, AppState,
};

use super::helpers::{json_error, pick_ext, require_template_access, require_user};

#[derive(Deserialize)]
pub struct TemplatePayload {
    pub slug: String,
    pub title: String,
    pub document: TemplateDocument,
    #[serde(default)]
    pub canvas_page_url: Option<String>,
    #[serde(default)]
    pub canvas_image_url: Option<String>,
}

#[derive(Deserialize)]
pub struct TemplateUpdatePayload {
    pub title: String,
    pub document: TemplateDocument,
    #[serde(default)]
    pub canvas_page_url: Option<String>,
    #[serde(default)]
    pub canvas_image_url: Option<String>,
    /// Optimistic concurrency token: the client's last seen `updated_at`.
    #[serde(default)]
    pub expected_updated_at: Option<u64>,
}

#[derive(Deserialize, Default)]
pub struct PublishPayload {
    #[serde(default)]
    pub expected_updated_at: Option<u64>,
}

#[derive(Deserialize)]
pub struct ProxyQuery {
    pub url: String,
}

pub async fn list_templates(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let user = match require_user(&state, &headers).await {
        Ok(u) => u,
        Err(e) => return e,
    };

    let metas = match list_template_metas(&state.data_dir) {
        Ok(m) => m,
        Err(e) => {
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                &format!("failed to list templates: {e}"),
            )
        }
    };

    let out: Vec<PublicTemplateSummary> = metas
        .into_iter()
        .filter(|m| user.access.can_access_template(&m.slug))
        .map(|m| PublicTemplateSummary {
            url: format!("/t/{}.json", m.slug),
            slug: m.slug,
            title: m.title,
            updated_at: m.updated_at,
        })
        .collect();

    ([(CACHE_CONTROL, "no-store")], Json(out)).into_response()
}

pub async fn create_template(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<TemplatePayload>,
) -> Response {
    let user = match require_user(&state, &headers).await {
        Ok(u) => u,
        Err(e) => return e,
    };
    if !user.access.can_manage_all_templates() {
        return json_error(
            StatusCode::FORBIDDEN,
            "all-templates or management access required to create templates",
        );
    }

    let slug = match sanitize_slug(&payload.slug) {
        Some(s) => s,
        None => return json_error(StatusCode::BAD_REQUEST, "invalid slug"),
    };
    let title = payload.title.trim().to_string();
    if title.is_empty() {
        return json_error(StatusCode::BAD_REQUEST, "title is required");
    }

    let path = state.template_path(&slug);
    if path.exists() {
        return json_error(StatusCode::CONFLICT, "template slug already exists");
    }

    let doc = normalize_document(payload.document);
    let meta = TemplateMeta {
        slug: slug.clone(),
        title,
        created_at: now_secs(),
        updated_at: now_secs(),
        document: doc.clone(),
        draft_document: Some(doc),
        published_at: Some(now_secs()),
        previous_document: None,
        previous_published_at: None,
        owned_images: vec![],
        canvas_page_url: payload.canvas_page_url.filter(|s| !s.trim().is_empty()),
        canvas_image_url: payload.canvas_image_url.filter(|s| !s.trim().is_empty()),
    };

    if let Err(e) = save_template_meta(&state.data_dir, &meta) {
        return json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("failed to save template: {e}"),
        );
    }

    state.broadcast_ws(serde_json::json!({
        "type": "template_created",
        "slug": meta.slug,
        "title": meta.title,
        "by": user.username,
        "at": now_secs()
    }));

    (
        StatusCode::CREATED,
        [(CACHE_CONTROL, "no-store")],
        Json(meta),
    )
        .into_response()
}

pub async fn get_template(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
) -> Response {
    let slug = match sanitize_slug(&slug) {
        Some(s) => s,
        None => return json_error(StatusCode::BAD_REQUEST, "invalid slug"),
    };

    if let Err(e) = require_template_access(&state, &headers, &slug).await {
        return e;
    }

    match load_template_meta(&state.data_dir, &slug) {
        Ok(meta) => ([(CACHE_CONTROL, "no-store")], Json(meta)).into_response(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            json_error(StatusCode::NOT_FOUND, "template not found")
        }
        Err(e) => json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("failed to load template: {e}"),
        ),
    }
}

pub async fn put_template(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Json(payload): Json<TemplateUpdatePayload>,
) -> Response {
    let slug = match sanitize_slug(&slug) {
        Some(s) => s,
        None => return json_error(StatusCode::BAD_REQUEST, "invalid slug"),
    };
    let user = match require_template_access(&state, &headers, &slug).await {
        Ok(u) => u,
        Err(e) => return e,
    };

    let _guard = state.template_lock.lock().await;
    let mut meta = match load_template_meta(&state.data_dir, &slug) {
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

    if let Some(expected) = payload.expected_updated_at {
        if expected != meta.updated_at {
            return json_error(
                StatusCode::CONFLICT,
                "Template changed on the server since you loaded it. Reload before saving.",
            );
        }
    }

    let title = payload.title.trim().to_string();
    if title.is_empty() {
        return json_error(StatusCode::BAD_REQUEST, "title is required");
    }

    let old_owned = meta.owned_images.clone();
    let old_draft = meta
        .draft_document
        .clone()
        .unwrap_or_else(|| meta.document.clone());
    let old_published = meta.document.clone();
    let new_draft = normalize_document(payload.document);

    let referenced_old_draft = collect_referenced_owned(&old_draft, &old_owned);
    let referenced_new_draft = collect_referenced_owned(&new_draft, &old_owned);
    let referenced_published = collect_referenced_owned(&old_published, &old_owned);

    meta.title = title;
    meta.draft_document = Some(new_draft);
    meta.canvas_page_url = payload.canvas_page_url.filter(|s| !s.trim().is_empty());
    meta.canvas_image_url = payload.canvas_image_url.filter(|s| !s.trim().is_empty());
    meta.updated_at = now_secs();

    // Remove owned images only when they were referenced by the draft before but are no longer
    // referenced by either draft or published now. This avoids deleting freshly uploaded images
    // that haven't been saved into the draft yet.
    meta.owned_images.retain(|name| {
        referenced_new_draft.contains(name)
            || referenced_published.contains(name)
            || !referenced_old_draft.contains(name)
    });

    for name in &old_owned {
        let remove = referenced_old_draft.contains(name)
            && !referenced_new_draft.contains(name)
            && !referenced_published.contains(name);
        if remove {
            let _ = fs::remove_file(state.image_path(name)).await;
        }
    }

    if let Err(e) = save_template_meta(&state.data_dir, &meta) {
        return json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("failed to save template: {e}"),
        );
    }

    state.broadcast_ws(serde_json::json!({
        "type": "draft_saved",
        "slug": meta.slug,
        "title": meta.title,
        "updated_at": meta.updated_at,
        "published_at": meta.published_at,
        "by": user.username,
        "at": now_secs()
    }));

    ([(CACHE_CONTROL, "no-store")], Json(meta)).into_response()
}

pub async fn publish_template(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    payload: Option<Json<PublishPayload>>,
) -> Response {
    let slug = match sanitize_slug(&slug) {
        Some(s) => s,
        None => return json_error(StatusCode::BAD_REQUEST, "invalid slug"),
    };
    let user = match require_template_access(&state, &headers, &slug).await {
        Ok(u) => u,
        Err(e) => return e,
    };

    let _guard = state.template_lock.lock().await;
    let mut meta = match load_template_meta(&state.data_dir, &slug) {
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

    let expected_updated_at = payload.as_ref().and_then(|p| p.expected_updated_at);
    if let Some(expected) = expected_updated_at {
        if expected != meta.updated_at {
            return json_error(
                StatusCode::CONFLICT,
                "Template changed on the server since you loaded it. Reload before publishing.",
            );
        }
    }

    let draft = meta
        .draft_document
        .clone()
        .unwrap_or_else(|| meta.document.clone());
    // Keep one-step rollback of the previously published version.
    meta.previous_document = Some(meta.document.clone());
    meta.previous_published_at = meta.published_at;
    meta.document = draft;
    meta.published_at = Some(now_secs());
    meta.updated_at = now_secs();

    // Reset visits-after-update counter on publish.
    {
        let mut inner = state.inner.write().await;
        inner.metrics.opens_since_update.insert(slug.clone(), 0);
    }
    let _ = state.save_metrics().await;

    if let Err(e) = save_template_meta(&state.data_dir, &meta) {
        return json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("failed to save template: {e}"),
        );
    }

    state.broadcast_ws(serde_json::json!({
        "type": "template_published",
        "slug": meta.slug,
        "title": meta.title,
        "updated_at": meta.updated_at,
        "published_at": meta.published_at,
        "by": user.username,
        "at": now_secs()
    }));

    ([(CACHE_CONTROL, "no-store")], Json(meta)).into_response()
}

pub async fn delete_template(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
) -> Response {
    let slug = match sanitize_slug(&slug) {
        Some(s) => s,
        None => return json_error(StatusCode::BAD_REQUEST, "invalid slug"),
    };
    let user = match require_template_access(&state, &headers, &slug).await {
        Ok(u) => u,
        Err(e) => return e,
    };
    if !user.access.can_manage_all_templates() {
        return json_error(
            StatusCode::FORBIDDEN,
            "all-templates or management access required to delete templates",
        );
    }

    let _guard = state.template_lock.lock().await;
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

    for name in &meta.owned_images {
        let _ = fs::remove_file(state.image_path(name)).await;
    }
    if let Err(e) = fs::remove_file(state.template_path(&slug)).await {
        return json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("failed to delete template: {e}"),
        );
    }

    state.broadcast_ws(serde_json::json!({
        "type": "template_deleted",
        "slug": slug,
        "by": user.username,
        "at": now_secs()
    }));

    (
        StatusCode::OK,
        [(CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({ "ok": true })),
    )
        .into_response()
}

pub async fn upload_image(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    mut multipart: Multipart,
) -> Response {
    let slug = match sanitize_slug(&slug) {
        Some(s) => s,
        None => return json_error(StatusCode::BAD_REQUEST, "invalid slug"),
    };
    if let Err(e) = require_template_access(&state, &headers, &slug).await {
        return e;
    }

    let _guard = state.template_lock.lock().await;
    let mut meta = match load_template_meta(&state.data_dir, &slug) {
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

    let mut file_bytes: Option<(String, Bytes)> = None;
    while let Ok(Some(field)) = multipart.next_field().await {
        let name = field.name().unwrap_or("").to_string();
        if name != "file" {
            continue;
        }
        let filename = field.file_name().unwrap_or("image.png").to_string();
        let content_type = field
            .content_type()
            .unwrap_or("application/octet-stream")
            .to_string();
        match field.bytes().await {
            Ok(bytes) => {
                file_bytes = Some((pick_ext(&filename, &content_type), bytes));
                break;
            }
            Err(_) => return json_error(StatusCode::BAD_REQUEST, "failed to read upload"),
        }
    }

    let Some((ext, bytes)) = file_bytes else {
        return json_error(StatusCode::BAD_REQUEST, "missing file field");
    };
    if bytes.is_empty() {
        return json_error(StatusCode::BAD_REQUEST, "empty file");
    }
    if bytes.len() > 20 * 1024 * 1024 {
        return json_error(StatusCode::BAD_REQUEST, "file too large (max 20MB)");
    }

    let filename = format!("{}.{ext}", Uuid::new_v4().simple());
    let path = state.image_path(&filename);
    if let Err(e) = fs::write(&path, &bytes).await {
        return json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("failed to save image: {e}"),
        );
    }

    meta.owned_images.push(filename.clone());
    meta.updated_at = now_secs();
    if let Err(e) = save_template_meta(&state.data_dir, &meta) {
        return json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("failed to save template: {e}"),
        );
    }

    let url = format!("/i/{filename}");
    (
        StatusCode::CREATED,
        [(CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({ "ok": true, "url": url, "filename": filename })),
    )
        .into_response()
}

pub async fn proxy_image(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<ProxyQuery>,
) -> Response {
    if let Err(e) = require_user(&state, &headers).await {
        return e;
    }

    let url = q.url.trim().to_string();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return json_error(StatusCode::BAD_REQUEST, "only http/https URLs are allowed");
    }

    let resp = match reqwest::get(&url).await {
        Ok(r) => r,
        Err(e) => {
            return json_error(
                StatusCode::BAD_GATEWAY,
                &format!("failed to fetch image: {e}"),
            )
        }
    };

    if !resp.status().is_success() {
        return json_error(
            StatusCode::BAD_GATEWAY,
            &format!("upstream returned {}", resp.status()),
        );
    }

    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/octet-stream")
        .to_string();

    let bytes = match resp.bytes().await {
        Ok(b) => b,
        Err(e) => {
            return json_error(
                StatusCode::BAD_GATEWAY,
                &format!("failed to read image: {e}"),
            )
        }
    };

    if bytes.len() > 40 * 1024 * 1024 {
        return json_error(StatusCode::BAD_REQUEST, "image too large");
    }

    // Pxls-style canvases can serve raw board state (not an image).
    let is_binary = content_type.starts_with("application/octet-stream")
        || content_type.starts_with("application/binary");
    if crate::pxls::looks_like_pxls_boarddata_url(&url) || (is_binary && !content_type.starts_with("image/")) {
        match crate::pxls::decode_pxls_boarddata(&url, &bytes).await {
            Ok(png) => {
                return (
                    [
                        (CONTENT_TYPE, "image/png".to_string()),
                        (CACHE_CONTROL, "no-store".to_string()),
                    ],
                    png,
                )
                    .into_response();
            }
            Err(e) => {
                // If it looked like boarddata but failed, report clearly.
                if crate::pxls::looks_like_pxls_boarddata_url(&url) {
                    return json_error(
                        StatusCode::BAD_GATEWAY,
                        &format!("failed to decode pxls boarddata: {e}"),
                    );
                }
                // Otherwise fall through to normal image handling.
            }
        }
    }

    if !content_type.starts_with("image/") && !content_type.starts_with("application/octet-stream") && !content_type.starts_with("application/binary") {
        return json_error(StatusCode::BAD_REQUEST, "URL did not return an image");
    }

    (
        [
            (CONTENT_TYPE, content_type),
            (CACHE_CONTROL, "no-store".to_string()),
        ],
        bytes,
    )
        .into_response()
}

pub async fn rollback_template(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    payload: Option<Json<PublishPayload>>,
) -> Response {
    let slug = match sanitize_slug(&slug) {
        Some(s) => s,
        None => return json_error(StatusCode::BAD_REQUEST, "invalid slug"),
    };
    let user = match require_template_access(&state, &headers, &slug).await {
        Ok(u) => u,
        Err(e) => return e,
    };

    let _guard = state.template_lock.lock().await;
    let mut meta = match load_template_meta(&state.data_dir, &slug) {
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

    let expected_updated_at = payload.as_ref().and_then(|p| p.expected_updated_at);
    if let Some(expected) = expected_updated_at {
        if expected != meta.updated_at {
            return json_error(
                StatusCode::CONFLICT,
                "Template changed on the server since you loaded it. Reload before rolling back.",
            );
        }
    }

    let Some(prev_doc) = meta.previous_document.take() else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "no previous published version to roll back to",
        );
    };
    let prev_published_at = meta.previous_published_at.take();

    // Swap so the user can toggle back forward if needed.
    let current_doc = meta.document.clone();
    let current_published_at = meta.published_at;

    meta.document = prev_doc;
    meta.published_at = prev_published_at;
    meta.previous_document = Some(current_doc);
    meta.previous_published_at = current_published_at;
    meta.updated_at = now_secs();

    {
        let mut inner = state.inner.write().await;
        inner.metrics.opens_since_update.insert(slug.clone(), 0);
    }
    let _ = state.save_metrics().await;

    if let Err(e) = save_template_meta(&state.data_dir, &meta) {
        return json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("failed to save template: {e}"),
        );
    }

    state.broadcast_ws(serde_json::json!({
        "type": "template_published",
        "slug": meta.slug,
        "title": meta.title,
        "updated_at": meta.updated_at,
        "published_at": meta.published_at,
        "by": user.username,
        "at": now_secs(),
        "rolled_back": true
    }));

    ([(CACHE_CONTROL, "no-store")], Json(meta)).into_response()
}
