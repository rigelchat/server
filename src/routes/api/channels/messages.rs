use crate::AppState;
use crate::error::AppError;
use crate::extractors::{AppJson, AuditReason, AuthUser, FluxerFeatures, MultipartPayload};
use crate::models::message::Message;
use crate::models::rest::messages::{
    BulkDeleteMessagesRequest, CreateMessageRequest, EditMessageRequest, GetMessagesQuery,
};
use crate::models::rest::read_states::{AckMessageRequest, AckMessageResponse};
use crate::services::{message_service, read_state_service};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, Query, State},
    handler::Handler,
    http::StatusCode,
    routing::{get, patch, post},
};

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/",
            get(get_messages).post(create_message.layer(DefaultBodyLimit::disable())),
        )
        .route("/bulk-delete", post(bulk_delete_messages))
        .route(
            "/{message_id}",
            patch(edit_message.layer(DefaultBodyLimit::disable())).delete(delete_message),
        )
        .route("/{message_id}/ack", post(ack_message))
}

async fn get_messages(
    State(state): State<AppState>,
    auth: AuthUser,
    features: FluxerFeatures,
    Path(channel_id): Path<String>,
    Query(query): Query<GetMessagesQuery>,
) -> Result<Json<Vec<Message>>, AppError> {
    let messages = message_service::get_messages(
        &state,
        &channel_id,
        &auth.user_id,
        features.has_channel_threads(auth.is_bot),
        query,
    )
    .await?;
    Ok(Json(messages))
}

async fn create_message(
    State(state): State<AppState>,
    auth: AuthUser,
    features: FluxerFeatures,
    Path(channel_id): Path<String>,
    MultipartPayload { payload, files }: MultipartPayload<CreateMessageRequest>,
) -> Result<Json<Message>, AppError> {
    let msg = message_service::create_message(
        &state,
        &channel_id,
        &auth.user_id,
        features.has_channel_threads(auth.is_bot),
        auth.is_bot,
        payload,
        files,
    )
    .await?;
    Ok(Json(msg))
}

async fn edit_message(
    State(state): State<AppState>,
    auth: AuthUser,
    features: FluxerFeatures,
    Path((channel_id, message_id)): Path<(String, String)>,
    MultipartPayload { payload, files }: MultipartPayload<EditMessageRequest>,
) -> Result<Json<Message>, AppError> {
    let updated = message_service::edit_message(
        &state,
        &channel_id,
        &message_id,
        &auth.user_id,
        features.has_channel_threads(auth.is_bot),
        payload,
        files,
    )
    .await?;
    Ok(Json(updated))
}

async fn delete_message(
    State(state): State<AppState>,
    auth: AuthUser,
    audit_reason: AuditReason,
    features: FluxerFeatures,
    Path((channel_id, message_id)): Path<(String, String)>,
) -> Result<StatusCode, AppError> {
    message_service::delete_message(
        &state,
        &channel_id,
        &message_id,
        &auth.user_id,
        features.has_channel_threads(auth.is_bot),
        audit_reason.as_deref(),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn bulk_delete_messages(
    State(state): State<AppState>,
    auth: AuthUser,
    audit_reason: AuditReason,
    features: FluxerFeatures,
    Path(channel_id): Path<String>,
    AppJson(payload): AppJson<BulkDeleteMessagesRequest>,
) -> Result<StatusCode, AppError> {
    message_service::bulk_delete_messages(
        &state,
        &channel_id,
        &auth.user_id,
        features.has_channel_threads(auth.is_bot),
        payload,
        audit_reason.as_deref(),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn ack_message(
    State(state): State<AppState>,
    auth: AuthUser,
    features: FluxerFeatures,
    Path((channel_id, message_id)): Path<(String, String)>,
    body: Bytes,
) -> Result<Json<AckMessageResponse>, AppError> {
    let payload: AckMessageRequest = if body.is_empty() {
        AckMessageRequest::default()
    } else {
        serde_json::from_slice(&body).map_err(|_| AppError::invalid_form_body())?
    };

    let res = read_state_service::ack_message(
        &state,
        &channel_id,
        &message_id,
        &auth.user_id,
        features.has_channel_threads(auth.is_bot),
        auth.is_bot,
        payload,
    )
    .await?;
    Ok(Json(res))
}
