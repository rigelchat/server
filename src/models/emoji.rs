use serde::{Deserialize, Serialize};
use sqlx::FromRow;

use crate::models::serde_helpers::deserialize_string_or_int;
use crate::models::user::PartialUser;
use crate::settings::RuntimeSettings;

#[derive(Debug, Clone, FromRow)]
pub struct GuildEmojiRow {
    pub id: String,
    pub guild_id: String,
    pub name: String,
    pub animated: bool,
    pub creator_id: Option<String>,
    pub created_at: u64,
}

#[derive(Debug, Clone, FromRow)]
pub struct GuildEmojiWithUserRow {
    pub id: String,
    pub guild_id: String,
    pub name: String,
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

impl GuildEmojiWithUserRow {
    pub fn into_response_with_settings(self, settings: &RuntimeSettings) -> GuildEmojiWithUser {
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

        GuildEmojiWithUser {
            id: self.id,
            name: self.name,
            animated: self.animated,
            nsfw: false,
            user,
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn creator_partial_user_with_settings(
    settings: &RuntimeSettings,
    creator_id: Option<String>,
    username: Option<String>,
    discriminator: Option<String>,
    global_name: Option<String>,
    avatar: Option<String>,
    avatar_color: Option<u32>,
    bot: Option<bool>,
    creator_deleted: Option<bool>,
    public_flags: Option<u32>,
    premium_flags: Option<u32>,
) -> PartialUser {
    if creator_deleted == Some(true)
        && let Some(uid) = creator_id
    {
        return PartialUser::deleted(uid);
    }
    match (creator_id, username) {
        (Some(uid), Some(username)) => PartialUser {
            id: uid,
            username,
            discriminator: discriminator.unwrap_or_else(|| "0000".to_string()),
            global_name,
            avatar,
            avatar_color,
            bot: bot.unwrap_or(false),
            flags: public_flags.unwrap_or(0),
        }
        .with_visible_avatar(settings, premium_flags.unwrap_or(0)),
        (Some(uid), None) => PartialUser::deleted(uid),
        (None, _) => PartialUser::deleted("0"),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GuildEmoji {
    pub id: String,
    pub name: String,
    pub animated: bool,
    pub nsfw: bool,
}

impl From<GuildEmojiRow> for GuildEmoji {
    fn from(row: GuildEmojiRow) -> Self {
        Self {
            id: row.id,
            name: row.name,
            animated: row.animated,
            nsfw: false,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct GuildEmojiWithUser {
    pub id: String,
    pub name: String,
    pub animated: bool,
    pub nsfw: bool,
    pub user: PartialUser,
}

#[derive(Debug, Clone, Serialize)]
pub struct GuildEmojiMetadataResponse {
    pub id: String,
    pub guild_id: String,
    pub name: String,
    pub animated: bool,
    pub allow_cloning: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct GuildExpressionSourceGuildResponse {
    pub id: String,
    pub name: String,
    pub icon: Option<String>,
    pub features: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreateGuildEmojiRequest {
    pub name: String,
    pub image: String,
}

#[derive(Debug, Deserialize)]
pub struct UpdateGuildEmojiRequest {
    pub name: String,
}

#[derive(Debug, Deserialize)]
pub struct BulkCreateGuildEmojiRequest {
    pub emojis: Vec<CreateGuildEmojiRequest>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BulkCreateGuildEmojiFailedItem {
    pub name: String,
    pub error: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct BulkCreateGuildEmojiResponse {
    pub success: Vec<GuildEmoji>,
    pub failed: Vec<BulkCreateGuildEmojiFailedItem>,
}

#[derive(Debug, Deserialize)]
pub struct CloneGuildEmojiRequest {
    #[serde(deserialize_with = "deserialize_string_or_int")]
    pub source_emoji_id: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct DeleteGuildEmojiQuery {
    pub purge: Option<bool>,
}
