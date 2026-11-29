use axum::{Json, Router, extract::State, routing::get};

use crate::AppState;
use crate::models::rest::ping::{Instance, PingResponse};

pub fn router() -> Router<AppState> {
    Router::new().route("/", get(get_instance_info))
}

async fn get_instance_info(State(state): State<AppState>) -> Json<PingResponse> {
    let settings = state.settings();
    let branding = &settings.branding;
    Json(PingResponse {
        ping: "pong!".to_string(),
        instance: Instance {
            name: branding.name.clone(),
            description: branding.description.clone(),
            image: branding.image.clone(),
            correspondence_email: branding.contact_email.clone(),
            correspondence_user_id: branding.owner_id.clone(),
            front_page: branding.website_url.clone(),
            tos_page: branding.terms_url.clone(),
        },
    })
}
