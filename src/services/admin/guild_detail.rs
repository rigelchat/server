use std::collections::HashMap;

use sqlx::{FromRow, mysql::MySqlPool};

use crate::constants::flags::PermissionFlags;
use crate::error::AppError;

#[derive(Debug, Clone, FromRow)]
struct GuildExtraMetaRow {
    default_message_notifications: u8,
    explicit_content_filter: u8,
    afk_timeout: u32,
    system_channel_id: Option<String>,
    rules_channel_id: Option<String>,
    afk_channel_id: Option<String>,
}

#[derive(Debug, Clone, FromRow)]
pub struct GuildMemberPreview {
    pub user_id: String,
    pub username: String,
    pub bot: bool,
    pub nick: Option<String>,
}

#[derive(Debug, Clone, FromRow)]
pub struct GuildChannelPreview {
    pub id: String,
    pub name: String,
    pub kind: u32,
    pub nsfw: bool,
    pub message_count: i64,
}

impl GuildChannelPreview {
    pub fn prefix(&self) -> &'static str {
        match self.kind {
            2 => "🔊",
            4 => "📁",
            5 => "📣",
            15 | 16 => "💬",
            10..=12 => "🧵",
            998 => "🔗",
            _ => "#",
        }
    }
}

#[derive(Debug, Clone, FromRow)]
pub struct GuildRolePreview {
    pub name: String,
    pub permissions: u64,
    pub member_count: i64,
}

impl GuildRolePreview {
    pub fn is_admin(&self) -> bool {
        PermissionFlags::from_bits_truncate(self.permissions)
            .contains(PermissionFlags::ADMINISTRATOR)
    }
}

#[derive(Debug, Clone, FromRow)]
pub struct GuildInvitePreview {
    pub code: String,
    pub channel_name: String,
    pub uses: u32,
    pub max_uses: u32,
}

#[derive(Debug, Clone, FromRow)]
pub struct GuildBanPreview {
    pub username: String,
    pub reason: Option<String>,
}

#[derive(Debug, Clone)]
pub struct GuildSnapshot {
    pub guild_id: String,
    pub default_message_notifications: u8,
    pub explicit_content_filter: u8,
    pub afk_timeout: u32,
    pub system_channel_name: Option<String>,
    pub rules_channel_name: Option<String>,
    pub afk_channel_name: Option<String>,
    pub members: Vec<GuildMemberPreview>,
    pub channels: Vec<GuildChannelPreview>,
    pub roles: Vec<GuildRolePreview>,
    pub invites: Vec<GuildInvitePreview>,
    pub bans: Vec<GuildBanPreview>,
}

impl GuildSnapshot {
    pub fn notifications_label(&self) -> &'static str {
        match self.default_message_notifications {
            0 => "All",
            1 => "@mentions",
            _ => "?",
        }
    }

    pub fn explicit_filter_label(&self) -> &'static str {
        match self.explicit_content_filter {
            0 => "Off",
            1 => "No Roles",
            2 => "All",
            _ => "?",
        }
    }
}

pub async fn fetch_guild_snapshot(
    db: &MySqlPool,
    guild_id: &str,
) -> Result<GuildSnapshot, AppError> {
    let extra = sqlx::query_as::<_, GuildExtraMetaRow>(
        r#"
        SELECT
            default_message_notifications, explicit_content_filter, afk_timeout,
            system_channel_id, rules_channel_id, afk_channel_id
        FROM guilds
        WHERE id = ?
        LIMIT 1
        "#,
    )
    .bind(guild_id)
    .fetch_optional(db)
    .await?
    .ok_or_else(AppError::unknown_guild)?;

    let members = sqlx::query_as::<_, GuildMemberPreview>(
        r#"
        SELECT gm.user_id, u.username, u.bot, gm.nick
        FROM guild_members gm
        INNER JOIN users u ON u.id = gm.user_id
        WHERE gm.guild_id = ?
        ORDER BY gm.joined_at ASC
        LIMIT 25
        "#,
    )
    .bind(guild_id)
    .fetch_all(db)
    .await?;

    let channels = sqlx::query_as::<_, GuildChannelPreview>(
        r#"
        SELECT
            c.id, c.name, c.type AS kind, c.nsfw,
            (SELECT COUNT(*) FROM messages m WHERE m.channel_id = c.id) AS message_count
        FROM channels c
        WHERE c.guild_id = ?
        ORDER BY c.position ASC, CAST(c.id AS UNSIGNED) ASC
        LIMIT 30
        "#,
    )
    .bind(guild_id)
    .fetch_all(db)
    .await?;

    let channel_names: HashMap<&str, &str> = channels
        .iter()
        .map(|c| (c.id.as_str(), c.name.as_str()))
        .collect();

    let system_channel_name = extra
        .system_channel_id
        .as_deref()
        .and_then(|id| channel_names.get(id).map(|s| (*s).to_string()));
    let rules_channel_name = extra
        .rules_channel_id
        .as_deref()
        .and_then(|id| channel_names.get(id).map(|s| (*s).to_string()));
    let afk_channel_name = extra
        .afk_channel_id
        .as_deref()
        .and_then(|id| channel_names.get(id).map(|s| (*s).to_string()));

    let roles = sqlx::query_as::<_, GuildRolePreview>(
        r#"
        SELECT
            r.name, r.permissions,
            (SELECT COUNT(*) FROM guild_member_roles gmr WHERE gmr.guild_id = r.guild_id AND gmr.role_id = r.id) AS member_count
        FROM roles r
        WHERE r.guild_id = ?
        ORDER BY r.position DESC, CAST(r.id AS UNSIGNED) DESC
        LIMIT 25
        "#,
    )
    .bind(guild_id)
    .fetch_all(db)
    .await?;

    let invites = sqlx::query_as::<_, GuildInvitePreview>(
        r#"
        SELECT i.code, c.name AS channel_name, i.uses, i.max_uses
        FROM invites i
        INNER JOIN channels c ON c.id = i.channel_id
        WHERE i.guild_id = ?
        ORDER BY i.created_at DESC
        LIMIT 15
        "#,
    )
    .bind(guild_id)
    .fetch_all(db)
    .await?;

    let bans = sqlx::query_as::<_, GuildBanPreview>(
        r#"
        SELECT COALESCE(u.username, gb.user_id) AS username, gb.reason
        FROM guild_bans gb
        LEFT JOIN users u ON u.id = gb.user_id
        WHERE gb.guild_id = ?
        ORDER BY gb.banned_at DESC
        LIMIT 15
        "#,
    )
    .bind(guild_id)
    .fetch_all(db)
    .await?;

    Ok(GuildSnapshot {
        guild_id: guild_id.to_string(),
        default_message_notifications: extra.default_message_notifications,
        explicit_content_filter: extra.explicit_content_filter,
        afk_timeout: extra.afk_timeout,
        system_channel_name,
        rules_channel_name,
        afk_channel_name,
        members,
        channels,
        roles,
        invites,
        bans,
    })
}
