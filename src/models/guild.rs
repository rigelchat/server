use serde::Serialize;
use sqlx::FromRow;

use crate::constants::guild::effective_guild_features;
use crate::models::channel::ChannelResponse;
use crate::models::emoji::GuildEmoji;
use crate::models::gateway::presence::GatewayPresence;
use crate::models::guild_member::GatewayGuildMember;
use crate::models::role::Role;
use crate::models::serde_helpers::serialize_millis_iso;
use crate::models::sticker::GuildSticker;
use crate::models::thread::ThreadResponse;
use crate::services::entitlement_service::{
    visible_guild_banner, visible_guild_embed_splash, visible_guild_icon, visible_guild_splash,
};
use crate::settings::RuntimeSettings;

#[derive(Debug, Clone, FromRow)]
pub struct GuildRow {
    pub id: String,
    pub created_at: u64,
    pub owner_id: String,
    pub name: String,
    pub icon: Option<String>,
    pub banner: Option<String>,
    pub banner_width: Option<u32>,
    pub banner_height: Option<u32>,
    pub splash: Option<String>,
    pub splash_width: Option<u32>,
    pub splash_height: Option<u32>,
    pub splash_card_alignment: u8,
    pub embed_splash: Option<String>,
    pub embed_splash_width: Option<u32>,
    pub embed_splash_height: Option<u32>,
    pub rules_channel_id: Option<String>,
    pub vanity_url_code: Option<String>,
    pub afk_channel_id: Option<String>,
    pub afk_timeout: u32,
    pub system_channel_id: Option<String>,
    pub system_channel_flags: u32,
    pub discoverable: bool,
    pub verification_level: u8,
    pub default_message_notifications: u8,
    pub explicit_content_filter: u8,
    pub nsfw: bool,
    pub feature_flags: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct Guild {
    pub id: String,
    pub name: String,
    pub icon: Option<String>,
    pub banner: Option<String>,
    pub banner_width: Option<u32>,
    pub banner_height: Option<u32>,
    pub splash: Option<String>,
    pub splash_width: Option<u32>,
    pub splash_height: Option<u32>,
    pub splash_card_alignment: u8,
    pub embed_splash: Option<String>,
    pub embed_splash_width: Option<u32>,
    pub embed_splash_height: Option<u32>,
    pub vanity_url_code: Option<String>,
    pub owner_id: String,
    pub system_channel_id: Option<String>,
    pub system_channel_flags: u32,
    pub rules_channel_id: Option<String>,
    pub afk_channel_id: Option<String>,
    pub afk_timeout: u32,
    pub features: Vec<String>,
    pub badge_ids: Vec<String>,
    pub verification_level: u8,
    pub mfa_level: u8,
    pub nsfw_level: u8,
    pub nsfw: bool,
    pub content_warning_level: u8,
    pub content_warning_text: Option<String>,
    pub explicit_content_filter: u8,
    pub default_message_notifications: u8,
    pub disabled_operations: u8,
    pub message_history_cutoff: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permissions: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub roles: Option<Vec<Role>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub emojis: Option<Vec<GuildEmoji>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stickers: Option<Vec<GuildSticker>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channels: Option<Vec<ChannelResponse>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub member_count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub online_count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approximate_member_count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approximate_presence_count: Option<u64>,
}

pub type GatewayGuildProperties = Guild;

impl Guild {
    pub fn from_row_with_settings(settings: &RuntimeSettings, g: GuildRow) -> Self {
        let features = effective_guild_features(
            g.discoverable,
            g.feature_flags,
            settings.community.premium_everyone,
        );
        let icon = visible_guild_icon(g.icon.as_deref(), &features);
        let (banner, banner_width, banner_height) = visible_guild_banner(
            g.banner.as_deref(),
            g.banner_width,
            g.banner_height,
            &features,
        );
        let (splash, splash_width, splash_height) = visible_guild_splash(
            g.splash.as_deref(),
            g.splash_width,
            g.splash_height,
            &features,
        );
        let (embed_splash, embed_splash_width, embed_splash_height) = visible_guild_embed_splash(
            g.embed_splash.as_deref(),
            g.embed_splash_width,
            g.embed_splash_height,
            &features,
        );
        Self {
            id: g.id,
            name: g.name,
            icon,
            banner,
            banner_width,
            banner_height,
            splash,
            splash_width,
            splash_height,
            splash_card_alignment: g.splash_card_alignment,
            embed_splash,
            embed_splash_width,
            embed_splash_height,
            vanity_url_code: g.vanity_url_code,
            owner_id: g.owner_id,
            system_channel_id: g.system_channel_id,
            system_channel_flags: g.system_channel_flags,
            rules_channel_id: g.rules_channel_id,
            afk_channel_id: g.afk_channel_id,
            afk_timeout: g.afk_timeout,
            features,
            badge_ids: vec![],
            verification_level: g.verification_level,
            mfa_level: 0,
            nsfw_level: if g.nsfw { 3 } else { 0 },
            nsfw: g.nsfw,
            content_warning_level: 0,
            content_warning_text: None,
            explicit_content_filter: g.explicit_content_filter,
            default_message_notifications: g.default_message_notifications,
            disabled_operations: 0,
            message_history_cutoff: None,
            permissions: None,
            roles: None,
            emojis: None,
            stickers: None,
            channels: None,
            member_count: None,
            online_count: None,
            approximate_member_count: None,
            approximate_presence_count: None,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct GatewayGuild<M = GatewayGuildMember> {
    pub id: String,
    #[serde(serialize_with = "serialize_millis_iso")]
    pub joined_at: u64,
    pub member_count: u64,
    pub online_count: u64,
    pub channels: Vec<ChannelResponse>,
    pub roles: Vec<Role>,
    pub members: Vec<M>,
    pub emojis: Vec<GuildEmoji>,
    pub stickers: Vec<GuildSticker>,
    pub presences: Vec<GatewayPresence>,
    pub voice_states: Vec<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub threads: Option<Vec<ThreadResponse>>,
    pub properties: GatewayGuildProperties,
}
