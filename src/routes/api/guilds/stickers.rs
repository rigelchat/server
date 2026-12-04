use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::StatusCode,
    routing::{get, patch, post},
};

use crate::AppState;
use crate::constants::limits::{MAX_STICKER_BODY_BYTES, MAX_STICKER_BULK_BODY_BYTES};
use crate::error::AppError;
use crate::extractors::{AppJson, AuditReason, AuthUser};
use crate::models::sticker::{
    BulkCreateGuildStickerRequest, BulkCreateGuildStickerResponse, CloneGuildStickerRequest,
    CreateGuildStickerRequest, DeleteGuildStickerQuery, GuildSticker, GuildStickerWithUser,
    UpdateGuildStickerRequest,
};
use crate::services::sticker_service;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/",
            get(list_guild_stickers)
                .post(create_guild_sticker)
                .layer(DefaultBodyLimit::max(MAX_STICKER_BODY_BYTES)),
        )
        .route(
            "/bulk",
            post(bulk_create_guild_stickers)
                .layer(DefaultBodyLimit::max(MAX_STICKER_BULK_BODY_BYTES)),
        )
        .route("/clone", post(clone_guild_sticker))
        .route(
            "/{sticker_id}",
            patch(update_guild_sticker).delete(delete_guild_sticker),
        )
}

async fn list_guild_stickers(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(guild_id): Path<String>,
) -> Result<Json<Vec<GuildStickerWithUser>>, AppError> {
    let stickers = sticker_service::list_guild_stickers(&state, &guild_id, &auth.user_id).await?;
    Ok(Json(stickers))
}

async fn create_guild_sticker(
    State(state): State<AppState>,
    auth: AuthUser,
    audit_reason: AuditReason,
    Path(guild_id): Path<String>,
    AppJson(payload): AppJson<CreateGuildStickerRequest>,
) -> Result<Json<GuildSticker>, AppError> {
    let sticker = sticker_service::create_sticker(
        &state,
        &guild_id,
        &auth.user_id,
        payload,
        audit_reason.as_deref(),
    )
    .await?;
    Ok(Json(sticker))
}

async fn bulk_create_guild_stickers(
    State(state): State<AppState>,
    auth: AuthUser,
    audit_reason: AuditReason,
    Path(guild_id): Path<String>,
    AppJson(payload): AppJson<BulkCreateGuildStickerRequest>,
) -> Result<Json<BulkCreateGuildStickerResponse>, AppError> {
    let res = sticker_service::bulk_create_stickers(
        &state,
        &guild_id,
        &auth.user_id,
        payload,
        audit_reason.as_deref(),
    )
    .await?;
    Ok(Json(res))
}

async fn clone_guild_sticker(
    State(state): State<AppState>,
    auth: AuthUser,
    audit_reason: AuditReason,
    Path(guild_id): Path<String>,
    AppJson(payload): AppJson<CloneGuildStickerRequest>,
) -> Result<Json<GuildSticker>, AppError> {
    let sticker = sticker_service::clone_sticker(
        &state,
        &guild_id,
        &auth.user_id,
        payload,
        audit_reason.as_deref(),
    )
    .await?;
    Ok(Json(sticker))
}

async fn update_guild_sticker(
    State(state): State<AppState>,
    auth: AuthUser,
    audit_reason: AuditReason,
    Path((guild_id, sticker_id)): Path<(String, String)>,
    AppJson(payload): AppJson<UpdateGuildStickerRequest>,
) -> Result<Json<GuildSticker>, AppError> {
    let sticker = sticker_service::update_sticker(
        &state,
        &guild_id,
        &sticker_id,
        &auth.user_id,
        payload,
        audit_reason.as_deref(),
    )
    .await?;
    Ok(Json(sticker))
}

async fn delete_guild_sticker(
    State(state): State<AppState>,
    auth: AuthUser,
    audit_reason: AuditReason,
    Path((guild_id, sticker_id)): Path<(String, String)>,
    Query(query): Query<DeleteGuildStickerQuery>,
) -> Result<StatusCode, AppError> {
    sticker_service::delete_sticker(
        &state,
        &guild_id,
        &sticker_id,
        &auth.user_id,
        query.purge.unwrap_or(false),
        audit_reason.as_deref(),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}
