use serde::{Deserialize, Serialize};

use crate::models::attachment::AttachmentUploadMetaInput;
use crate::models::serde_helpers::{
    deserialize_opt_string_or_int, deserialize_opt_vec_string_or_int, deserialize_string_or_int,
};

#[derive(Debug, Clone, Deserialize)]
pub struct MessageReferenceInput {
    #[serde(deserialize_with = "deserialize_string_or_int")]
    pub message_id: String,
    #[serde(default, deserialize_with = "deserialize_opt_string_or_int")]
    pub channel_id: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_string_or_int")]
    pub guild_id: Option<String>,
    #[serde(rename = "type")]
    pub kind: Option<u8>,
    pub fail_if_not_exists: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct AllowedMentionsInput {
    pub parse: Option<Vec<String>>,
    pub users: Option<Vec<String>>,
    pub roles: Option<Vec<String>>,
    pub replied_user: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
pub struct CreateMessageRequest {
    pub content: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_string_or_int")]
    pub nonce: Option<String>,
    pub message_reference: Option<MessageReferenceInput>,
    pub allowed_mentions: Option<AllowedMentionsInput>,
    #[serde(default, deserialize_with = "deserialize_opt_vec_string_or_int")]
    pub sticker_ids: Option<Vec<String>>,
    pub attachments: Option<Vec<AttachmentUploadMetaInput>>,
    pub flags: Option<u32>,
}

#[derive(Debug, Default, Deserialize)]
pub struct EditMessageRequest {
    pub content: Option<String>,
    pub allowed_mentions: Option<AllowedMentionsInput>,
    pub attachments: Option<Vec<AttachmentUploadMetaInput>>,
    pub flags: Option<u32>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct BulkDeleteMessagesRequest {
    #[serde(default, deserialize_with = "deserialize_opt_vec_string_or_int")]
    pub message_ids: Option<Vec<String>>,
    #[serde(default, deserialize_with = "deserialize_opt_vec_string_or_int")]
    pub messages: Option<Vec<String>>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct GetMessagesQuery {
    pub limit: Option<u32>,
    pub before: Option<String>,
    pub after: Option<String>,
    pub around: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct TypingResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_send_cooldown_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_create_cooldown_ms: Option<u64>,
}
