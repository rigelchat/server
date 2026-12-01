use serde::Deserialize;

use crate::models::serde_helpers::deserialize_double_option;

#[derive(Debug, Default, Deserialize)]
pub struct CreateGuildBanRequest {
    pub delete_message_seconds: Option<i64>,
    pub delete_message_days: Option<i64>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub reason: Option<Option<String>>,
    pub ban_duration_seconds: Option<i64>,
}
