pub mod bans;
pub mod channels;
pub mod emojis;
pub mod members;
pub mod roles;
pub mod stickers;

use crate::AppState;
use crate::constants::limits::{MAX_ASSET_BODY_SINGLE_BYTES, MAX_GUILD_UPDATE_BODY_BYTES};
use crate::error::AppError;
use crate::extractors::{AppJson, AuditReason, AuthUser, FluxerFeatures};
use crate::models::audit_log::GuildAuditLogResponse;
use crate::models::guild::Guild;
use crate::models::guild_member::GuildMemberSearchResponse;
use crate::models::invite::InviteMetadata;
use crate::models::rest::audit_logs::ListAuditLogsQuery;
use crate::models::rest::discovery::{
    ApplyDiscoveryRequest, DiscoveryApplicationResponse, DiscoveryStatusResponse,
    EditDiscoveryApplicationRequest,
};
use crate::models::rest::guilds::{
    CreateGuildRequest, GuildMemberSearchRequest, TransferGuildOwnershipRequest, UpdateGuildRequest,
};
use crate::models::rest::threads::ThreadListResponse;
use crate::services::{
    audit_log_service, discovery_service, guild, invite_service, member_search_service, thread,
};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::StatusCode,
    routing::{get, post},
};

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/",
            post(create_guild).layer(DefaultBodyLimit::max(MAX_ASSET_BODY_SINGLE_BYTES)),
        )
        .route(
            "/{guild_id}",
            get(get_guild)
                .patch(update_guild)
                .delete(delete_guild)
                .layer(DefaultBodyLimit::max(MAX_GUILD_UPDATE_BODY_BYTES)),
        )
        .route("/{guild_id}/delete", post(delete_guild))
        .route(
            "/{guild_id}/transfer-ownership",
            post(transfer_guild_ownership),
        )
        .nest("/{guild_id}/roles", roles::router())
        .nest("/{guild_id}/emojis", emojis::router())
        .nest("/{guild_id}/stickers", stickers::router())
        .nest("/{guild_id}/members", members::router())
        .route("/{guild_id}/members-search", post(search_guild_members))
        .route("/{guild_id}/audit-logs", get(list_guild_audit_logs))
        .nest("/{guild_id}/bans", bans::router())
        .route("/{guild_id}/invites", get(list_guild_invites))
        .route("/{guild_id}/threads/active", get(list_active_guild_threads))
        .route(
            "/{guild_id}/discovery",
            get(get_discovery_status)
                .post(apply_for_discovery)
                .patch(edit_discovery_application)
                .delete(withdraw_discovery_application),
        )
        .nest("/{guild_id}/channels", channels::router())
}

async fn create_guild(
    State(state): State<AppState>,
    auth: AuthUser,
    AppJson(payload): AppJson<CreateGuildRequest>,
) -> Result<Json<Guild>, AppError> {
    let guild = guild::create_guild(&state, payload, &auth.user_id).await?;
    Ok(Json(guild))
}

async fn get_guild(
    State(state): State<AppState>,
    auth: AuthUser,
    features: FluxerFeatures,
    Path(guild_id): Path<String>,
) -> Result<Json<Guild>, AppError> {
    let guild = guild::get_guild(
        &state,
        &guild_id,
        &auth.user_id,
        features.has_channel_threads(auth.is_bot),
    )
    .await?;
    Ok(Json(guild))
}

async fn update_guild(
    State(state): State<AppState>,
    auth: AuthUser,
    audit_reason: AuditReason,
    Path(guild_id): Path<String>,
    AppJson(payload): AppJson<UpdateGuildRequest>,
) -> Result<Json<Guild>, AppError> {
    let guild = guild::update_guild(
        &state,
        &guild_id,
        &auth.user_id,
        payload,
        audit_reason.as_deref(),
    )
    .await?;
    Ok(Json(guild))
}

async fn delete_guild(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(guild_id): Path<String>,
) -> Result<StatusCode, AppError> {
    guild::delete_guild(&state, &guild_id, &auth.user_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn transfer_guild_ownership(
    State(state): State<AppState>,
    auth: AuthUser,
    audit_reason: AuditReason,
    Path(guild_id): Path<String>,
    AppJson(payload): AppJson<TransferGuildOwnershipRequest>,
) -> Result<Json<Guild>, AppError> {
    let guild = guild::transfer_ownership(
        &state,
        &guild_id,
        &auth.user_id,
        auth.is_bot,
        payload,
        audit_reason.as_deref(),
    )
    .await?;
    Ok(Json(guild))
}

async fn list_guild_invites(
    State(state): State<AppState>,
    auth: AuthUser,
    features: FluxerFeatures,
    Path(guild_id): Path<String>,
) -> Result<Json<Vec<InviteMetadata>>, AppError> {
    let invites = invite_service::list_guild_invites(
        &state,
        &guild_id,
        &auth.user_id,
        features.has_channel_threads(auth.is_bot),
    )
    .await?;
    Ok(Json(invites))
}

async fn list_active_guild_threads(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(guild_id): Path<String>,
) -> Result<Json<ThreadListResponse>, AppError> {
    let res =
        thread::list_active_guild_threads(&state, &guild_id, &auth.user_id, auth.is_bot).await?;
    Ok(Json(res))
}

async fn get_discovery_status(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(guild_id): Path<String>,
) -> Result<Json<DiscoveryStatusResponse>, AppError> {
    let status = discovery_service::get_discovery_status(&state, &guild_id, &auth.user_id).await?;
    Ok(Json(status))
}

async fn apply_for_discovery(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(guild_id): Path<String>,
    AppJson(payload): AppJson<ApplyDiscoveryRequest>,
) -> Result<Json<DiscoveryApplicationResponse>, AppError> {
    let app =
        discovery_service::apply_for_discovery(&state, &guild_id, &auth.user_id, payload).await?;
    Ok(Json(app))
}

async fn edit_discovery_application(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(guild_id): Path<String>,
    AppJson(payload): AppJson<EditDiscoveryApplicationRequest>,
) -> Result<Json<DiscoveryApplicationResponse>, AppError> {
    let app =
        discovery_service::edit_discovery_application(&state, &guild_id, &auth.user_id, payload)
            .await?;
    Ok(Json(app))
}

async fn withdraw_discovery_application(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(guild_id): Path<String>,
) -> Result<StatusCode, AppError> {
    discovery_service::withdraw_discovery_application(&state, &guild_id, &auth.user_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn search_guild_members(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(guild_id): Path<String>,
    body: Bytes,
) -> Result<Json<GuildMemberSearchResponse>, AppError> {
    let payload: GuildMemberSearchRequest = if body.is_empty() {
        GuildMemberSearchRequest::default()
    } else {
        serde_json::from_slice(&body).map_err(|_| AppError::invalid_form_body())?
    };
    let res =
        member_search_service::search_guild_members(&state, &guild_id, &auth.user_id, payload)
            .await?;
    Ok(Json(res))
}

async fn list_guild_audit_logs(
    State(state): State<AppState>,
    auth: AuthUser,
    features: FluxerFeatures,
    Path(guild_id): Path<String>,
    Query(query): Query<ListAuditLogsQuery>,
) -> Result<Json<GuildAuditLogResponse>, AppError> {
    let res = audit_log_service::list_guild_audit_logs(
        &state,
        &guild_id,
        &auth.user_id,
        features.has_channel_threads(auth.is_bot),
        query,
    )
    .await?;
    Ok(Json(res))
}
