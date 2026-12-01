pub mod messages;
pub mod threads;

use axum::{
    Json, Router,
    body::Bytes,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post, put},
};

use crate::AppState;
use crate::error::AppError;
use crate::extractors::{AppJson, AuditReason, AuthUser, FluxerFeatures};
use crate::models::channel::ChannelResponse;
use crate::models::invite::InviteMetadata;
use crate::models::rest::channels::{SetPermissionOverwriteRequest, UpdateChannelRequest};
use crate::models::rest::forums::{
    CreateForumTagRequest, ForumPostDataResponse, GetForumPostDataRequest, UpdateForumTagRequest,
};
use crate::models::rest::invites::CreateInviteRequest;
use crate::models::thread::ChannelOrThreadResponse;
use crate::services::{channel, invite_service, typing_service};

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/{id}",
            get(get_channel)
                .patch(update_channel)
                .delete(delete_channel),
        )
        .route(
            "/{id}/permissions/{overwrite_id}",
            put(set_permission_overwrite).delete(delete_permission_overwrite),
        )
        .route("/{id}/tags", post(create_forum_tag))
        .route(
            "/{id}/tags/{tag_id}",
            put(update_forum_tag).delete(delete_forum_tag),
        )
        .route("/{id}/post-data", post(get_forum_post_data))
        .route("/{id}/typing", post(indicate_typing))
        .merge(threads::router())
        .nest("/{id}/messages", messages::router())
        .route(
            "/{id}/invites",
            get(list_channel_invites).post(create_channel_invite),
        )
}

async fn get_channel(
    State(state): State<AppState>,
    auth: AuthUser,
    features: FluxerFeatures,
    Path(channel_id): Path<String>,
) -> Result<Json<ChannelOrThreadResponse>, AppError> {
    let channel = channel::get_channel(
        &state,
        &channel_id,
        &auth.user_id,
        features.has_channel_threads(auth.is_bot),
    )
    .await?;
    Ok(Json(channel))
}

async fn update_channel(
    State(state): State<AppState>,
    auth: AuthUser,
    features: FluxerFeatures,
    audit_reason: AuditReason,
    Path(channel_id): Path<String>,
    AppJson(payload): AppJson<UpdateChannelRequest>,
) -> Result<Json<ChannelOrThreadResponse>, AppError> {
    let channel = channel::update_channel(
        &state,
        &channel_id,
        &auth.user_id,
        features.has_channel_threads(auth.is_bot),
        payload,
        audit_reason.as_deref(),
    )
    .await?;
    Ok(Json(channel))
}

async fn delete_channel(
    State(state): State<AppState>,
    auth: AuthUser,
    features: FluxerFeatures,
    audit_reason: AuditReason,
    Path(channel_id): Path<String>,
) -> Result<StatusCode, AppError> {
    channel::delete_channel(
        &state,
        &channel_id,
        &auth.user_id,
        features.has_channel_threads(auth.is_bot),
        audit_reason.as_deref(),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn set_permission_overwrite(
    State(state): State<AppState>,
    auth: AuthUser,
    features: FluxerFeatures,
    audit_reason: AuditReason,
    Path((channel_id, overwrite_id)): Path<(String, String)>,
    AppJson(payload): AppJson<SetPermissionOverwriteRequest>,
) -> Result<StatusCode, AppError> {
    channel::set_permission_overwrite(
        &state,
        &channel_id,
        &overwrite_id,
        &auth.user_id,
        features.has_channel_threads(auth.is_bot),
        payload,
        audit_reason.as_deref(),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_permission_overwrite(
    State(state): State<AppState>,
    auth: AuthUser,
    features: FluxerFeatures,
    audit_reason: AuditReason,
    Path((channel_id, overwrite_id)): Path<(String, String)>,
) -> Result<StatusCode, AppError> {
    channel::delete_permission_overwrite(
        &state,
        &channel_id,
        &overwrite_id,
        &auth.user_id,
        features.has_channel_threads(auth.is_bot),
        audit_reason.as_deref(),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn create_forum_tag(
    State(state): State<AppState>,
    auth: AuthUser,
    features: FluxerFeatures,
    audit_reason: AuditReason,
    Path(channel_id): Path<String>,
    AppJson(payload): AppJson<CreateForumTagRequest>,
) -> Result<Json<ChannelResponse>, AppError> {
    let updated = channel::create_forum_tag(
        &state,
        &channel_id,
        &auth.user_id,
        features.has_channel_threads(auth.is_bot),
        payload,
        audit_reason.as_deref(),
    )
    .await?;
    Ok(Json(updated))
}

async fn update_forum_tag(
    State(state): State<AppState>,
    auth: AuthUser,
    features: FluxerFeatures,
    audit_reason: AuditReason,
    Path((channel_id, tag_id)): Path<(String, String)>,
    AppJson(payload): AppJson<UpdateForumTagRequest>,
) -> Result<Json<ChannelResponse>, AppError> {
    let updated = channel::update_forum_tag(
        &state,
        &channel_id,
        &tag_id,
        &auth.user_id,
        features.has_channel_threads(auth.is_bot),
        payload,
        audit_reason.as_deref(),
    )
    .await?;
    Ok(Json(updated))
}

async fn delete_forum_tag(
    State(state): State<AppState>,
    auth: AuthUser,
    features: FluxerFeatures,
    audit_reason: AuditReason,
    Path((channel_id, tag_id)): Path<(String, String)>,
) -> Result<Json<ChannelResponse>, AppError> {
    let updated = channel::delete_forum_tag(
        &state,
        &channel_id,
        &tag_id,
        &auth.user_id,
        features.has_channel_threads(auth.is_bot),
        audit_reason.as_deref(),
    )
    .await?;
    Ok(Json(updated))
}

async fn get_forum_post_data(
    State(state): State<AppState>,
    auth: AuthUser,
    features: FluxerFeatures,
    Path(channel_id): Path<String>,
    AppJson(payload): AppJson<GetForumPostDataRequest>,
) -> Result<Json<ForumPostDataResponse>, AppError> {
    let data = channel::get_forum_post_data(
        &state,
        &channel_id,
        &auth.user_id,
        features.has_channel_threads(auth.is_bot),
        payload,
    )
    .await?;
    Ok(Json(data))
}

async fn list_channel_invites(
    State(state): State<AppState>,
    auth: AuthUser,
    features: FluxerFeatures,
    Path(channel_id): Path<String>,
) -> Result<Json<Vec<InviteMetadata>>, AppError> {
    let invites = invite_service::list_channel_invites(
        &state,
        &channel_id,
        &auth.user_id,
        features.has_channel_threads(auth.is_bot),
    )
    .await?;
    Ok(Json(invites))
}

async fn create_channel_invite(
    State(state): State<AppState>,
    auth: AuthUser,
    features: FluxerFeatures,
    audit_reason: AuditReason,
    Path(channel_id): Path<String>,
    body: Bytes,
) -> Result<Json<InviteMetadata>, AppError> {
    let payload: CreateInviteRequest = if body.is_empty() {
        CreateInviteRequest::default()
    } else {
        serde_json::from_slice(&body).map_err(|_| AppError::invalid_form_body())?
    };

    let invite = invite_service::create_channel_invite(
        &state,
        &channel_id,
        &auth.user_id,
        features.has_channel_threads(auth.is_bot),
        payload,
        audit_reason.as_deref(),
    )
    .await?;
    Ok(Json(invite))
}

async fn indicate_typing(
    State(state): State<AppState>,
    auth: AuthUser,
    features: FluxerFeatures,
    Path(channel_id): Path<String>,
) -> Result<Response, AppError> {
    let cooldown = typing_service::indicate_typing(
        &state,
        &channel_id,
        &auth.user_id,
        features.has_channel_threads(auth.is_bot),
        auth.is_bot,
    )
    .await?;
    Ok(match cooldown {
        Some(body) => Json(body).into_response(),
        None => StatusCode::NO_CONTENT.into_response(),
    })
}
