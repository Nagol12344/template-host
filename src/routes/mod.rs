mod auth;
mod helpers;
mod metrics;
mod public;
mod templates;
mod ws;

use axum::routing::{get, post, put};
use axum::Router;
use tower_http::trace::TraceLayer;

use crate::store::AppState;

pub fn app(state: AppState) -> Router {
    Router::new()
        // Public / frontend
        .route("/", get(public::index))
        .route("/app.css", get(public::app_css))
        .route("/app.js", get(public::app_js))
        .route("/t/:file", get(public::public_template_json))
        .route("/i/:file", get(public::public_image))
        // Discord auth
        .route("/api/auth/discord/login", get(auth::discord_login))
        .route("/api/auth/discord/callback", get(auth::discord_callback))
        .route("/api/logout", post(auth::logout))
        .route("/api/me", get(auth::me))
        .route("/api/me/details", get(auth::me_details))
        // User/access management (management only)
        .route("/api/users", get(auth::list_users).post(auth::upsert_user_access))
        .route("/api/users/:id/access", put(auth::set_user_access))
        .route("/api/users/:id", axum::routing::delete(auth::delete_user))
        // Templates
        .route(
            "/api/templates",
            get(templates::list_templates).post(templates::create_template),
        )
        .route(
            "/api/templates/:slug",
            get(templates::get_template)
                .put(templates::put_template)
                .delete(templates::delete_template),
        )
        .route("/api/templates/:slug/publish", post(templates::publish_template))
        .route("/api/templates/:slug/rollback", post(templates::rollback_template))
        .route("/api/templates/:slug/images", post(templates::upload_image))
        .route("/api/proxy-image", get(templates::proxy_image))
        // Metrics / realtime
        .route("/api/metrics", get(metrics::get_metrics))
        .route("/api/ws", get(ws::ws_handler))
        .with_state(state)
        .layer(TraceLayer::new_for_http())
}
