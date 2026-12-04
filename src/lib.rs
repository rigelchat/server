pub mod cache;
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

use std::net::SocketAddr;
use std::time::Duration;

use axum::{
    Router,
    body::{Body, Bytes},
    extract::{ConnectInfo, DefaultBodyLimit, State},
    http::{HeaderMap, HeaderValue, Request, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use tower_http::{
    compression::CompressionLayer,
    cors::{AllowOrigin, Any as CorsAny, CorsLayer},
    services::ServeDir,
    trace::TraceLayer,
};

use axum::http::Method;

use crate::constants::limits::{ATTACHMENT_REQUEST_TIMEOUT_SECS, MAX_HTTP_BODY_BYTES};
use crate::state::AppState;

const HTTP_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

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

    let rl_state = rate_limit::RateLimitMiddlewareState {
        limiter: rate_limit::RateLimiter::new(),
        config: state.config.clone(),
    };
    let http_metrics = state.metrics.clone();

    let compressed_routes = Router::new()
        .nest_service("/static/embed/avatars", ServeDir::new("static/avatars"))
        .nest_service("/static", ServeDir::new("static"))
        .merge(routes::router())
        .layer(CompressionLayer::new());

    let public_routes = Router::new()
        .merge(compressed_routes)
        .nest("/media", routes::media::router())
        .route("/gateway", axum::routing::get(gateway::handler))
        .layer(cors);

    // Keep internal control/metrics routes outside permissive CORS layers and gated to loopback.
    let internal_routes = Router::new()
        .route(
            metrics::INTERNAL_METRICS_PATH,
            axum::routing::get(metrics::handler),
        )
        .route(
            services::admin::live_sync::INTERNAL_ADMIN_SYNC_PATH,
            axum::routing::post(admin_sync_handler),
        );

    Router::new()
        .merge(public_routes)
        .merge(internal_routes)
        .layer(DefaultBodyLimit::max(MAX_HTTP_BODY_BYTES))
        .layer(axum::middleware::from_fn(security_and_timeout_middleware))
        .layer(axum::middleware::from_fn_with_state(
            rl_state,
            rate_limit::middleware,
        ))
        .layer(axum::middleware::from_fn_with_state(
            http_metrics,
            metrics::http_middleware,
        ))
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

async fn security_and_timeout_middleware(req: Request<Body>, next: Next) -> Response {
    let path = req.uri().path().to_string();

    if path.starts_with("/static/") && path.split('/').any(|seg| seg.starts_with('.')) {
        return StatusCode::NOT_FOUND.into_response();
    }

    let is_gateway = path == "/gateway";
    let timeout = if is_attachment_streaming_request(&req) {
        Duration::from_secs(ATTACHMENT_REQUEST_TIMEOUT_SECS)
    } else {
        HTTP_REQUEST_TIMEOUT
    };
    let mut resp = if is_gateway {
        next.run(req).await
    } else {
        match tokio::time::timeout(timeout, next.run(req)).await {
            Ok(r) => r,
            Err(_) => {
                return error::AppError::service_unavailable("Request timed out.").into_response();
            }
        }
    };

    let headers = resp.headers_mut();
    headers
        .entry(header::X_CONTENT_TYPE_OPTIONS)
        .or_insert_with(|| HeaderValue::from_static("nosniff"));
    headers
        .entry(header::X_FRAME_OPTIONS)
        .or_insert_with(|| HeaderValue::from_static("DENY"));
    headers
        .entry(header::REFERRER_POLICY)
        .or_insert_with(|| HeaderValue::from_static("no-referrer"));

    if path.starts_with("/static/") {
        headers
            .entry(header::CONTENT_SECURITY_POLICY)
            .or_insert_with(|| HeaderValue::from_static("sandbox; default-src 'none'"));
        if path.starts_with("/static/emoji/") {
            headers
                .entry(header::CACHE_CONTROL)
                .or_insert_with(|| HeaderValue::from_static("public, max-age=86400, immutable"));
        }
    } else if path.starts_with("/api/auth/")
        || path.starts_with("/api/v9/auth/")
        || path.starts_with("/api/users/@me")
        || path.starts_with("/api/v9/users/@me")
    {
        headers
            .entry(header::CACHE_CONTROL)
            .or_insert_with(|| HeaderValue::from_static("no-store"));
    }

    resp
}

async fn admin_sync_handler(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode, error::AppError> {
    if !addr.ip().is_loopback() {
        return Err(error::AppError::access_denied());
    }

    let token = headers
        .get(services::admin::live_sync::INTERNAL_ADMIN_HEADER)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(error::AppError::unauthorized)?;

    if !services::admin::live_sync::verify_admin_sync_token(&state.config.auth_secret, token) {
        return Err(error::AppError::unauthorized());
    }

    let event: services::admin::live_sync::AdminSyncEvent =
        serde_json::from_slice(&body).map_err(|err| {
            error::AppError::validation(
                "root",
                error::ValidationCode::InvalidFormat,
                format!("Invalid admin sync payload: {err}"),
            )
        })?;

    services::admin::live_sync::apply_event(&state, event).await;
    Ok(StatusCode::NO_CONTENT)
}

fn is_attachment_streaming_request(req: &Request<Body>) -> bool {
    let path = req.uri().path();
    if path.starts_with("/media/attachments/") {
        return true;
    }
    let method = req.method();
    if !matches!(*method, Method::POST | Method::PATCH) {
        return false;
    }
    req.headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.to_ascii_lowercase().starts_with("multipart/form-data"))
}
