use std::collections::BTreeMap;

use axum::extract::State;
use axum::http::header::CACHE_CONTROL;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Serialize;

use crate::models::Metrics;
use crate::store::{list_template_metas, AppState};

use super::helpers::{json_error, require_user};

#[derive(Serialize)]
pub struct MetricsResponse {
    pub metrics: Metrics,
    pub template_updates: BTreeMap<String, u64>,
}

pub async fn get_metrics(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let user = match require_user(&state, &headers).await {
        Ok(u) => u,
        Err(e) => return e,
    };
    if !user.access.can_manage_all_templates() {
        return json_error(
            axum::http::StatusCode::FORBIDDEN,
            "all-templates or management access required",
        );
    }

    let metas = list_template_metas(&state.data_dir).unwrap_or_default();
    let mut template_updates = BTreeMap::new();
    for m in &metas {
        template_updates.insert(m.slug.clone(), m.updated_at);
    }

    let inner = state.inner.read().await;
    let metrics = inner.metrics.clone();
    drop(inner);

    (
        [(CACHE_CONTROL, "no-store")],
        Json(MetricsResponse {
            metrics,
            template_updates,
        }),
    )
        .into_response()
}
