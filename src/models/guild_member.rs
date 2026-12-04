use chrono::Utc;
use serde::Serialize;
use sqlx::FromRow;

use crate::models::serde_helpers::{millis_to_iso, serialize_millis_iso};
use crate::models::user::PartialUser;
use crate::services::entitlement_service::UserEntitlement;
use crate::settings::RuntimeSettings;

pub fn is_timeout_active(until_ms: Option<u64>, now_ms: u64) -> bool {
    until_ms.is_some_and(|ts| ts > now_ms)
}

#[derive(Debug, Clone, FromRow)]
pub struct GuildMemberRow {
    pub joined_at: u64,
    pub nick: Option<String>,
    pub avatar: Option<String>,
    pub banner: Option<String>,
    pub accent_color: Option<u32>,
    pub communication_disabled_until: Option<u64>,
}

#[derive(Debug, Clone, FromRow)]
pub struct GuildMemberRole {
    pub user_id: String,
    pub role_id: String,
}

#[derive(Debug, Clone, FromRow)]
pub struct GuildMemberUserRow {
    pub user_id: String,
    pub joined_at: u64,
    pub nick: Option<String>,
    pub member_avatar: Option<String>,
    pub member_banner: Option<String>,
    pub member_accent_color: Option<u32>,
    pub communication_disabled_until: Option<u64>,
    pub username: String,
    pub discriminator: String,
    pub global_name: Option<String>,
    pub avatar: Option<String>,
    pub avatar_color: Option<u32>,
    pub bot: bool,
    pub public_flags: u32,
    pub premium_flags: u32,
}

impl GuildMemberUserRow {
    pub const SELECT_FROM: &'static str = r#"
        SELECT
            gm.user_id, gm.joined_at, gm.nick,
            gm.avatar AS member_avatar, gm.banner AS member_banner, gm.accent_color AS member_accent_color,
            gm.communication_disabled_until,
            u.username, u.discriminator, u.global_name, u.avatar, u.avatar_color, u.bot, u.public_flags, u.premium_flags
        FROM guild_members gm
        INNER JOIN users u ON u.id = gm.user_id
    "#;

    pub fn into_partial_user_with_settings(self, settings: &RuntimeSettings) -> PartialUser {
        PartialUser {
            id: self.user_id,
            username: self.username,
            discriminator: self.discriminator,
            global_name: self.global_name,
            avatar: self.avatar,
            avatar_color: self.avatar_color,
            bot: self.bot,
            flags: self.public_flags,
        }
        .with_visible_avatar(settings, self.premium_flags)
    }

    pub fn into_member_response_with_settings(
        self,
        settings: &RuntimeSettings,
        roles: Vec<String>,
    ) -> GuildMemberResponse {
        let joined_at = self.joined_at;
        let nick = self.nick.clone();
        let communication_disabled_until = self.communication_disabled_until;
        let entitlement = UserEntitlement::resolve(settings, self.bot, self.premium_flags);
        let (member_avatar, member_banner, member_accent_color) = entitlement
            .visible_guild_profile(
                self.member_avatar.as_deref(),
                self.member_banner.as_deref(),
                self.member_accent_color,
            );
        GuildMemberResponse {
            user: self.into_partial_user_with_settings(settings),
            member: GuildMemberFields::new(nick, roles, joined_at, communication_disabled_until)
                .with_guild_profile(member_avatar, member_banner, member_accent_color),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct GuildMemberUserRef {
    pub id: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct GuildMemberFields {
    pub nick: Option<String>,
    pub avatar: Option<String>,
    pub banner: Option<String>,
    pub accent_color: Option<u32>,
    pub roles: Vec<String>,
    #[serde(serialize_with = "serialize_millis_iso")]
    pub joined_at: u64,
    pub mute: bool,
    pub deaf: bool,
    pub communication_disabled_until: Option<String>,
}

impl GuildMemberFields {
    pub fn new(
        nick: Option<String>,
        roles: Vec<String>,
        joined_at: u64,
        communication_disabled_until: Option<u64>,
    ) -> Self {
        let now_ms = Utc::now().timestamp_millis().max(0) as u64;
        Self {
            nick,
            avatar: None,
            banner: None,
            accent_color: None,
            roles,
            joined_at,
            mute: is_timeout_active(communication_disabled_until, now_ms),
            deaf: false,
            communication_disabled_until: communication_disabled_until.map(millis_to_iso),
        }
    }

    pub fn with_guild_profile(
        mut self,
        avatar: Option<String>,
        banner: Option<String>,
        accent_color: Option<u32>,
    ) -> Self {
        self.avatar = avatar;
        self.banner = banner;
        self.accent_color = accent_color;
        self
    }
}

/// Compact member format used in READY.
#[derive(Debug, Clone, Serialize)]
pub struct GatewayGuildMember {
    pub user: GuildMemberUserRef,
    #[serde(flatten)]
    pub member: GuildMemberFields,
}

/// Full member format returned by REST `/guilds/{id}/members` and GUILD_MEMBER_ADD.
#[derive(Debug, Clone, Serialize)]
pub struct GuildMemberResponse {
    pub user: PartialUser,
    #[serde(flatten)]
    pub member: GuildMemberFields,
}

#[derive(Debug, Clone, FromRow)]
pub struct GuildMemberSearchRow {
    pub user_id: String,
    pub joined_at: u64,
    pub nick: Option<String>,
    pub join_source_type: Option<u8>,
    pub source_invite_code: Option<String>,
    pub inviter_id: Option<String>,
    pub username: String,
    pub discriminator: String,
    pub global_name: Option<String>,
    pub bot: bool,
}

#[derive(Debug, Clone, Serialize, Default, PartialEq, Eq)]
pub struct GuildMemberSearchSupplemental {
    pub join_source_type: Option<u8>,
    pub source_invite_code: Option<String>,
    pub inviter_id: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GuildMemberSearchResult {
    pub id: String,
    pub guild_id: String,
    pub user_id: String,
    pub username: String,
    pub discriminator: String,
    pub global_name: Option<String>,
    pub nickname: Option<String>,
    pub role_ids: Vec<String>,
    pub joined_at: u64,
    pub supplemental: GuildMemberSearchSupplemental,
    pub is_bot: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct GuildMemberSearchResponse {
    pub guild_id: String,
    pub members: Vec<GuildMemberSearchResult>,
    pub page_result_count: usize,
    pub total_result_count: u64,
    pub indexing: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeout_status_controls_mute_and_iso_timestamp() {
        let now_ms = Utc::now().timestamp_millis().max(0) as u64;

        let none = GuildMemberFields::new(None, vec![], now_ms, None);
        assert!(!none.mute);
        assert_eq!(none.communication_disabled_until, None);

        let past =
            GuildMemberFields::new(None, vec![], now_ms, Some(now_ms.saturating_sub(60_000)));
        assert!(!past.mute);
        assert!(past.communication_disabled_until.is_some());

        let future = GuildMemberFields::new(None, vec![], now_ms, Some(now_ms + 120_000));
        assert!(future.mute);
        assert!(future.communication_disabled_until.is_some());
    }
}
