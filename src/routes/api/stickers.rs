use axum::{
    Json, Router,
    extract::{Path, State},
    routing::get,
};

use crate::AppState;
use crate::error::AppError;
use crate::extractors::AuthUser;
use crate::models::emoji::GuildExpressionSourceGuildResponse;
use crate::models::sticker::GuildStickerMetadataResponse;
use crate::services::sticker_service;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/{sticker_id}/metadata", get(get_sticker_metadata))
        .route("/{sticker_id}/source", get(get_sticker_source))
}

async fn get_sticker_metadata(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(sticker_id): Path<String>,
) -> Result<Json<GuildStickerMetadataResponse>, AppError> {
    let meta = sticker_service::get_sticker_metadata(&state, &sticker_id, &auth.user_id).await?;
    Ok(Json(meta))
}

async fn get_sticker_source(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(sticker_id): Path<String>,
) -> Result<Json<GuildExpressionSourceGuildResponse>, AppError> {
    let source = sticker_service::get_sticker_source(&state, &sticker_id, &auth.user_id).await?;
    Ok(Json(source))
}
