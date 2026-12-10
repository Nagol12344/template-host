use axum::extract::{Path, Query, State};
use axum::http::header::{CACHE_CONTROL, LOCATION, SET_COOKIE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::Json;
use serde::{Deserialize, Serialize};

use crate::models::{AccessGrant, Session, User};
use crate::store::{new_id, new_token, now_secs, AppState};

use super::helpers::{
    base_url, clear_session_cookie, current_user, json_error, require_management, require_user,
    set_session_cookie,
};

#[derive(Serialize)]
pub struct MeResponse {
    pub authenticated: bool,
    pub username: Option<String>,
    pub discord_id: Option<String>,
    pub avatar: Option<String>,
    pub is_admin: bool,
    pub access: Option<AccessGrant>,
    pub discord_auth_configured: bool,
}

#[derive(Serialize)]
pub struct UserPublic {
    pub id: String,
    pub discord_id: String,
    pub username: String,
    pub avatar: Option<String>,
    pub access: AccessGrant,
    pub created_at: u64,
    pub last_login_at: u64,
}

#[derive(Deserialize)]
pub struct UpsertAccessPayload {
    pub discord_id: String,
    #[serde(default)]
    pub username: Option<String>,
    pub access: AccessGrant,
}

#[derive(Deserialize)]
pub struct SetAccessPayload {
    pub access: AccessGrant,
}

#[derive(Deserialize)]
pub struct DiscordCallbackQuery {
    pub code: Option<String>,
    pub state: Option<String>,
    pub error: Option<String>,
    pub error_description: Option<String>,
}

#[derive(Deserialize)]
struct DiscordTokenResponse {
    access_token: String,
    #[allow(dead_code)]
    token_type: Option<String>,
}

#[derive(Deserialize)]
struct DiscordUser {
    id: String,
    username: String,
    global_name: Option<String>,
    avatar: Option<String>,
}

fn user_public(u: &User) -> UserPublic {
    UserPublic {
        id: u.id.clone(),
        discord_id: u.discord_id.clone(),
        username: u.username.clone(),
        avatar: u.avatar.clone(),
        access: u.access.clone(),
        created_at: u.created_at,
        last_login_at: u.last_login_at,
    }
}

fn discord_avatar_url(discord_id: &str, avatar: &Option<String>) -> Option<String> {
    avatar.as_ref().map(|hash| {
        format!("https://cdn.discordapp.com/avatars/{discord_id}/{hash}.png")
    })
}

pub async fn me(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let user = current_user(&state, &headers).await;
    (
        [(CACHE_CONTROL, "no-store")],
        Json(MeResponse {
            authenticated: user.is_some(),
            username: user.as_ref().map(|u| u.username.clone()),
            discord_id: user.as_ref().map(|u| u.discord_id.clone()),
            avatar: user
                .as_ref()
                .and_then(|u| discord_avatar_url(&u.discord_id, &u.avatar)),
            is_admin: user
                .as_ref()
                .map(|u| u.access.is_management())
                .unwrap_or(false),
            access: user.as_ref().map(|u| u.access.clone()),
            discord_auth_configured: state.config.discord_configured(),
        }),
    )
        .into_response()
}

pub async fn me_details(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let user = match require_user(&state, &headers).await {
        Ok(u) => u,
        Err(e) => return e,
    };

    ([(CACHE_CONTROL, "no-store")], Json(user_public(&user))).into_response()
}

pub async fn discord_login(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !state.config.discord_configured() {
        return json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Discord auth is not configured (set DISCORD_CLIENT_ID and DISCORD_CLIENT_SECRET)",
        );
    }

    let client_id = state.config.discord_client_id.as_ref().unwrap();
    let redirect_uri = discord_redirect_uri(&state, &headers);

    let oauth_state = new_token();
    {
        let mut inner = state.inner.write().await;
        // cleanup old states
        let now = now_secs();
        inner.oauth_states.retain(|_, exp| *exp > now);
        inner
            .oauth_states
            .insert(oauth_state.clone(), now + 600);
    }

    let mut url = String::from("https://discord.com/oauth2/authorize?");
    url.push_str(&format!(
        "client_id={}&redirect_uri={}&response_type=code&scope=identify&state={}",
        url_encode(client_id),
        url_encode(&redirect_uri),
        url_encode(&oauth_state)
    ));

    Redirect::to(&url).into_response()
}

pub async fn discord_callback(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<DiscordCallbackQuery>,
) -> Response {
    if let Some(err) = q.error {
        let desc = q.error_description.unwrap_or_else(|| "Discord login failed".to_string());
        return json_error(
            StatusCode::UNAUTHORIZED,
            &format!("Discord auth error: {err}: {desc}"),
        );
    }

    let Some(code) = q.code else {
        return json_error(StatusCode::BAD_REQUEST, "missing code");
    };
    let Some(oauth_state) = q.state else {
        return json_error(StatusCode::BAD_REQUEST, "missing state");
    };

    // Validate state
    {
        let mut inner = state.inner.write().await;
        let now = now_secs();
        inner.oauth_states.retain(|_, exp| *exp > now);
        let Some(exp) = inner.oauth_states.remove(&oauth_state) else {
            return json_error(StatusCode::BAD_REQUEST, "invalid or expired login state");
        };
        if exp < now {
            return json_error(StatusCode::BAD_REQUEST, "expired login state");
        }
    }

    if !state.config.discord_configured() {
        return json_error(StatusCode::SERVICE_UNAVAILABLE, "Discord auth is not configured");
    }

    let client_id = state.config.discord_client_id.clone().unwrap();
    let client_secret = state.config.discord_client_secret.clone().unwrap();
    let redirect_uri = discord_redirect_uri(&state, &headers);

    // Exchange code for token
    let token = match exchange_discord_code(&client_id, &client_secret, &redirect_uri, &code).await {
        Ok(t) => t,
        Err(e) => return json_error(StatusCode::BAD_GATEWAY, &format!("Discord token exchange failed: {e}")),
    };

    // Fetch Discord user
    let discord_user = match fetch_discord_user(&token.access_token).await {
        Ok(u) => u,
        Err(e) => return json_error(StatusCode::BAD_GATEWAY, &format!("Failed to fetch Discord user: {e}")),
    };

    let display_name = discord_user
        .global_name
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| discord_user.username.clone());

    let mut inner = state.inner.write().await;
    let is_config_admin = state.config.is_admin_discord_id(&discord_user.id);
    let no_users_yet = inner.users.users.is_empty();

    let user_id = if let Some(existing) = inner
        .users
        .users
        .iter_mut()
        .find(|u| u.discord_id == discord_user.id)
    {
        existing.username = display_name.clone();
        existing.avatar = discord_user.avatar.clone();
        existing.last_login_at = now_secs();
        if is_config_admin {
            existing.access = AccessGrant::Management;
        }
        existing.id.clone()
    } else {
        // New user: allow if config admin, or first user bootstrap.
        let access = if is_config_admin || no_users_yet {
            AccessGrant::Management
        } else {
            return json_error(
                StatusCode::FORBIDDEN,
                "No access. Ask an admin to grant your Discord account access.",
            );
        };

        let user = User {
            id: new_id(),
            discord_id: discord_user.id.clone(),
            username: display_name.clone(),
            avatar: discord_user.avatar.clone(),
            access,
            created_at: now_secs(),
            last_login_at: now_secs(),
        };
        let id = user.id.clone();
        inner.users.users.push(user);
        id
    };

    let session_token = new_token();
    inner.sessions.sessions.push(Session {
        token: session_token.clone(),
        user_id,
        created_at: now_secs(),
    });
    drop(inner);

    if state.save_users().await.is_err() {
        return json_error(StatusCode::INTERNAL_SERVER_ERROR, "failed to save users");
    }
    if state.save_sessions().await.is_err() {
        return json_error(StatusCode::INTERNAL_SERVER_ERROR, "failed to save session");
    }

    let mut out_headers = HeaderMap::new();
    out_headers.insert(SET_COOKIE, set_session_cookie(&session_token));
    out_headers.insert(LOCATION, HeaderValue::from_static("/"));
    (StatusCode::FOUND, out_headers).into_response()
}

pub async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Some(token) = super::helpers::get_cookie(&headers, "session") {
        let mut inner = state.inner.write().await;
        inner.sessions.sessions.retain(|s| s.token != token);
        drop(inner);
        let _ = state.save_sessions().await;
    }

    let mut out = HeaderMap::new();
    out.insert(SET_COOKIE, clear_session_cookie());
    out.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    (StatusCode::OK, out, Json(serde_json::json!({ "ok": true }))).into_response()
}

pub async fn list_users(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(e) = require_management(&state, &headers).await {
        return e;
    }

    let inner = state.inner.read().await;
    let mut users: Vec<UserPublic> = inner.users.users.iter().map(user_public).collect();
    users.sort_by(|a, b| {
        b.access
            .is_management()
            .cmp(&a.access.is_management())
            .then(a.username.to_lowercase().cmp(&b.username.to_lowercase()))
    });

    ([(CACHE_CONTROL, "no-store")], Json(users)).into_response()
}

pub async fn upsert_user_access(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<UpsertAccessPayload>,
) -> Response {
    if let Err(e) = require_management(&state, &headers).await {
        return e;
    }

    let discord_id = payload.discord_id.trim().to_string();
    if discord_id.is_empty() || !discord_id.chars().all(|c| c.is_ascii_digit()) {
        return json_error(StatusCode::BAD_REQUEST, "discord_id must be a numeric Discord user ID");
    }

    if let Err(e) = validate_access_grant(&state, &payload.access).await {
        return e;
    }

    let mut inner = state.inner.write().await;
    if let Some(existing) = inner.users.users.iter_mut().find(|u| u.discord_id == discord_id) {
        existing.access = payload.access.clone();
        if let Some(name) = payload.username.filter(|s| !s.trim().is_empty()) {
            existing.username = name;
        }
        let out = user_public(existing);
        drop(inner);
        if state.save_users().await.is_err() {
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, "failed to save users");
        }
        return (StatusCode::OK, [(CACHE_CONTROL, "no-store")], Json(out)).into_response();
    }

    let user = User {
        id: new_id(),
        discord_id,
        username: payload
            .username
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "Pending Discord user".to_string()),
        avatar: None,
        access: payload.access,
        created_at: now_secs(),
        last_login_at: 0,
    };
    inner.users.users.push(user.clone());
    drop(inner);

    if state.save_users().await.is_err() {
        return json_error(StatusCode::INTERNAL_SERVER_ERROR, "failed to save users");
    }

    (
        StatusCode::CREATED,
        [(CACHE_CONTROL, "no-store")],
        Json(user_public(&user)),
    )
        .into_response()
}

pub async fn set_user_access(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(payload): Json<SetAccessPayload>,
) -> Response {
    let actor = match require_management(&state, &headers).await {
        Ok(u) => u,
        Err(e) => return e,
    };

    if let Err(e) = validate_access_grant(&state, &payload.access).await {
        return e;
    }

    let mut inner = state.inner.write().await;
    let Some(user_index) = inner.users.users.iter().position(|u| u.id == id) else {
        return json_error(StatusCode::NOT_FOUND, "user not found");
    };

    // Prevent an admin from accidentally locking themselves out.
    if inner.users.users[user_index].id == actor.id && !payload.access.is_management() {
        let other_management = inner.users.users.iter().any(|u| {
            u.id != actor.id
                && (u.access.is_management() || state.config.is_admin_discord_id(&u.discord_id))
        });
        if !other_management {
            return json_error(
                StatusCode::BAD_REQUEST,
                "cannot remove your own management access while you are the only manager",
            );
        }
    }

    inner.users.users[user_index].access = payload.access;
    let out = user_public(&inner.users.users[user_index]);
    drop(inner);

    if state.save_users().await.is_err() {
        return json_error(StatusCode::INTERNAL_SERVER_ERROR, "failed to save users");
    }

    (StatusCode::OK, [(CACHE_CONTROL, "no-store")], Json(out)).into_response()
}

pub async fn delete_user(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let actor = match require_management(&state, &headers).await {
        Ok(u) => u,
        Err(e) => return e,
    };

    if actor.id == id {
        return json_error(StatusCode::BAD_REQUEST, "cannot delete your own account");
    }

    let mut inner = state.inner.write().await;
    let before = inner.users.users.len();
    inner.users.users.retain(|u| u.id != id);
    if inner.users.users.len() == before {
        return json_error(StatusCode::NOT_FOUND, "user not found");
    }
    inner.sessions.sessions.retain(|s| s.user_id != id);
    drop(inner);

    if state.save_users().await.is_err() {
        return json_error(StatusCode::INTERNAL_SERVER_ERROR, "failed to save users");
    }
    let _ = state.save_sessions().await;

    (
        StatusCode::OK,
        [(CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({ "ok": true })),
    )
        .into_response()
}

async fn validate_access_grant(state: &AppState, access: &AccessGrant) -> Result<(), Response> {
    if let AccessGrant::Template { slug } = access {
        let slug_norm = crate::store::sanitize_slug(slug)
            .ok_or_else(|| json_error(StatusCode::BAD_REQUEST, "invalid template slug in access grant"))?;
        let path = state.template_path(&slug_norm);
        if !path.exists() {
            return Err(json_error(
                StatusCode::BAD_REQUEST,
                &format!("template '{}' does not exist (create it first, then grant access)", slug_norm),
            ));
        }
    }
    Ok(())
}

fn discord_redirect_uri(state: &AppState, headers: &HeaderMap) -> String {
    if let Some(v) = &state.config.discord_redirect_uri {
        return v.clone();
    }
    format!("{}/api/auth/discord/callback", base_url(state, headers))
}

async fn exchange_discord_code(
    client_id: &str,
    client_secret: &str,
    redirect_uri: &str,
    code: &str,
) -> Result<DiscordTokenResponse, String> {
    let client = reqwest::Client::new();
    let body = format!(
        "client_id={}&client_secret={}&grant_type=authorization_code&code={}&redirect_uri={}",
        url_encode(client_id),
        url_encode(client_secret),
        url_encode(code),
        url_encode(redirect_uri),
    );

    let resp = client
        .post("https://discord.com/api/oauth2/token")
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(body)
        .send()
        .await
        .map_err(|e| e.to_string())?;

    let status = resp.status();
    let text = resp.text().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!("HTTP {status}: {text}"));
    }

    serde_json::from_str::<DiscordTokenResponse>(&text).map_err(|e| format!("{e}: {text}"))
}

async fn fetch_discord_user(access_token: &str) -> Result<DiscordUser, String> {
    let client = reqwest::Client::new();
    let resp = client
        .get("https://discord.com/api/users/@me")
        .bearer_auth(access_token)
        .send()
        .await
        .map_err(|e| e.to_string())?;

    let status = resp.status();
    let text = resp.text().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!("HTTP {status}: {text}"));
    }
    serde_json::from_str::<DiscordUser>(&text).map_err(|e| format!("{e}: {text}"))
}

fn url_encode(s: &str) -> String {
    // Minimal percent-encoding for query/form components.
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push_str("%20"),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}
