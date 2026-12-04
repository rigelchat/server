use serde::{Deserialize, Serialize};
use sqlx::FromRow;

use crate::models::serde_helpers::{deserialize_double_option, deserialize_string_or_int};
use crate::utils::validation::percent_encode_path_segment;

pub fn build_attachment_url(
    public_http_url: &str,
    channel_id: &str,
    attachment_id: &str,
    filename: &str,
) -> String {
    let base = public_http_url.trim_end_matches('/');
    let encoded_name = percent_encode_path_segment(filename);
    format!("{base}/media/attachments/{channel_id}/{attachment_id}/{encoded_name}")
}

#[derive(Debug, Clone, FromRow)]
pub struct MessageAttachmentRow {
    pub id: String,
    pub message_id: String,
    pub channel_id: String,
    pub filename: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub content_type: Option<String>,
    pub content_hash: Option<String>,
    pub size: u64,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub flags: u32,
    pub duration: Option<f64>,
    pub waveform: Option<String>,
    pub nsfw: bool,
}

impl MessageAttachmentRow {
    pub const SELECT_COLS: &'static str = "id, message_id, channel_id, filename, title, description, content_type, content_hash, size, width, height, flags, duration, waveform, nsfw";

    pub fn into_attachment(self, public_http_url: &str) -> MessageAttachment {
        let url = build_attachment_url(public_http_url, &self.channel_id, &self.id, &self.filename);
        MessageAttachment {
            id: self.id,
            filename: self.filename,
            title: self.title,
            description: self.description,
            content_type: self.content_type,
            content_hash: self.content_hash,
            size: self.size,
            url: url.clone(),
            proxy_url: url,
            width: self.width,
            height: self.height,
            flags: self.flags,
            duration: self.duration,
            waveform: self.waveform,
            nsfw: self.nsfw,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MessageAttachment {
    pub id: String,
    pub filename: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_hash: Option<String>,
    pub size: u64,
    pub url: String,
    pub proxy_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    pub flags: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waveform: Option<String>,
    pub nsfw: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AttachmentUploadMetaInput {
    #[serde(deserialize_with = "deserialize_string_or_int")]
    pub id: String,
    pub filename: Option<String>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub title: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub description: Option<Option<String>>,
    pub flags: Option<u32>,
    pub duration: Option<f64>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub duration_secs: Option<Option<f64>>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub waveform: Option<Option<String>>,
    pub nsfw: Option<bool>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_attachment_urls_with_encoded_filenames_and_parses_int_or_string_ids() {
        assert_eq!(
            build_attachment_url("https://chat.example.com/", "100", "200", "my file (1).png"),
            "https://chat.example.com/media/attachments/100/200/my%20file%20%281%29.png"
        );

        let by_idx: AttachmentUploadMetaInput =
            serde_json::from_str(r#"{"id":0,"description":"alt text","flags":8}"#).unwrap();
        assert_eq!(by_idx.id, "0");
        assert_eq!(by_idx.description, Some(Some("alt text".to_string())));
        assert_eq!(by_idx.flags, Some(8));

        let by_id: AttachmentUploadMetaInput =
            serde_json::from_str(r#"{"id":"1489002177550843910","description":null}"#).unwrap();
        assert_eq!(by_id.id, "1489002177550843910");
        assert_eq!(by_id.description, Some(None));
    }
}
