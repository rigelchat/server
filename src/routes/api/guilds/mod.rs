pub mod channels;
pub mod members;
pub mod roles;

use crate::AppState;
use crate::error::AppError;
use crate::extractors::{AppJson, AuthUser, FluxerFeatures};
use crate::models::guild::Guild;
use crate::models::invite::InviteMetadata;
use crate::models::rest::discovery::{
    ApplyDiscoveryRequest, DiscoveryApplicationResponse, DiscoveryStatusResponse,
    EditDiscoveryApplicationRequest,
};
use crate::models::rest::guilds::{CreateGuildRequest, UpdateGuildRequest};
use crate::models::rest::threads::ThreadListResponse;
use crate::services::{discovery_service, guild, invite_service, thread};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{get, post},
};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/", post(create_guild))
        .route(
            "/{guild_id}",
            get(get_guild).patch(update_guild).delete(delete_guild),
        )
        .route("/{guild_id}/delete", post(delete_guild))
        .nest("/{guild_id}/roles", roles::router())
        .nest("/{guild_id}/members", members::router())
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
    Path(guild_id): Path<String>,
    AppJson(payload): AppJson<UpdateGuildRequest>,
) -> Result<Json<Guild>, AppError> {
    let guild = guild::update_guild(&state, &guild_id, &auth.user_id, payload).await?;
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
