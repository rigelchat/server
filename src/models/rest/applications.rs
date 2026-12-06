use serde::{Deserialize, Serialize};

use crate::models::serde_helpers::{
    deserialize_double_option, deserialize_opt_string_or_int, deserialize_opt_u64_string_or_int,
    deserialize_string_or_int,
};

#[derive(Debug, Deserialize)]
pub struct CreateApplicationRequest {
    pub name: String,
    #[serde(default)]
    pub redirect_uris: Option<Vec<String>>,
    pub bot_public: Option<bool>,
    pub bot_require_code_grant: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
pub struct SudoVerificationRequest {
    pub password: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SudoMfaMethodsResponse {
    pub totp: bool,
    pub webauthn: bool,
    pub backup_codes: bool,
    pub has_mfa: bool,
    pub email_code: bool,
    pub password: bool,
}

#[derive(Debug, Deserialize)]
pub struct UpdateApplicationRequest {
    pub name: Option<String>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub redirect_uris: Option<Option<Vec<String>>>,
    pub bot_public: Option<bool>,
    pub bot_require_code_grant: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateBotProfileRequest {
    pub username: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_string_or_int")]
    pub discriminator: Option<String>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub avatar: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub banner: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub bio: Option<Option<String>>,
    pub bot_flags: Option<u32>,
}

#[derive(Debug, Deserialize)]
pub struct AuthorizeConsentRequest {
    pub response_type: Option<String>,
    #[serde(deserialize_with = "deserialize_string_or_int")]
    pub client_id: String,
    pub redirect_uri: Option<String>,
    pub scope: String,
    pub state: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_u64_string_or_int")]
    pub permissions: Option<u64>,
    #[serde(default, deserialize_with = "deserialize_opt_string_or_int")]
    pub guild_id: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_string_or_int")]
    pub channel_id: Option<String>,
    pub code_challenge: Option<String>,
    pub code_challenge_method: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AuthorizeConsentResponse {
    pub redirect_to: String,
}
