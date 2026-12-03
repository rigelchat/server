use axum::{
    Json, Router,
    extract::{Path, State},
    routing::get,
};

use crate::AppState;
use crate::error::AppError;
use crate::extractors::AuthUser;
use crate::models::emoji::{GuildEmojiMetadataResponse, GuildExpressionSourceGuildResponse};
use crate::services::emoji_service;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/{emoji_id}/metadata", get(get_emoji_metadata))
        .route("/{emoji_id}/source", get(get_emoji_source))
}

async fn get_emoji_metadata(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(emoji_id): Path<String>,
) -> Result<Json<GuildEmojiMetadataResponse>, AppError> {
    let meta = emoji_service::get_emoji_metadata(&state, &emoji_id, &auth.user_id).await?;
    Ok(Json(meta))
}

async fn get_emoji_source(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(emoji_id): Path<String>,
) -> Result<Json<GuildExpressionSourceGuildResponse>, AppError> {
    let source = emoji_service::get_emoji_source(&state, &emoji_id, &auth.user_id).await?;
    Ok(Json(source))
}
