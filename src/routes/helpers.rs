use axum::http::header::{CACHE_CONTROL, COOKIE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;

use crate::models::{TemplateDocument, User};
use crate::store::AppState;

pub fn json_error(status: StatusCode, msg: &str) -> Response {
    (
        status,
        [(CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({ "error": msg })),
    )
        .into_response()
}

pub fn get_cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    let raw = headers.get(COOKIE)?.to_str().ok()?;
    for part in raw.split(';') {
        let mut it = part.trim().splitn(2, '=');
        let k = it.next()?.trim();
        let v = it.next()?.trim();
        if k == name {
            return Some(v.to_string());
        }
    }
    None
}

pub fn set_session_cookie(token: &str) -> HeaderValue {
    HeaderValue::from_str(&format!(
        "session={token}; HttpOnly; SameSite=Lax; Path=/; Max-Age=2592000"
    ))
    .unwrap()
}

pub fn clear_session_cookie() -> HeaderValue {
    HeaderValue::from_str("session=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0").unwrap()
}

pub async fn current_user(state: &AppState, headers: &HeaderMap) -> Option<User> {
    let token = get_cookie(headers, "session")?;
    let inner = state.inner.read().await;
    let session = inner.sessions.sessions.iter().find(|s| s.token == token)?;
    let mut user = inner
        .users
        .users
        .iter()
        .find(|u| u.id == session.user_id)
        .cloned()?;

    // Configured admin Discord IDs always have management access.
    if state.config.is_admin_discord_id(&user.discord_id) {
        user.access = crate::models::AccessGrant::Management;
    }

    Some(user)
}

pub async fn require_user(state: &AppState, headers: &HeaderMap) -> Result<User, Response> {
    current_user(state, headers)
        .await
        .ok_or_else(|| json_error(StatusCode::UNAUTHORIZED, "authentication required"))
}

pub async fn require_management(state: &AppState, headers: &HeaderMap) -> Result<User, Response> {
    let user = require_user(state, headers).await?;
    if !user.access.is_management() {
        return Err(json_error(
            StatusCode::FORBIDDEN,
            "management access required",
        ));
    }
    Ok(user)
}

pub async fn require_template_access(
    state: &AppState,
    headers: &HeaderMap,
    slug: &str,
) -> Result<User, Response> {
    let user = require_user(state, headers).await?;
    if !user.access.can_access_template(slug) {
        return Err(json_error(
            StatusCode::FORBIDDEN,
            "you do not have access to this template",
        ));
    }
    Ok(user)
}

pub async fn require_any_template_write_access(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<User, Response> {
    // Any authenticated user with a valid grant can access the editor;
    // template-specific checks happen per template.
    require_user(state, headers).await
}

pub fn client_ip(headers: &HeaderMap) -> String {
    for name in ["cf-connecting-ip", "x-real-ip"] {
        if let Some(v) = headers.get(name).and_then(|v| v.to_str().ok()) {
            let v = v.trim();
            if !v.is_empty() {
                return v.to_string();
            }
        }
    }
    if let Some(v) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
        if let Some(first) = v.split(',').next() {
            let v = first.trim();
            if !v.is_empty() {
                return v.to_string();
            }
        }
    }
    "unknown".to_string()
}

pub fn base_url(state: &AppState, headers: &HeaderMap) -> String {
    if let Some(v) = &state.base_url {
        return v.clone();
    }
    let proto = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("http");
    let host = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get("host"))
        .and_then(|v| v.to_str().ok())
        .unwrap_or("localhost:8080");
    format!("{proto}://{host}")
}

pub fn absolutize_document(mut doc: TemplateDocument, base: &str) -> TemplateDocument {
    for t in &mut doc.templates {
        for src in &mut t.sources {
            if src.starts_with('/') {
                *src = format!("{base}{src}");
            }
        }
    }
    if let Some(wl) = &mut doc.whitelist {
        for e in wl {
            if let Some(url) = &mut e.url {
                if url.starts_with('/') {
                    *url = format!("{base}{url}");
                }
            }
        }
    }
    doc
}

pub fn pick_ext(filename: &str, content_type: &str) -> String {
    let from_name = std::path::Path::new(filename)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();

    match from_name.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" => from_name,
        _ => match content_type {
            "image/png" => "png".into(),
            "image/jpeg" => "jpg".into(),
            "image/gif" => "gif".into(),
            "image/webp" => "webp".into(),
            "image/bmp" => "bmp".into(),
            _ => "png".into(),
        },
    }
}
