use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, patch, post},
};

use crate::AppState;
use crate::constants::limits::MAX_ASSET_BODY_DUAL_BYTES;
use crate::error::AppError;
use crate::extractors::{AppJson, AuthUser, FluxerFeatures, OptionalAuthUser};
use crate::models::application::{
    ApplicationResponse, BotProfileResponse, BotTokenResetResponse, PublicApplicationResponse,
};
use crate::models::rest::applications::{
    AuthorizeConsentRequest, AuthorizeConsentResponse, CreateApplicationRequest,
    SudoVerificationRequest, UpdateApplicationRequest, UpdateBotProfileRequest,
};
use crate::services::application_service;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/applications", post(create_application))
        .route("/applications/@me", get(get_current_application))
        .route(
            "/applications/{id}",
            get(get_application)
                .patch(update_application)
                .delete(delete_application),
        )
        .route("/applications/{id}/public", get(get_public_application))
        .route(
            "/applications/{id}/bot",
            patch(update_bot_profile).layer(DefaultBodyLimit::max(MAX_ASSET_BODY_DUAL_BYTES)),
        )
        .route("/applications/{id}/bot/reset-token", post(reset_bot_token))
        .route("/authorize/consent", post(authorize_consent))
}

async fn create_application(
    State(state): State<AppState>,
    auth: AuthUser,
    AppJson(payload): AppJson<CreateApplicationRequest>,
) -> Result<Json<ApplicationResponse>, AppError> {
    let app = application_service::create_application(&state, &auth.user_id, auth.is_bot, payload)
        .await?;
    Ok(Json(app))
}

async fn get_current_application(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Response, AppError> {
    if auth.is_bot {
        let app =
            application_service::get_bot_application(&state, &auth.user_id, auth.is_bot, false)
                .await?;
        Ok(Json(app).into_response())
    } else {
        let apps =
            application_service::list_user_applications(&state, &auth.user_id, auth.is_bot).await?;
        Ok(Json(apps).into_response())
    }
}

async fn get_application(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(app_id): Path<String>,
) -> Result<Json<ApplicationResponse>, AppError> {
    let app =
        application_service::get_application(&state, &auth.user_id, auth.is_bot, &app_id).await?;
    Ok(Json(app))
}

async fn delete_application(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(app_id): Path<String>,
    body: Bytes,
) -> Result<StatusCode, AppError> {
    let payload: SudoVerificationRequest = if body.is_empty() {
        SudoVerificationRequest::default()
    } else {
        serde_json::from_slice(&body).map_err(|_| AppError::invalid_form_body())?
    };
    application_service::delete_application(&state, &auth.user_id, auth.is_bot, &app_id, payload)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn update_application(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(app_id): Path<String>,
    AppJson(payload): AppJson<UpdateApplicationRequest>,
) -> Result<Json<ApplicationResponse>, AppError> {
    let app = application_service::update_application(
        &state,
        &auth.user_id,
        auth.is_bot,
        &app_id,
        payload,
    )
    .await?;
    Ok(Json(app))
}

async fn get_public_application(
    State(state): State<AppState>,
    OptionalAuthUser(auth): OptionalAuthUser,
    Path(app_id): Path<String>,
) -> Result<Json<PublicApplicationResponse>, AppError> {
    let viewer = auth.as_ref().map(|a| (a.user_id.as_str(), a.is_bot));
    let app = application_service::get_public_application(&state, viewer, &app_id).await?;
    Ok(Json(app))
}

async fn update_bot_profile(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(app_id): Path<String>,
    AppJson(payload): AppJson<UpdateBotProfileRequest>,
) -> Result<Json<BotProfileResponse>, AppError> {
    let bot = application_service::update_bot_profile(
        &state,
        &auth.user_id,
        auth.is_bot,
        &app_id,
        payload,
    )
    .await?;
    Ok(Json(bot))
}

async fn reset_bot_token(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(app_id): Path<String>,
    body: Bytes,
) -> Result<Json<BotTokenResetResponse>, AppError> {
    let payload: SudoVerificationRequest = if body.is_empty() {
        SudoVerificationRequest::default()
    } else {
        serde_json::from_slice(&body).map_err(|_| AppError::invalid_form_body())?
    };
    let res =
        application_service::reset_bot_token(&state, &auth.user_id, auth.is_bot, &app_id, payload)
            .await?;
    Ok(Json(res))
}

async fn authorize_consent(
    State(state): State<AppState>,
    auth: AuthUser,
    features: FluxerFeatures,
    AppJson(payload): AppJson<AuthorizeConsentRequest>,
) -> Result<Json<AuthorizeConsentResponse>, AppError> {
    let res = application_service::authorize_consent(
        &state,
        &auth.user_id,
        auth.is_bot,
        features.has_channel_threads(auth.is_bot),
        payload,
    )
    .await?;
    Ok(Json(res))
}
