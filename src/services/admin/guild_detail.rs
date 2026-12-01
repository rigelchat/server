use std::collections::{HashMap, HashSet};

use sqlx::{FromRow, mysql::MySqlPool};

use crate::constants::channel::ChannelType;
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
    pub joined_at: u64,
    pub role_count: i64,
}

#[derive(Debug, Clone, FromRow)]
pub struct GuildChannelPreview {
    pub id: String,
    pub parent_id: Option<String>,
    pub name: String,
    pub kind: u32,
    pub nsfw: bool,
    pub rate_limit_per_user: u32,
    pub message_count: i64,
    #[sqlx(skip)]
    pub depth: u8,
}

impl GuildChannelPreview {
    pub fn prefix(&self) -> &'static str {
        match self.kind {
            2 => "[V]",
            4 => "[CAT]",
            5 => "[ANN]",
            15 => "[FRM]",
            16 => "[MED]",
            10..=12 => "[THR]",
            998 => "[LNK]",
            _ => "#",
        }
    }
}

#[derive(Debug, Clone, FromRow)]
pub struct GuildRolePreview {
    pub id: String,
    pub name: String,
    pub position: u32,
    pub color: u32,
    pub hoist: bool,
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
    pub inviter_username: String,
    pub uses: u32,
    pub max_uses: u32,
    pub expires_at: Option<u64>,
}

#[derive(Debug, Clone, FromRow)]
pub struct GuildBanPreview {
    pub user_id: String,
    pub username: String,
    pub reason: Option<String>,
    pub banned_at: u64,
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
    pub message_count: i64,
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

fn sort_channels_tree(channels: Vec<GuildChannelPreview>) -> Vec<GuildChannelPreview> {
    let category_kind = ChannelType::GuildCategory as u32;
    let mut threads_by_parent: HashMap<String, Vec<GuildChannelPreview>> = HashMap::new();
    let mut children_by_cat: HashMap<String, Vec<GuildChannelPreview>> = HashMap::new();
    let mut categories: Vec<GuildChannelPreview> = Vec::new();
    let mut top_level: Vec<GuildChannelPreview> = Vec::new();

    for ch in channels {
        if ChannelType::is_thread(ch.kind) {
            if let Some(ref pid) = ch.parent_id {
                threads_by_parent.entry(pid.clone()).or_default().push(ch);
            } else {
                top_level.push(ch);
            }
        } else if ch.kind == category_kind {
            categories.push(ch);
        } else if let Some(ref pid) = ch.parent_id {
            children_by_cat.entry(pid.clone()).or_default().push(ch);
        } else {
            top_level.push(ch);
        }
    }

    let mut out = Vec::new();
    let mut emitted = HashSet::new();

    for mut ch in top_level {
        ch.depth = 0;
        let cid = ch.id.clone();
        emitted.insert(cid.clone());
        out.push(ch);
        if let Some(threads) = threads_by_parent.remove(&cid) {
            for mut t in threads {
                t.depth = 1;
                emitted.insert(t.id.clone());
                out.push(t);
            }
        }
    }

    for mut cat in categories {
        cat.depth = 0;
        let cat_id = cat.id.clone();
        emitted.insert(cat_id.clone());
        out.push(cat);
        if let Some(children) = children_by_cat.remove(&cat_id) {
            for mut ch in children {
                ch.depth = 1;
                let cid = ch.id.clone();
                emitted.insert(cid.clone());
                out.push(ch);
                if let Some(threads) = threads_by_parent.remove(&cid) {
                    for mut t in threads {
                        t.depth = 2;
                        emitted.insert(t.id.clone());
                        out.push(t);
                    }
                }
            }
        }
    }

    for (_, orphans) in children_by_cat {
        for mut ch in orphans {
            if emitted.insert(ch.id.clone()) {
                ch.depth = 0;
                out.push(ch);
            }
        }
    }
    for (_, orphan_threads) in threads_by_parent {
        for mut t in orphan_threads {
            if emitted.insert(t.id.clone()) {
                t.depth = 0;
                out.push(t);
            }
        }
    }

    out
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

    let message_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM messages m INNER JOIN channels c ON c.id = m.channel_id WHERE c.guild_id = ?",
    )
    .bind(guild_id)
    .fetch_one(db)
    .await?;

    let members = sqlx::query_as::<_, GuildMemberPreview>(
        r#"
        SELECT
            gm.user_id, u.username, u.bot, gm.nick, gm.joined_at,
            (SELECT COUNT(*) FROM guild_member_roles gmr WHERE gmr.guild_id = gm.guild_id AND gmr.user_id = gm.user_id AND gmr.role_id != gm.guild_id) AS role_count
        FROM guild_members gm
        INNER JOIN users u ON u.id = gm.user_id
        WHERE gm.guild_id = ?
        ORDER BY gm.joined_at ASC
        LIMIT 100
        "#,
    )
    .bind(guild_id)
    .fetch_all(db)
    .await?;

    let raw_channels = sqlx::query_as::<_, GuildChannelPreview>(
        r#"
        SELECT
            c.id, c.parent_id, c.name, c.type AS kind, c.nsfw, c.rate_limit_per_user,
            (SELECT COUNT(*) FROM messages m WHERE m.channel_id = c.id) AS message_count
        FROM channels c
        WHERE c.guild_id = ?
        ORDER BY c.position ASC, CAST(c.id AS UNSIGNED) ASC
        LIMIT 150
        "#,
    )
    .bind(guild_id)
    .fetch_all(db)
    .await?;

    let channel_names: HashMap<String, String> = raw_channels
        .iter()
        .map(|c| (c.id.clone(), c.name.clone()))
        .collect();

    let system_channel_name = extra
        .system_channel_id
        .as_deref()
        .and_then(|id| channel_names.get(id).cloned());
    let rules_channel_name = extra
        .rules_channel_id
        .as_deref()
        .and_then(|id| channel_names.get(id).cloned());
    let afk_channel_name = extra
        .afk_channel_id
        .as_deref()
        .and_then(|id| channel_names.get(id).cloned());

    let channels = sort_channels_tree(raw_channels);

    let roles = sqlx::query_as::<_, GuildRolePreview>(
        r#"
        SELECT
            r.id, r.name, r.position, r.color, r.hoist, r.permissions,
            (SELECT COUNT(*) FROM guild_member_roles gmr WHERE gmr.guild_id = r.guild_id AND gmr.role_id = r.id) AS member_count
        FROM roles r
        WHERE r.guild_id = ?
        ORDER BY r.position DESC, CAST(r.id AS UNSIGNED) DESC
        LIMIT 100
        "#,
    )
    .bind(guild_id)
    .fetch_all(db)
    .await?;

    let invites = sqlx::query_as::<_, GuildInvitePreview>(
        r#"
        SELECT
            i.code, c.name AS channel_name,
            COALESCE(u.username, i.inviter_id) AS inviter_username,
            i.uses, i.max_uses, i.expires_at
        FROM invites i
        INNER JOIN channels c ON c.id = i.channel_id
        LEFT JOIN users u ON u.id = i.inviter_id
        WHERE i.guild_id = ?
        ORDER BY i.created_at DESC
        LIMIT 100
        "#,
    )
    .bind(guild_id)
    .fetch_all(db)
    .await?;

    let now_ms = chrono::Utc::now().timestamp_millis().max(0) as u64;
    let bans = sqlx::query_as::<_, GuildBanPreview>(
        r#"
        SELECT gb.user_id, COALESCE(u.username, gb.user_id) AS username, gb.reason, gb.banned_at
        FROM guild_bans gb
        LEFT JOIN users u ON u.id = gb.user_id
        WHERE gb.guild_id = ? AND (gb.expires_at IS NULL OR gb.expires_at > ?)
        ORDER BY gb.banned_at DESC
        LIMIT 100
        "#,
    )
    .bind(guild_id)
    .bind(now_ms)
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
        message_count,
        members,
        channels,
        roles,
        invites,
        bans,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_ch(id: &str, parent_id: Option<&str>, kind: u32) -> GuildChannelPreview {
        GuildChannelPreview {
            id: id.into(),
            parent_id: parent_id.map(str::to_string),
            name: id.into(),
            kind,
            nsfw: false,
            rate_limit_per_user: 0,
            message_count: 0,
            depth: 0,
        }
    }

    #[test]
    fn sorts_channels_into_category_and_thread_tree() {
        let input = vec![
            mk_ch("t1", Some("ch1"), ChannelType::PublicThread as u32),
            mk_ch("ch1", Some("cat1"), ChannelType::GuildText as u32),
            mk_ch("cat1", None, ChannelType::GuildCategory as u32),
            mk_ch("top", None, ChannelType::GuildText as u32),
        ];
        let sorted = sort_channels_tree(input);
        let pairs: Vec<(&str, u8)> = sorted.iter().map(|c| (c.id.as_str(), c.depth)).collect();
        assert_eq!(pairs, vec![("top", 0), ("cat1", 0), ("ch1", 1), ("t1", 2)]);
    }
}
