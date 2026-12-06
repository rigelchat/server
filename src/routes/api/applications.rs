use axum::{Json, Router, extract::State, routing::get};

use crate::AppState;
use crate::error::AppError;
use crate::extractors::AuthUser;
use crate::models::application::CurrentBotApplicationResponse;
use crate::services::application_service;

pub fn router() -> Router<AppState> {
    Router::new().route("/@me", get(get_bot_application))
}

async fn get_bot_application(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<CurrentBotApplicationResponse>, AppError> {
    let app =
        application_service::get_bot_application(&state, &auth.user_id, auth.is_bot, true).await?;
    Ok(Json(app))
}
