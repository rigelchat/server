pub mod cli;
pub mod config;
pub mod constants;
pub mod db;
pub mod error;
pub mod extractors;
pub mod gateway;
pub mod metrics;
pub mod models;
pub mod rate_limit;
pub mod routes;
pub mod services;
pub mod settings;
pub mod state;
pub mod tui;
pub mod utils;

use axum::{Router, http::HeaderValue};
use tower_http::{
    cors::{AllowOrigin, Any as CorsAny, CorsLayer},
    services::ServeDir,
    trace::TraceLayer,
};

use crate::state::AppState;

pub fn build_app(state: AppState) -> Router {
    let cors = if state.config.cors_allowed_origins.is_empty()
        || state.config.cors_allowed_origins.iter().any(|o| o == "*")
    {
        CorsLayer::new()
            .allow_origin(CorsAny)
            .allow_methods(CorsAny)
            .allow_headers(CorsAny)
    } else {
        let origins: Vec<HeaderValue> = state
            .config
            .cors_allowed_origins
            .iter()
            .filter_map(|o| match o.parse::<HeaderValue>() {
                Ok(val) => Some(val),
                Err(err) => {
                    tracing::warn!(origin = %o, error = %err, "Ignoring invalid CORS origin");
                    None
                }
            })
            .collect();
        CorsLayer::new()
            .allow_origin(AllowOrigin::list(origins))
            .allow_methods(CorsAny)
            .allow_headers(CorsAny)
    };

    let limiter = rate_limit::RateLimiter::new();
    let http_metrics = state.metrics.clone();

    Router::new()
        .nest_service("/static/embed/avatars", ServeDir::new("static/avatars"))
        .nest_service("/static", ServeDir::new("static"))
        .merge(routes::router())
        .route("/gateway", axum::routing::get(gateway::handler))
        .route(
            metrics::INTERNAL_METRICS_PATH,
            axum::routing::get(metrics::handler),
        )
        .route(
            services::admin::live_sync::INTERNAL_ADMIN_SYNC_PATH,
            axum::routing::post(admin_sync_handler),
        )
        .layer(axum::middleware::from_fn_with_state(
            limiter,
            rate_limit::middleware,
        ))
        .layer(axum::middleware::from_fn_with_state(
            http_metrics,
            metrics::http_middleware,
        ))
        .layer(cors)
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

async fn admin_sync_handler(
    axum::extract::State(state): axum::extract::State<AppState>,
    headers: axum::http::HeaderMap,
    extractors::AppJson(event): extractors::AppJson<services::admin::live_sync::AdminSyncEvent>,
) -> Result<axum::http::StatusCode, error::AppError> {
    let token = headers
        .get(services::admin::live_sync::INTERNAL_ADMIN_HEADER)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(error::AppError::unauthorized)?;

    if !services::admin::live_sync::verify_admin_sync_token(&state.config.auth_secret, token) {
        return Err(error::AppError::unauthorized());
    }

    services::admin::live_sync::apply_event(&state, event).await;
    Ok(axum::http::StatusCode::NO_CONTENT)
}
