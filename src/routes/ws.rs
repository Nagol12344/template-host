use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use tokio::fs;

use crate::models::{AccessGrant, TemplateDocument};
use crate::store::{
    collect_referenced_owned, load_template_meta, normalize_document, now_secs, sanitize_slug,
    save_template_meta, AppState,
};

use super::helpers::require_user;

pub async fn ws_handler(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    let user = match require_user(&state, &headers).await {
        Ok(u) => u,
        Err(e) => return e,
    };

    ws.on_upgrade(move |socket| ws_connection(socket, state, user.username, user.access))
}

async fn ws_connection(
    mut socket: WebSocket,
    state: AppState,
    username: String,
    access: AccessGrant,
) {
    let mut rx = state.ws_tx.subscribe();
    let hello = serde_json::json!({
        "type": "hello",
        "user": username,
        "at": now_secs()
    });
    let _ = socket.send(Message::Text(hello.to_string())).await;

    state.broadcast_ws(serde_json::json!({
        "type": "presence",
        "kind": "join",
        "by": username,
        "at": now_secs()
    }));

    loop {
        tokio::select! {
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => {
                        handle_ws_text(&state, &username, &access, &text).await;
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(_)) => {}
                    Some(Err(_)) => break,
                }
            }
            outgoing = rx.recv() => {
                match outgoing {
                    Ok(text) => {
                        if socket.send(Message::Text(text)).await.is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    }

    state.broadcast_ws(serde_json::json!({
        "type": "presence",
        "kind": "leave",
        "by": username,
        "at": now_secs()
    }));
}

async fn handle_ws_text(state: &AppState, username: &str, access: &AccessGrant, text: &str) {
    let Ok(mut v) = serde_json::from_str::<serde_json::Value>(text) else {
        return;
    };

    let msg_type = v
        .get("type")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();

    if msg_type == "editing" || msg_type == "cursor" || msg_type == "presence" {
        // Only relay if the user has access to the referenced template (if provided).
        if let Some(slug) = v.get("slug").and_then(|x| x.as_str()) {
            let Some(slug) = sanitize_slug(slug) else { return; };
            if !access.can_access_template(&slug) {
                return;
            }
        } else if !access.can_manage_all_templates() {
            // Template-scoped users must include a slug.
            return;
        }

        if let Some(obj) = v.as_object_mut() {
            obj.insert(
                "by".to_string(),
                serde_json::Value::String(username.to_string()),
            );
            obj.insert("at".to_string(), serde_json::json!(now_secs()));
        }
        state.broadcast_ws(v);
        return;
    }

    if msg_type == "draft_update" {
        handle_draft_update(state, username, access, &v).await;
    }
}

async fn handle_draft_update(
    state: &AppState,
    username: &str,
    access: &AccessGrant,
    v: &serde_json::Value,
) {
    let slug = v
        .get("slug")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let Some(slug) = sanitize_slug(&slug) else {
        return;
    };

    if !access.can_access_template(&slug) {
        return;
    }

    let title = v
        .get("title")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_string();

    let Some(doc_val) = v.get("document").cloned() else {
        return;
    };
    let Ok(doc) = serde_json::from_value::<TemplateDocument>(doc_val) else {
        return;
    };
    let doc = normalize_document(doc);

    let canvas_page_url = v
        .get("canvas_page_url")
        .and_then(|x| x.as_str())
        .map(|s| s.to_string())
        .filter(|s| !s.trim().is_empty());
    let canvas_image_url = v
        .get("canvas_image_url")
        .and_then(|x| x.as_str())
        .map(|s| s.to_string())
        .filter(|s| !s.trim().is_empty());

    let _guard = state.template_lock.lock().await;
    let mut meta = match load_template_meta(&state.data_dir, &slug) {
        Ok(m) => m,
        Err(_) => return,
    };

    let old_owned = meta.owned_images.clone();
    let old_draft = meta
        .draft_document
        .clone()
        .unwrap_or_else(|| meta.document.clone());
    let old_published = meta.document.clone();
    let referenced_old_draft = collect_referenced_owned(&old_draft, &old_owned);
    let referenced_new_draft = collect_referenced_owned(&doc, &old_owned);
    let referenced_published = collect_referenced_owned(&old_published, &old_owned);

    if !title.is_empty() {
        meta.title = title;
    }
    meta.draft_document = Some(doc.clone());
    meta.canvas_page_url = canvas_page_url;
    meta.canvas_image_url = canvas_image_url;
    meta.updated_at = now_secs();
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

    if save_template_meta(&state.data_dir, &meta).is_err() {
        return;
    }
    drop(_guard);

    state.broadcast_ws(serde_json::json!({
        "type": "draft_update",
        "slug": meta.slug,
        "title": meta.title,
        "draft_document": meta.draft_document,
        "canvas_page_url": meta.canvas_page_url,
        "canvas_image_url": meta.canvas_image_url,
        "updated_at": meta.updated_at,
        "published_at": meta.published_at,
        "by": username,
        "at": now_secs()
    }));
}
