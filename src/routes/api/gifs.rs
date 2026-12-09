use axum::{
    Json, Router,
    extract::{Query, Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode},
    middleware::{self, Next},
    response::Response,
    routing::{get, post},
};

use crate::AppState;
use crate::error::AppError;
use crate::extractors::{AppJson, AuthUser};
use crate::models::rest::gifs::{
    GifFeaturedResponse, GifLocaleQuery, GifRegisterShareRequest, GifResponse, GifSearchQuery,
};
use crate::services::gif_service;

const HEADER_DEPRECATION: HeaderName = HeaderName::from_static("deprecation");
const HEADER_LINK: HeaderName = HeaderName::from_static("link");
const HEADER_WARNING: HeaderName = HeaderName::from_static("warning");
const DEPRECATION_WARNING_VALUE: &str = "299 - \"Use /gifs/* instead - these vendor-specific paths are deprecated and will be removed.\"";

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/search", get(search))
        .route("/featured", get(featured))
        .route("/trending", get(trending))
        .route("/suggest", get(suggest))
        .route("/register-share", post(register_share))
}

pub fn deprecated_router() -> Router<AppState> {
    Router::new()
        .route("/search", get(search))
        .route("/featured", get(featured))
        .route("/trending-gifs", get(trending))
        .route("/suggest", get(suggest))
        .route("/register-share", post(register_share))
        .layer(middleware::from_fn(deprecation_headers_middleware))
}

async fn deprecation_headers_middleware(req: Request, next: Next) -> Response {
    let mut resp = next.run(req).await;
    let headers = resp.headers_mut();
    headers.insert(HEADER_DEPRECATION, HeaderValue::from_static("true"));
    headers.insert(
        HEADER_LINK,
        HeaderValue::from_static("</gifs>; rel=\"successor-version\""),
    );
    headers.insert(
        HEADER_WARNING,
        HeaderValue::from_static(DEPRECATION_WARNING_VALUE),
    );
    resp
}

fn country_from_headers(headers: &HeaderMap) -> String {
    let cf_country = headers.get("cf-ipcountry").and_then(|v| v.to_str().ok());
    gif_service::normalize_country(cf_country)
}

async fn search(
    State(state): State<AppState>,
    auth: AuthUser,
    headers: HeaderMap,
    Query(query): Query<GifSearchQuery>,
) -> Result<Json<Vec<GifResponse>>, AppError> {
    let country = country_from_headers(&headers);
    let results = gif_service::search_gifs(
        &state,
        auth.is_bot,
        &query.q,
        query.locale.as_deref(),
        &country,
    )
    .await?;
    Ok(Json(results))
}

async fn featured(
    State(state): State<AppState>,
    auth: AuthUser,
    headers: HeaderMap,
    Query(query): Query<GifLocaleQuery>,
) -> Result<Json<GifFeaturedResponse>, AppError> {
    let country = country_from_headers(&headers);
    let results =
        gif_service::featured_gifs(&state, auth.is_bot, query.locale.as_deref(), &country).await?;
    Ok(Json(results))
}

async fn trending(
    State(state): State<AppState>,
    auth: AuthUser,
    headers: HeaderMap,
    Query(query): Query<GifLocaleQuery>,
) -> Result<Json<Vec<GifResponse>>, AppError> {
    let country = country_from_headers(&headers);
    let results =
        gif_service::trending_gifs(&state, auth.is_bot, query.locale.as_deref(), &country).await?;
    Ok(Json(results))
}

async fn suggest(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(query): Query<GifSearchQuery>,
) -> Result<Json<Vec<String>>, AppError> {
    let suggestions =
        gif_service::suggest_gifs(&state, auth.is_bot, &query.q, query.locale.as_deref()).await?;
    Ok(Json(suggestions))
}

async fn register_share(
    State(state): State<AppState>,
    auth: AuthUser,
    headers: HeaderMap,
    AppJson(payload): AppJson<GifRegisterShareRequest>,
) -> Result<StatusCode, AppError> {
    let country = country_from_headers(&headers);
    gif_service::register_share(&state, auth.is_bot, payload, &country).await?;
    Ok(StatusCode::NO_CONTENT)
}
