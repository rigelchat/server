use axum::{
    Json, Router,
    body::Bytes,
    extract::{Path, State},
    http::StatusCode,
    routing::get,
};

use crate::error::AppError;
use crate::extractors::{AuditReason, AuthUser};
use crate::models::ban::GuildBanResponse;
use crate::models::rest::bans::CreateGuildBanRequest;
use crate::services::ban_service;
use crate::state::AppState;

/// Guild ban management routes under `/guilds/{guild_id}/bans`.
pub fn router() -> Router<AppState> {
    Router::new().route("/", get(list_bans)).route(
        "/{user_id}",
        get(get_ban).put(ban_member).delete(unban_member),
    )
}

/// Lists active bans for a guild.
async fn list_bans(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(guild_id): Path<String>,
) -> Result<Json<Vec<GuildBanResponse>>, AppError> {
    let bans = ban_service::list_bans(&state, &guild_id, &auth.user_id).await?;
    Ok(Json(bans))
}

/// Fetches a single active ban entry for a target user.
async fn get_ban(
    State(state): State<AppState>,
    auth: AuthUser,
    Path((guild_id, user_id)): Path<(String, String)>,
) -> Result<Json<GuildBanResponse>, AppError> {
    let ban = ban_service::get_ban(&state, &guild_id, &auth.user_id, &user_id).await?;
    Ok(Json(ban))
}

/// Bans a user from the guild with optional purge window and temporary duration.
async fn ban_member(
    State(state): State<AppState>,
    auth: AuthUser,
    audit_reason: AuditReason,
    Path((guild_id, user_id)): Path<(String, String)>,
    body: Bytes,
) -> Result<StatusCode, AppError> {
    let payload = if body.is_empty() {
        CreateGuildBanRequest::default()
    } else {
        serde_json::from_slice(&body).map_err(|_| AppError::invalid_form_body())?
    };
    ban_service::ban_member(
        &state,
        &guild_id,
        &auth.user_id,
        &user_id,
        payload,
        audit_reason.0.as_deref(),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Unbans a user from the guild.
async fn unban_member(
    State(state): State<AppState>,
    auth: AuthUser,
    audit_reason: AuditReason,
    Path((guild_id, user_id)): Path<(String, String)>,
) -> Result<StatusCode, AppError> {
    ban_service::unban_member(
        &state,
        &guild_id,
        &auth.user_id,
        &user_id,
        audit_reason.0.as_deref(),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}
