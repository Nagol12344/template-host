mod models;
mod store;

use std::net::SocketAddr;
use std::path::PathBuf;

use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Multipart, Path, Query, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, COOKIE, SET_COOKIE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use tokio::fs;
use tower_http::trace::TraceLayer;
use uuid::Uuid;

use crate::models::{PublicTemplateSummary, Session, TemplateDocument, TemplateMeta, User};
use crate::store::{hash_password, list_template_metas, load_template_meta, new_id, new_token, normalize_document, now_secs, record_template_open, sanitize_slug, save_template_meta, verify_password, AppState};

const INDEX_HTML: &str = include_str!("index.html");

#[tokio::main]
async fn main() {
    let data_dir = std::env::var("DATA_DIR").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from("data"));
    let port: u16 = std::env::var("PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(8080);
    let state = AppState::new(data_dir.clone()).expect("failed to initialize data dir");

    let app = Router::new()
        .route("/", get(index))
        .route("/t/:file", get(public_template_json))
        .route("/i/:file", get(public_image))
        .route("/api/me", get(me).post(noop))
        .route("/api/me/details", get(me_details))
        .route("/api/setup", post(setup))
        .route("/api/login", post(login))
        .route("/api/logout", post(logout))
        .route("/api/users", get(list_users).post(create_user))
        .route("/api/users/:id/password", post(change_password))
        .route("/api/users/:id", axum::routing::delete(delete_user))
        .route("/api/templates", get(list_templates).post(create_template))
        .route("/api/templates/:slug", get(get_template).put(put_template).delete(delete_template))
        .route("/api/templates/:slug/publish", post(publish_template))
        .route("/api/templates/:slug/images", post(upload_image))
        .route("/api/proxy-image", get(proxy_image))
        .route("/api/metrics", get(get_metrics))
        .route("/api/ws", get(ws_handler))
        .with_state(state)
        .layer(TraceLayer::new_for_http());

    let addr = SocketAddr::from(([0, 0, 0, 0], port));
    println!("template-hoster listening on http://{addr} (data dir: {})", data_dir.display());
    let listener = tokio::net::TcpListener::bind(addr).await.unwrap();
    axum::serve(listener, app).await.unwrap();
}

async fn noop() -> StatusCode { StatusCode::METHOD_NOT_ALLOWED }

async fn index() -> impl IntoResponse {
    (
        [(CONTENT_TYPE, "text/html; charset=utf-8"), (CACHE_CONTROL, "no-store")],
        Html(INDEX_HTML),
    )
}

#[derive(Deserialize)]
struct AuthPayload { username: String, password: String }

#[derive(Serialize)]
struct MeResponse { authenticated: bool, username: Option<String>, is_admin: bool, has_users: bool }

#[derive(Serialize)]
struct UserPublic { id: String, username: String, is_admin: bool, created_at: u64 }

#[derive(Deserialize)]
struct CreateUserPayload { username: String, password: String, is_admin: bool }

#[derive(Deserialize)]
struct PasswordPayload { password: String }

#[derive(Deserialize)]
struct TemplatePayload { slug: String, title: String, document: TemplateDocument, #[serde(default)] canvas_page_url: Option<String>, #[serde(default)] canvas_image_url: Option<String> }

#[derive(Deserialize)]
struct TemplateUpdatePayload { title: String, document: TemplateDocument, #[serde(default)] canvas_page_url: Option<String>, #[serde(default)] canvas_image_url: Option<String> }

fn json_error(status: StatusCode, msg: &str) -> Response {
    (status, [(CACHE_CONTROL, "no-store")], Json(serde_json::json!({"error": msg}))).into_response()
}

fn get_cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    let raw = headers.get(COOKIE)?.to_str().ok()?;
    for part in raw.split(';') {
        let mut it = part.trim().splitn(2, '=');
        let k = it.next()?.trim();
        let v = it.next()?.trim();
        if k == name { return Some(v.to_string()); }
    }
    None
}

fn set_session_cookie(token: &str) -> HeaderValue {
    HeaderValue::from_str(&format!("session={token}; HttpOnly; SameSite=Lax; Path=/; Max-Age=2592000")).unwrap()
}
fn clear_session_cookie() -> HeaderValue {
    HeaderValue::from_str("session=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0").unwrap()
}

async fn current_user(state: &AppState, headers: &HeaderMap) -> Option<User> {
    let token = get_cookie(headers, "session")?;
    let inner = state.inner.read().await;
    let session = inner.sessions.sessions.iter().find(|s| s.token == token)?;
    inner.users.users.iter().find(|u| u.id == session.user_id).cloned()
}

async fn require_user(state: &AppState, headers: &HeaderMap) -> Result<User, Response> {
    current_user(state, headers).await.ok_or_else(|| json_error(StatusCode::UNAUTHORIZED, "authentication required"))
}
async fn require_admin(state: &AppState, headers: &HeaderMap) -> Result<User, Response> {
    let user = require_user(state, headers).await?;
    if !user.is_admin { return Err(json_error(StatusCode::FORBIDDEN, "admin required")); }
    Ok(user)
}

fn validate_username(username: &str) -> Result<String, Response> {
    let u = username.trim().to_string();
    if u.len() < 2 || u.len() > 40 || !u.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err(json_error(StatusCode::BAD_REQUEST, "username must be 2-40 chars: letters, numbers, - or _"));
    }
    Ok(u)
}
fn validate_password(password: &str) -> Result<(), Response> {
    if password.len() < 8 { return Err(json_error(StatusCode::BAD_REQUEST, "password must be at least 8 characters")); }
    Ok(())
}

async fn me_details(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let user = match require_user(&state, &headers).await { Ok(u) => u, Err(e) => return e };
    ([(CACHE_CONTROL, "no-store")], Json(UserPublic { id: user.id, username: user.username, is_admin: user.is_admin, created_at: user.created_at })).into_response()
}

async fn me(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let inner = state.inner.read().await;
    let has_users = !inner.users.users.is_empty();
    drop(inner);
    let user = current_user(&state, &headers).await;
    ([(CACHE_CONTROL, "no-store")], Json(MeResponse {
        authenticated: user.is_some(),
        username: user.as_ref().map(|u| u.username.clone()),
        is_admin: user.as_ref().map(|u| u.is_admin).unwrap_or(false),
        has_users,
    })).into_response()
}

async fn setup(State(state): State<AppState>, Json(payload): Json<AuthPayload>) -> Response {
    let username = match validate_username(&payload.username) { Ok(u) => u, Err(e) => return e };
    if let Err(e) = validate_password(&payload.password) { return e; }
    let mut inner = state.inner.write().await;
    if !inner.users.users.is_empty() {
        return json_error(StatusCode::BAD_REQUEST, "setup already completed");
    }
    let password_hash = match hash_password(&payload.password) { Ok(h) => h, Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, "failed to hash password") };
    let user = User { id: new_id(), username, password_hash, is_admin: true, created_at: now_secs() };
    let token = new_token();
    inner.sessions.sessions.push(Session { token: token.clone(), user_id: user.id.clone(), created_at: now_secs() });
    inner.users.users.push(user);
    drop(inner);
    if let Err(_) = state.save_users().await { return json_error(StatusCode::INTERNAL_SERVER_ERROR, "failed to save users"); }
    if let Err(_) = state.save_sessions().await { return json_error(StatusCode::INTERNAL_SERVER_ERROR, "failed to save sessions"); }
    let mut headers = HeaderMap::new();
    headers.insert(SET_COOKIE, set_session_cookie(&token));
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    (StatusCode::CREATED, headers, Json(serde_json::json!({"ok": true}))).into_response()
}

async fn login(State(state): State<AppState>, Json(payload): Json<AuthPayload>) -> Response {
    let username = payload.username.trim().to_string();
    let mut inner = state.inner.write().await;
    let user = match inner.users.users.iter().find(|u| u.username == username).cloned() {
        Some(u) => u,
        None => return json_error(StatusCode::UNAUTHORIZED, "invalid username or password"),
    };
    if !verify_password(&payload.password, &user.password_hash) {
        return json_error(StatusCode::UNAUTHORIZED, "invalid username or password");
    }
    let token = new_token();
    inner.sessions.sessions.push(Session { token: token.clone(), user_id: user.id.clone(), created_at: now_secs() });
    drop(inner);
    if let Err(_) = state.save_sessions().await { return json_error(StatusCode::INTERNAL_SERVER_ERROR, "failed to save session"); }
    let mut headers = HeaderMap::new();
    headers.insert(SET_COOKIE, set_session_cookie(&token));
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    (StatusCode::OK, headers, Json(serde_json::json!({"ok": true}))).into_response()
}

async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Some(token) = get_cookie(&headers, "session") {
        let mut inner = state.inner.write().await;
        inner.sessions.sessions.retain(|s| s.token != token);
        drop(inner);
        let _ = state.save_sessions().await;
    }
    let mut out = HeaderMap::new();
    out.insert(SET_COOKIE, clear_session_cookie());
    out.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    (StatusCode::OK, out, Json(serde_json::json!({"ok": true}))).into_response()
}

async fn list_users(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(e) = require_admin(&state, &headers).await { return e; }
    let inner = state.inner.read().await;
    let users: Vec<UserPublic> = inner.users.users.iter().map(|u| UserPublic { id: u.id.clone(), username: u.username.clone(), is_admin: u.is_admin, created_at: u.created_at }).collect();
    ([(CACHE_CONTROL, "no-store")], Json(users)).into_response()
}

async fn create_user(State(state): State<AppState>, headers: HeaderMap, Json(payload): Json<CreateUserPayload>) -> Response {
    if let Err(e) = require_admin(&state, &headers).await { return e; }
    let username = match validate_username(&payload.username) { Ok(u) => u, Err(e) => return e };
    if let Err(e) = validate_password(&payload.password) { return e; }
    let mut inner = state.inner.write().await;
    if inner.users.users.iter().any(|u| u.username == username) {
        return json_error(StatusCode::CONFLICT, "username already exists");
    }
    let password_hash = match hash_password(&payload.password) { Ok(h) => h, Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, "failed to hash password") };
    let user = User { id: new_id(), username, password_hash, is_admin: payload.is_admin, created_at: now_secs() };
    inner.users.users.push(user.clone());
    drop(inner);
    if let Err(_) = state.save_users().await { return json_error(StatusCode::INTERNAL_SERVER_ERROR, "failed to save users"); }
    (StatusCode::CREATED, [(CACHE_CONTROL, "no-store")], Json(UserPublic { id: user.id, username: user.username, is_admin: user.is_admin, created_at: user.created_at })).into_response()
}

async fn change_password(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<String>, Json(payload): Json<PasswordPayload>) -> Response {
    let actor = match require_user(&state, &headers).await { Ok(u) => u, Err(e) => return e };
    if actor.id != id && !actor.is_admin { return json_error(StatusCode::FORBIDDEN, "can only change your own password"); }
    if let Err(e) = validate_password(&payload.password) { return e; }
    let mut inner = state.inner.write().await;
    let Some(user) = inner.users.users.iter_mut().find(|u| u.id == id) else { return json_error(StatusCode::NOT_FOUND, "user not found"); };
    let password_hash = match hash_password(&payload.password) { Ok(h) => h, Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, "failed to hash password") };
    user.password_hash = password_hash;
    drop(inner);
    if let Err(_) = state.save_users().await { return json_error(StatusCode::INTERNAL_SERVER_ERROR, "failed to save users"); }
    (StatusCode::OK, [(CACHE_CONTROL, "no-store")], Json(serde_json::json!({"ok": true}))).into_response()
}

async fn delete_user(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let actor = match require_admin(&state, &headers).await { Ok(u) => u, Err(e) => return e };
    if actor.id == id { return json_error(StatusCode::BAD_REQUEST, "cannot delete your own account"); }
    let mut inner = state.inner.write().await;
    let before = inner.users.users.len();
    inner.users.users.retain(|u| u.id != id);
    if inner.users.users.len() == before { return json_error(StatusCode::NOT_FOUND, "user not found"); }
    inner.sessions.sessions.retain(|s| s.user_id != id);
    drop(inner);
    if let Err(_) = state.save_users().await { return json_error(StatusCode::INTERNAL_SERVER_ERROR, "failed to save users"); }
    let _ = state.save_sessions().await;
    (StatusCode::OK, [(CACHE_CONTROL, "no-store")], Json(serde_json::json!({"ok": true}))).into_response()
}

async fn list_templates(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(e) = require_user(&state, &headers).await { return e; }
    let metas = match list_template_metas(&state.data_dir) { Ok(m) => m, Err(e) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, &format!("failed to list templates: {e}")) };
    let out: Vec<PublicTemplateSummary> = metas.into_iter().map(|m| PublicTemplateSummary {
        url: format!("/t/{}.json", m.slug),
        slug: m.slug,
        title: m.title,
        updated_at: m.updated_at,
    }).collect();
    ([(CACHE_CONTROL, "no-store")], Json(out)).into_response()
}

async fn create_template(State(state): State<AppState>, headers: HeaderMap, Json(payload): Json<TemplatePayload>) -> Response {
    let user = match require_user(&state, &headers).await { Ok(u) => u, Err(e) => return e };
    let slug = match sanitize_slug(&payload.slug) { Some(s) => s, None => return json_error(StatusCode::BAD_REQUEST, "invalid slug") };
    let title = payload.title.trim().to_string();
    if title.is_empty() { return json_error(StatusCode::BAD_REQUEST, "title is required"); }
    let path = state.template_path(&slug);
    if path.exists() { return json_error(StatusCode::CONFLICT, "template slug already exists"); }
    let doc = normalize_document(payload.document);
    let meta = TemplateMeta {
        slug: slug.clone(),
        title,
        created_at: now_secs(),
        updated_at: now_secs(),
        document: doc.clone(),
        draft_document: Some(doc),
        published_at: Some(now_secs()),
        owned_images: vec![],
        canvas_page_url: payload.canvas_page_url.filter(|s| !s.trim().is_empty()),
        canvas_image_url: payload.canvas_image_url.filter(|s| !s.trim().is_empty()),
    };
    if let Err(e) = save_template_meta(&state.data_dir, &meta) { return json_error(StatusCode::INTERNAL_SERVER_ERROR, &format!("failed to save template: {e}")); }
    broadcast_ws(&state, serde_json::json!({"type":"template_created","slug":meta.slug,"title":meta.title,"by":user.username,"at":now_secs()}));
    (StatusCode::CREATED, [(CACHE_CONTROL, "no-store")], Json(meta)).into_response()
}

#[derive(Serialize)]
struct MetricsResponse {
    metrics: crate::models::Metrics,
    template_updates: std::collections::BTreeMap<String, u64>,
}

async fn get_metrics(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(e) = require_user(&state, &headers).await { return e; }
    let metas = list_template_metas(&state.data_dir).unwrap_or_default();
    let mut template_updates = std::collections::BTreeMap::new();
    for m in &metas { template_updates.insert(m.slug.clone(), m.updated_at); }
    let inner = state.inner.read().await;
    let metrics = inner.metrics.clone();
    drop(inner);
    ([(CACHE_CONTROL, "no-store")], Json(MetricsResponse { metrics, template_updates })).into_response()
}

async fn get_template(State(state): State<AppState>, headers: HeaderMap, Path(slug): Path<String>) -> Response {
    if let Err(e) = require_user(&state, &headers).await { return e; }
    let slug = match sanitize_slug(&slug) { Some(s) => s, None => return json_error(StatusCode::BAD_REQUEST, "invalid slug") };
    match load_template_meta(&state.data_dir, &slug) {
        Ok(meta) => ([(CACHE_CONTROL, "no-store")], Json(meta)).into_response(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => json_error(StatusCode::NOT_FOUND, "template not found"),
        Err(e) => json_error(StatusCode::INTERNAL_SERVER_ERROR, &format!("failed to load template: {e}")),
    }
}

fn collect_referenced_owned(document: &crate::models::TemplateDocument, owned: &[String]) -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    for t in &document.templates {
        for src in &t.sources {
            if let Some(name) = src.rsplit('/').next() {
                if owned.iter().any(|o| o == name) { out.insert(name.to_string()); }
            }
        }
    }
    out
}

async fn put_template(State(state): State<AppState>, headers: HeaderMap, Path(slug): Path<String>, Json(payload): Json<TemplateUpdatePayload>) -> Response {
    let user = match require_user(&state, &headers).await { Ok(u) => u, Err(e) => return e };
    let slug = match sanitize_slug(&slug) { Some(s) => s, None => return json_error(StatusCode::BAD_REQUEST, "invalid slug") };
    let _guard = state.template_lock.lock().await;
    let mut meta = match load_template_meta(&state.data_dir, &slug) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return json_error(StatusCode::NOT_FOUND, "template not found"),
        Err(e) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, &format!("failed to load template: {e}")),
    };
    let title = payload.title.trim().to_string();
    if title.is_empty() { return json_error(StatusCode::BAD_REQUEST, "title is required"); }

    let old_owned = meta.owned_images.clone();
    let old_draft = meta.draft_document.clone().unwrap_or_else(|| meta.document.clone());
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
        referenced_new_draft.contains(name) || referenced_published.contains(name) || !referenced_old_draft.contains(name)
    });
    for name in &old_owned {
        let remove = referenced_old_draft.contains(name)
            && !referenced_new_draft.contains(name)
            && !referenced_published.contains(name);
        if remove {
            let _ = fs::remove_file(state.image_path(name)).await;
        }
    }

    if let Err(e) = save_template_meta(&state.data_dir, &meta) { return json_error(StatusCode::INTERNAL_SERVER_ERROR, &format!("failed to save template: {e}")); }
    broadcast_ws(&state, serde_json::json!({"type":"draft_saved","slug":meta.slug,"title":meta.title,"by":user.username,"at":now_secs()}));
    ([(CACHE_CONTROL, "no-store")], Json(meta)).into_response()
}

async fn publish_template(State(state): State<AppState>, headers: HeaderMap, Path(slug): Path<String>) -> Response {
    let user = match require_user(&state, &headers).await { Ok(u) => u, Err(e) => return e };
    let slug = match sanitize_slug(&slug) { Some(s) => s, None => return json_error(StatusCode::BAD_REQUEST, "invalid slug") };
    let _guard = state.template_lock.lock().await;
    let mut meta = match load_template_meta(&state.data_dir, &slug) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return json_error(StatusCode::NOT_FOUND, "template not found"),
        Err(e) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, &format!("failed to load template: {e}")),
    };
    let draft = meta.draft_document.clone().unwrap_or_else(|| meta.document.clone());
    meta.document = draft;
    meta.published_at = Some(now_secs());
    meta.updated_at = now_secs();
    // Reset visits-after-update counter on publish.
    {
        let mut inner = state.inner.write().await;
        inner.metrics.opens_since_update.insert(slug.clone(), 0);
    }
    let _ = state.save_metrics().await;
    if let Err(e) = save_template_meta(&state.data_dir, &meta) { return json_error(StatusCode::INTERNAL_SERVER_ERROR, &format!("failed to save template: {e}")); }
    broadcast_ws(&state, serde_json::json!({"type":"template_published","slug":meta.slug,"title":meta.title,"by":user.username,"at":now_secs()}));
    ([(CACHE_CONTROL, "no-store")], Json(meta)).into_response()
}

async fn delete_template(State(state): State<AppState>, headers: HeaderMap, Path(slug): Path<String>) -> Response {
    let user = match require_user(&state, &headers).await { Ok(u) => u, Err(e) => return e };
    let slug = match sanitize_slug(&slug) { Some(s) => s, None => return json_error(StatusCode::BAD_REQUEST, "invalid slug") };
    let _guard = state.template_lock.lock().await;
    let meta = match load_template_meta(&state.data_dir, &slug) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return json_error(StatusCode::NOT_FOUND, "template not found"),
        Err(e) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, &format!("failed to load template: {e}")),
    };
    for name in &meta.owned_images { let _ = fs::remove_file(state.image_path(name)).await; }
    if let Err(e) = fs::remove_file(state.template_path(&slug)).await { return json_error(StatusCode::INTERNAL_SERVER_ERROR, &format!("failed to delete template: {e}")); }
    broadcast_ws(&state, serde_json::json!({"type":"template_deleted","slug":slug,"by":user.username,"at":now_secs()}));
    (StatusCode::OK, [(CACHE_CONTROL, "no-store")], Json(serde_json::json!({"ok": true}))).into_response()
}

async fn upload_image(State(state): State<AppState>, headers: HeaderMap, Path(slug): Path<String>, mut multipart: Multipart) -> Response {
    if let Err(e) = require_user(&state, &headers).await { return e; }
    let slug = match sanitize_slug(&slug) { Some(s) => s, None => return json_error(StatusCode::BAD_REQUEST, "invalid slug") };
    let _guard = state.template_lock.lock().await;
    let mut meta = match load_template_meta(&state.data_dir, &slug) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return json_error(StatusCode::NOT_FOUND, "template not found"),
        Err(e) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, &format!("failed to load template: {e}")),
    };

    let mut file_bytes: Option<(String, Bytes)> = None;
    while let Ok(Some(field)) = multipart.next_field().await {
        let name = field.name().unwrap_or("").to_string();
        if name != "file" { continue; }
        let filename = field.file_name().unwrap_or("image.png").to_string();
        let content_type = field.content_type().unwrap_or("application/octet-stream").to_string();
        match field.bytes().await {
            Ok(bytes) => { file_bytes = Some((pick_ext(&filename, &content_type), bytes)); break; }
            Err(_) => return json_error(StatusCode::BAD_REQUEST, "failed to read upload"),
        }
    }
    let Some((ext, bytes)) = file_bytes else { return json_error(StatusCode::BAD_REQUEST, "missing file field"); };
    if bytes.is_empty() { return json_error(StatusCode::BAD_REQUEST, "empty file"); }
    if bytes.len() > 20 * 1024 * 1024 { return json_error(StatusCode::BAD_REQUEST, "file too large (max 20MB)"); }

    let filename = format!("{}.{ext}", Uuid::new_v4().simple());
    let path = state.image_path(&filename);
    if let Err(e) = fs::write(&path, &bytes).await { return json_error(StatusCode::INTERNAL_SERVER_ERROR, &format!("failed to save image: {e}")); }
    meta.owned_images.push(filename.clone());
    meta.updated_at = now_secs();
    if let Err(e) = save_template_meta(&state.data_dir, &meta) { return json_error(StatusCode::INTERNAL_SERVER_ERROR, &format!("failed to save template: {e}")); }

    let url = format!("/i/{filename}");
    (StatusCode::CREATED, [(CACHE_CONTROL, "no-store")], Json(serde_json::json!({"ok": true, "url": url, "filename": filename}))).into_response()
}

#[derive(Deserialize)]
struct ProxyQuery { url: String }

async fn proxy_image(State(_state): State<AppState>, headers: HeaderMap, Query(q): Query<ProxyQuery>) -> Response {
    if let Err(e) = require_user(&_state, &headers).await { return e; }
    let url = q.url.trim().to_string();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return json_error(StatusCode::BAD_REQUEST, "only http/https URLs are allowed");
    }
    let resp = match reqwest::get(&url).await {
        Ok(r) => r,
        Err(e) => return json_error(StatusCode::BAD_GATEWAY, &format!("failed to fetch image: {e}")),
    };
    if !resp.status().is_success() {
        return json_error(StatusCode::BAD_GATEWAY, &format!("upstream returned {}", resp.status()));
    }
    let content_type = resp.headers().get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("application/octet-stream").to_string();
    if !content_type.starts_with("image/") && !content_type.starts_with("application/octet-stream") {
        return json_error(StatusCode::BAD_REQUEST, "URL did not return an image");
    }
    let bytes = match resp.bytes().await {
        Ok(b) => b,
        Err(e) => return json_error(StatusCode::BAD_GATEWAY, &format!("failed to read image: {e}")),
    };
    if bytes.len() > 25 * 1024 * 1024 {
        return json_error(StatusCode::BAD_REQUEST, "image too large");
    }
    ([(CONTENT_TYPE, content_type), (CACHE_CONTROL, "no-store".to_string())], bytes).into_response()
}

fn pick_ext(filename: &str, content_type: &str) -> String {
    let from_name = std::path::Path::new(filename).extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    let ext = match from_name.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" => from_name,
        _ => match content_type {
            "image/png" => "png".into(),
            "image/jpeg" => "jpg".into(),
            "image/gif" => "gif".into(),
            "image/webp" => "webp".into(),
            "image/bmp" => "bmp".into(),
            _ => "png".into(),
        },
    };
    ext
}

fn base_url(headers: &HeaderMap) -> String {
    if let Ok(v) = std::env::var("BASE_URL") {
        return v.trim_end_matches('/').to_string();
    }
    let proto = headers.get("x-forwarded-proto").and_then(|v| v.to_str().ok()).unwrap_or("http");
    let host = headers.get("x-forwarded-host").or_else(|| headers.get("host")).and_then(|v| v.to_str().ok()).unwrap_or("localhost:8080");
    format!("{proto}://{host}")
}

fn absolutize_document(mut doc: TemplateDocument, base: &str) -> TemplateDocument {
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

fn broadcast_ws(state: &AppState, msg: serde_json::Value) {
    if let Ok(s) = serde_json::to_string(&msg) {
        let _ = state.ws_tx.send(s);
    }
}

async fn ws_handler(ws: WebSocketUpgrade, State(state): State<AppState>, headers: HeaderMap) -> Response {
    let user = match require_user(&state, &headers).await {
        Ok(u) => u,
        Err(e) => return e,
    };
    ws.on_upgrade(move |socket| ws_connection(socket, state, user.username))
}

async fn ws_connection(mut socket: WebSocket, state: AppState, username: String) {
    let mut rx = state.ws_tx.subscribe();
    let hello = serde_json::json!({"type":"hello","user":username,"at":now_secs()});
    let _ = socket.send(Message::Text(hello.to_string())).await;
    broadcast_ws(&state, serde_json::json!({"type":"presence","kind":"join","by":username,"at":now_secs()}));

    loop {
        tokio::select! {
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => {
                        if let Ok(mut v) = serde_json::from_str::<serde_json::Value>(&text) {
                            let t = v.get("type").and_then(|x| x.as_str()).unwrap_or("").to_string();
                            if t == "editing" || t == "cursor" || t == "presence" {
                                if let Some(obj) = v.as_object_mut() {
                                    obj.insert("by".to_string(), serde_json::Value::String(username.clone()));
                                    obj.insert("at".to_string(), serde_json::json!(now_secs()));
                                }
                                broadcast_ws(&state, v);
                            } else if t == "draft_update" {
                                // Collaborative draft save: persist draft and broadcast full state.
                                let slug = v.get("slug").and_then(|x| x.as_str()).unwrap_or("").to_string();
                                let slug = match sanitize_slug(&slug) { Some(s) => s, None => continue };
                                let title = v.get("title").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
                                let doc_val = v.get("document").cloned();
                                let Some(doc_val) = doc_val else { continue; };
                                let Ok(doc) = serde_json::from_value::<crate::models::TemplateDocument>(doc_val) else { continue; };
                                let doc = normalize_document(doc);
                                let canvas_page_url = v.get("canvas_page_url").and_then(|x| x.as_str()).map(|s| s.to_string()).filter(|s| !s.trim().is_empty());
                                let canvas_image_url = v.get("canvas_image_url").and_then(|x| x.as_str()).map(|s| s.to_string()).filter(|s| !s.trim().is_empty());

                                let _guard = state.template_lock.lock().await;
                                let mut meta = match load_template_meta(&state.data_dir, &slug) {
                                    Ok(m) => m,
                                    Err(_) => continue,
                                };
                                let old_owned = meta.owned_images.clone();
                                let old_draft = meta.draft_document.clone().unwrap_or_else(|| meta.document.clone());
                                let old_published = meta.document.clone();
                                let referenced_old_draft = collect_referenced_owned(&old_draft, &old_owned);
                                let referenced_new_draft = collect_referenced_owned(&doc, &old_owned);
                                let referenced_published = collect_referenced_owned(&old_published, &old_owned);

                                if !title.is_empty() { meta.title = title; }
                                meta.draft_document = Some(doc.clone());
                                meta.canvas_page_url = canvas_page_url;
                                meta.canvas_image_url = canvas_image_url;
                                meta.updated_at = now_secs();
                                meta.owned_images.retain(|name| {
                                    referenced_new_draft.contains(name) || referenced_published.contains(name) || !referenced_old_draft.contains(name)
                                });
                                for name in &old_owned {
                                    let remove = referenced_old_draft.contains(name)
                                        && !referenced_new_draft.contains(name)
                                        && !referenced_published.contains(name);
                                    if remove { let _ = fs::remove_file(state.image_path(name)).await; }
                                }
                                if save_template_meta(&state.data_dir, &meta).is_err() { continue; }
                                drop(_guard);

                                broadcast_ws(&state, serde_json::json!({
                                    "type":"draft_update",
                                    "slug": meta.slug,
                                    "title": meta.title,
                                    "draft_document": meta.draft_document,
                                    "canvas_page_url": meta.canvas_page_url,
                                    "canvas_image_url": meta.canvas_image_url,
                                    "by": username,
                                    "at": now_secs()
                                }));
                            }
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(_)) => {}
                    Some(Err(_)) => break,
                }
            }
            outgoing = rx.recv() => {
                match outgoing {
                    Ok(text) => {
                        if socket.send(Message::Text(text)).await.is_err() { break; }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    }

    broadcast_ws(&state, serde_json::json!({"type":"presence","kind":"leave","by":username,"at":now_secs()}));
}

fn client_ip(headers: &HeaderMap) -> String {
    for name in ["cf-connecting-ip", "x-real-ip"] {
        if let Some(v) = headers.get(name).and_then(|v| v.to_str().ok()) {
            let v = v.trim();
            if !v.is_empty() { return v.to_string(); }
        }
    }
    if let Some(v) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
        if let Some(first) = v.split(',').next() {
            let v = first.trim();
            if !v.is_empty() { return v.to_string(); }
        }
    }
    "unknown".to_string()
}

async fn public_template_json(State(state): State<AppState>, headers: HeaderMap, Path(file): Path<String>) -> Response {
    let (slug_raw, is_draft) = if let Some(s) = file.strip_suffix(".draft.json") {
        (s.to_string(), true)
    } else {
        (file.strip_suffix(".json").unwrap_or(&file).to_string(), false)
    };
    let slug = match sanitize_slug(&slug_raw) { Some(s) => s, None => return json_error(StatusCode::BAD_REQUEST, "invalid slug") };
    let meta = match load_template_meta(&state.data_dir, &slug) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return json_error(StatusCode::NOT_FOUND, "template not found"),
        Err(e) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, &format!("failed to load template: {e}")),
    };

    if !is_draft {
        let ip = client_ip(&headers);
        let country = headers.get("cf-ipcountry").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        let ua = headers.get("user-agent").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        record_template_open(&state, &slug, &ip, &country, &ua, &format!("/t/{slug}.json")).await;
    }

    let base = base_url(&headers);
    let doc = if is_draft {
        meta.draft_document.unwrap_or(meta.document)
    } else {
        meta.document
    };
    let doc = absolutize_document(doc, &base);
    (
        [(CONTENT_TYPE, "application/json; charset=utf-8"), (CACHE_CONTROL, "no-store, no-cache, must-revalidate")],
        Json(doc),
    ).into_response()
}

async fn public_image(State(state): State<AppState>, Path(file): Path<String>) -> Response {
    let Some(filename) = store::safe_filename(&file) else { return json_error(StatusCode::BAD_REQUEST, "invalid filename"); };
    let path = state.image_path(&filename);
    let bytes = match fs::read(&path).await {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return json_error(StatusCode::NOT_FOUND, "image not found"),
        Err(e) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, &format!("failed to read image: {e}")),
    };
    let mime = mime_guess::from_path(&filename).first_or_octet_stream();
    ([(CONTENT_TYPE, mime.as_ref().to_string()), (CACHE_CONTROL, "public, max-age=31536000, immutable".to_string())], bytes).into_response()
}
