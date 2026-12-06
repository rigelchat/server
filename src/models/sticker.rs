use serde::{Deserialize, Serialize};
use sqlx::FromRow;

use crate::models::emoji::creator_partial_user_with_settings;
use crate::models::serde_helpers::{deserialize_double_option, deserialize_string_or_int};
use crate::models::user::PartialUser;
use crate::settings::RuntimeSettings;

pub fn parse_tags_json(raw: Option<&str>) -> Vec<String> {
    let Some(s) = raw else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<String>>(s).unwrap_or_default()
}

pub fn serialize_tags_json(tags: &[String]) -> Option<String> {
    if tags.is_empty() {
        None
    } else {
        serde_json::to_string(tags).ok()
    }
}

#[derive(Debug, Clone, FromRow)]
pub struct GuildStickerRow {
    pub id: String,
    pub guild_id: String,
    pub name: String,
    pub description: String,
    pub tags_json: Option<String>,
    pub animated: bool,
    pub creator_id: Option<String>,
    pub created_at: u64,
}

#[derive(Debug, Clone, FromRow)]
pub struct MessageStickerRow {
    pub message_id: String,
    pub sticker_id: String,
    pub name: String,
    pub description: String,
    pub tags_json: Option<String>,
    pub animated: bool,
}

#[derive(Debug, Clone, FromRow)]
pub struct GuildStickerWithUserRow {
    pub id: String,
    pub guild_id: String,
    pub name: String,
    pub description: String,
    pub tags_json: Option<String>,
    pub animated: bool,
    pub creator_id: Option<String>,
    pub username: Option<String>,
    pub discriminator: Option<String>,
    pub global_name: Option<String>,
    pub avatar: Option<String>,
    pub avatar_color: Option<u32>,
    pub bot: Option<bool>,
    pub creator_deleted: Option<bool>,
    pub public_flags: Option<u32>,
    pub premium_flags: Option<u32>,
}

impl GuildStickerWithUserRow {
    pub fn into_response_with_settings(self, settings: &RuntimeSettings) -> GuildStickerWithUser {
        let user = creator_partial_user_with_settings(
            settings,
            self.creator_id,
            self.username,
            self.discriminator,
            self.global_name,
            self.avatar,
            self.avatar_color,
            self.bot,
            self.creator_deleted,
            self.public_flags,
            self.premium_flags,
        );

        GuildStickerWithUser {
            id: self.id,
            name: self.name,
            description: self.description,
            tags: parse_tags_json(self.tags_json.as_deref()),
            animated: self.animated,
            nsfw: false,
            user,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GuildSticker {
    pub id: String,
    pub name: String,
    pub description: String,
    pub tags: Vec<String>,
    pub animated: bool,
    pub nsfw: bool,
}

impl From<GuildStickerRow> for GuildSticker {
    fn from(row: GuildStickerRow) -> Self {
        Self {
            id: row.id,
            name: row.name,
            description: row.description,
            tags: parse_tags_json(row.tags_json.as_deref()),
            animated: row.animated,
            nsfw: false,
        }
    }
}

impl From<MessageStickerRow> for GuildSticker {
    fn from(row: MessageStickerRow) -> Self {
        Self {
            id: row.sticker_id,
            name: row.name,
            description: row.description,
            tags: parse_tags_json(row.tags_json.as_deref()),
            animated: row.animated,
            nsfw: false,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct GuildStickerWithUser {
    pub id: String,
    pub name: String,
    pub description: String,
    pub tags: Vec<String>,
    pub animated: bool,
    pub nsfw: bool,
    pub user: PartialUser,
}

#[derive(Debug, Clone, Serialize)]
pub struct GuildStickerMetadataResponse {
    pub id: String,
    pub guild_id: String,
    pub name: String,
    pub description: String,
    pub tags: Vec<String>,
    pub animated: bool,
    pub allow_cloning: bool,
}

#[derive(Debug, Deserialize)]
pub struct CreateGuildStickerRequest {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    pub image: String,
}

#[derive(Debug, Deserialize)]
pub struct UpdateGuildStickerRequest {
    pub name: Option<String>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub description: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub tags: Option<Option<Vec<String>>>,
}

#[derive(Debug, Deserialize)]
pub struct BulkCreateGuildStickerRequest {
    pub stickers: Vec<CreateGuildStickerRequest>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BulkCreateGuildStickerFailedItem {
    pub name: String,
    pub error: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct BulkCreateGuildStickerResponse {
    pub success: Vec<GuildSticker>,
    pub failed: Vec<BulkCreateGuildStickerFailedItem>,
}

#[derive(Debug, Deserialize)]
pub struct CloneGuildStickerRequest {
    #[serde(deserialize_with = "deserialize_string_or_int")]
    pub source_sticker_id: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct DeleteGuildStickerQuery {
    pub purge: Option<bool>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_and_parses_sticker_tags_and_patch_options() {
        assert_eq!(serialize_tags_json(&[]), None);
        let serialized = serialize_tags_json(&["cat".to_string(), "happy".to_string()]).unwrap();
        assert_eq!(parse_tags_json(Some(&serialized)), vec!["cat", "happy"]);
        assert!(parse_tags_json(Some("not-json")).is_empty());

        let req: UpdateGuildStickerRequest =
            serde_json::from_str(r#"{"name":"Updated","description":null}"#).unwrap();
        assert_eq!(req.name.as_deref(), Some("Updated"));
        assert_eq!(req.description, Some(None));
        assert_eq!(req.tags, None);
    }
}
