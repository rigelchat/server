use serde::Serialize;
use sqlx::FromRow;

use crate::models::serde_helpers::{serialize_millis_iso, serialize_millis_iso_opt};
use crate::models::user::PartialUser;
use crate::settings::RuntimeSettings;

#[derive(Debug, Clone, FromRow)]
pub struct GuildBanRow {
    pub user_id: String,
    pub reason: Option<String>,
    pub moderator_id: String,
    pub banned_at: u64,
    pub expires_at: Option<u64>,
    pub username: Option<String>,
    pub discriminator: Option<String>,
    pub global_name: Option<String>,
    pub avatar: Option<String>,
    pub avatar_color: Option<u32>,
    pub bot: Option<bool>,
    pub user_deleted: Option<bool>,
    pub public_flags: Option<u32>,
    pub premium_flags: Option<u32>,
}

impl GuildBanRow {
    pub const SELECT_FROM: &'static str = r#"
        SELECT
            gb.user_id, gb.reason, gb.moderator_id, gb.banned_at, gb.expires_at,
            u.username, u.discriminator, u.global_name, u.avatar, u.avatar_color, u.bot, u.deleted AS user_deleted, u.public_flags, u.premium_flags
        FROM guild_bans gb
        LEFT JOIN users u ON u.id = gb.user_id
    "#;

    pub fn into_response_with_settings(self, settings: &RuntimeSettings) -> GuildBanResponse {
        let user = if self.user_deleted == Some(true) {
            PartialUser::deleted(self.user_id)
        } else {
            match self.username {
                Some(username) => PartialUser {
                    id: self.user_id,
                    username,
                    discriminator: self.discriminator.unwrap_or_else(|| "0000".to_string()),
                    global_name: self.global_name,
                    avatar: self.avatar,
                    avatar_color: self.avatar_color,
                    bot: self.bot.unwrap_or(false),
                    flags: self.public_flags.unwrap_or(0),
                }
                .with_visible_avatar(settings, self.premium_flags.unwrap_or(0)),
                None => PartialUser::deleted(self.user_id),
            }
        };
        GuildBanResponse {
            user,
            reason: self.reason,
            moderator_id: self.moderator_id,
            banned_at: self.banned_at,
            expires_at: self.expires_at,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct GuildBanResponse {
    pub user: PartialUser,
    pub reason: Option<String>,
    pub moderator_id: String,
    #[serde(serialize_with = "serialize_millis_iso")]
    pub banned_at: u64,
    #[serde(serialize_with = "serialize_millis_iso_opt")]
    pub expires_at: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ban_response_serializes_fluxer_fields_and_deleted_user_fallback() {
        let row = GuildBanRow {
            user_id: "1489002177550843906".to_string(),
            reason: Some("Spamming".to_string()),
            moderator_id: "1489002177550843905".to_string(),
            banned_at: 1_700_000_000_000,
            expires_at: None,
            username: None,
            discriminator: None,
            global_name: None,
            avatar: None,
            avatar_color: None,
            bot: None,
            user_deleted: None,
            public_flags: None,
            premium_flags: None,
        };
        let json =
            serde_json::to_value(row.into_response_with_settings(&RuntimeSettings::default()))
                .unwrap();
        assert_eq!(json["user"]["id"], "1489002177550843906");
        assert_eq!(json["user"]["username"], "DeletedUser");
        assert_eq!(json["user"]["discriminator"], "0000");
        assert_eq!(json["reason"], "Spamming");
        assert_eq!(json["moderator_id"], "1489002177550843905");
        assert_eq!(json["banned_at"], "2023-11-14T22:13:20.000Z");
        assert!(json["expires_at"].is_null());
    }
}
