use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::StatusCode,
    routing::{get, patch, post},
};

use crate::AppState;
use crate::constants::limits::{MAX_EMOJI_BODY_BYTES, MAX_EMOJI_BULK_BODY_BYTES};
use crate::error::AppError;
use crate::extractors::{AppJson, AuditReason, AuthUser};
use crate::models::emoji::{
    BulkCreateGuildEmojiRequest, BulkCreateGuildEmojiResponse, CloneGuildEmojiRequest,
    CreateGuildEmojiRequest, DeleteGuildEmojiQuery, GuildEmoji, GuildEmojiWithUser,
    UpdateGuildEmojiRequest,
};
use crate::services::emoji_service;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/",
            get(list_guild_emojis)
                .post(create_guild_emoji)
                .layer(DefaultBodyLimit::max(MAX_EMOJI_BODY_BYTES)),
        )
        .route(
            "/bulk",
            post(bulk_create_guild_emojis).layer(DefaultBodyLimit::max(MAX_EMOJI_BULK_BODY_BYTES)),
        )
        .route("/clone", post(clone_guild_emoji))
        .route(
            "/{emoji_id}",
            patch(update_guild_emoji).delete(delete_guild_emoji),
        )
}

async fn list_guild_emojis(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(guild_id): Path<String>,
) -> Result<Json<Vec<GuildEmojiWithUser>>, AppError> {
    let emojis = emoji_service::list_guild_emojis(&state, &guild_id, &auth.user_id).await?;
    Ok(Json(emojis))
}

async fn create_guild_emoji(
    State(state): State<AppState>,
    auth: AuthUser,
    audit_reason: AuditReason,
    Path(guild_id): Path<String>,
    AppJson(payload): AppJson<CreateGuildEmojiRequest>,
) -> Result<Json<GuildEmoji>, AppError> {
    let emoji = emoji_service::create_emoji(
        &state,
        &guild_id,
        &auth.user_id,
        payload,
        audit_reason.as_deref(),
    )
    .await?;
    Ok(Json(emoji))
}

async fn bulk_create_guild_emojis(
    State(state): State<AppState>,
    auth: AuthUser,
    audit_reason: AuditReason,
    Path(guild_id): Path<String>,
    AppJson(payload): AppJson<BulkCreateGuildEmojiRequest>,
) -> Result<Json<BulkCreateGuildEmojiResponse>, AppError> {
    let res = emoji_service::bulk_create_emojis(
        &state,
        &guild_id,
        &auth.user_id,
        payload,
        audit_reason.as_deref(),
    )
    .await?;
    Ok(Json(res))
}

async fn clone_guild_emoji(
    State(state): State<AppState>,
    auth: AuthUser,
    audit_reason: AuditReason,
    Path(guild_id): Path<String>,
    AppJson(payload): AppJson<CloneGuildEmojiRequest>,
) -> Result<Json<GuildEmoji>, AppError> {
    let emoji = emoji_service::clone_emoji(
        &state,
        &guild_id,
        &auth.user_id,
        payload,
        audit_reason.as_deref(),
    )
    .await?;
    Ok(Json(emoji))
}

async fn update_guild_emoji(
    State(state): State<AppState>,
    auth: AuthUser,
    audit_reason: AuditReason,
    Path((guild_id, emoji_id)): Path<(String, String)>,
    AppJson(payload): AppJson<UpdateGuildEmojiRequest>,
) -> Result<Json<GuildEmoji>, AppError> {
    let emoji = emoji_service::update_emoji(
        &state,
        &guild_id,
        &emoji_id,
        &auth.user_id,
        payload,
        audit_reason.as_deref(),
    )
    .await?;
    Ok(Json(emoji))
}

async fn delete_guild_emoji(
    State(state): State<AppState>,
    auth: AuthUser,
    audit_reason: AuditReason,
    Path((guild_id, emoji_id)): Path<(String, String)>,
    Query(_query): Query<DeleteGuildEmojiQuery>,
) -> Result<StatusCode, AppError> {
    emoji_service::delete_emoji(
        &state,
        &guild_id,
        &emoji_id,
        &auth.user_id,
        audit_reason.as_deref(),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}
