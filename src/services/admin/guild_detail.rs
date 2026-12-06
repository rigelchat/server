use std::collections::{HashMap, HashSet};

use sqlx::{FromRow, MySql, QueryBuilder, mysql::MySqlPool};

use crate::constants::audit_log::AuditLogActionType;
use crate::constants::channel::ChannelType;
use crate::constants::flags::PermissionFlags;
use crate::error::AppError;
use crate::models::audit_log::{AuditLogChange, AuditLogOptions};
use crate::models::guild_member::is_timeout_active;
use crate::services::queries;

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
    pub communication_disabled_until: Option<u64>,
    pub joined_at: u64,
    pub role_count: i64,
    #[sqlx(skip)]
    pub role_ids: Vec<String>,
}

impl GuildMemberPreview {
    pub fn is_timed_out(&self, now_ms: u64) -> bool {
        is_timeout_active(self.communication_disabled_until, now_ms)
    }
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

#[derive(Debug, Clone, FromRow)]
struct GuildAuditLogPreviewRow {
    id: String,
    user_id: String,
    target_id: Option<String>,
    action_type: u32,
    reason: Option<String>,
    options_json: Option<String>,
    changes_json: Option<String>,
    created_at: u64,
}

#[derive(Debug, Clone)]
pub struct GuildAuditLogPreview {
    pub id: String,
    pub action_type: u32,
    pub actor_id: String,
    pub actor_username: String,
    pub target_id: Option<String>,
    pub target_label: Option<String>,
    pub reason: Option<String>,
    pub changes_summary: Option<String>,
    pub created_at: u64,
}

impl GuildAuditLogPreview {
    pub fn action_label(&self) -> &'static str {
        match AuditLogActionType::try_from_u32(self.action_type) {
            Some(AuditLogActionType::GuildUpdate) => "Guild Update",
            Some(AuditLogActionType::ChannelCreate) => "Channel Create",
            Some(AuditLogActionType::ChannelUpdate) => "Channel Update",
            Some(AuditLogActionType::ChannelDelete) => "Channel Delete",
            Some(AuditLogActionType::ChannelOverwriteCreate) => "Overwrite Create",
            Some(AuditLogActionType::ChannelOverwriteUpdate) => "Overwrite Update",
            Some(AuditLogActionType::ChannelOverwriteDelete) => "Overwrite Delete",
            Some(AuditLogActionType::MemberKick) => "Member Kick",
            Some(AuditLogActionType::MemberPrune) => "Member Prune",
            Some(AuditLogActionType::MemberBanAdd) => "Member Ban",
            Some(AuditLogActionType::MemberBanRemove) => "Member Unban",
            Some(AuditLogActionType::MemberUpdate) => "Member Update",
            Some(AuditLogActionType::MemberRoleUpdate) => "Member Roles",
            Some(AuditLogActionType::MemberMove) => "Member Move",
            Some(AuditLogActionType::MemberDisconnect) => "Member Disconnect",
            Some(AuditLogActionType::BotAdd) => "Bot Add",
            Some(AuditLogActionType::RoleCreate) => "Role Create",
            Some(AuditLogActionType::RoleUpdate) => "Role Update",
            Some(AuditLogActionType::RoleDelete) => "Role Delete",
            Some(AuditLogActionType::InviteCreate) => "Invite Create",
            Some(AuditLogActionType::InviteUpdate) => "Invite Update",
            Some(AuditLogActionType::InviteDelete) => "Invite Delete",
            Some(AuditLogActionType::WebhookCreate) => "Webhook Create",
            Some(AuditLogActionType::WebhookUpdate) => "Webhook Update",
            Some(AuditLogActionType::WebhookDelete) => "Webhook Delete",
            Some(AuditLogActionType::EmojiCreate) => "Emoji Create",
            Some(AuditLogActionType::EmojiUpdate) => "Emoji Update",
            Some(AuditLogActionType::EmojiDelete) => "Emoji Delete",
            Some(AuditLogActionType::MessageDelete) => "Message Delete",
            Some(AuditLogActionType::MessageBulkDelete) => "Bulk Delete",
            Some(AuditLogActionType::MessagePin) => "Message Pin",
            Some(AuditLogActionType::MessageUnpin) => "Message Unpin",
            Some(AuditLogActionType::StickerCreate) => "Sticker Create",
            Some(AuditLogActionType::StickerUpdate) => "Sticker Update",
            Some(AuditLogActionType::StickerDelete) => "Sticker Delete",
            Some(AuditLogActionType::ThreadCreate) => "Thread Create",
            Some(AuditLogActionType::ThreadUpdate) => "Thread Update",
            Some(AuditLogActionType::ThreadDelete) => "Thread Delete",
            None => "Unknown",
        }
    }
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
    pub audit_logs: Vec<GuildAuditLogPreview>,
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

    let mut members = sqlx::query_as::<_, GuildMemberPreview>(
        r#"
        SELECT
            gm.user_id, u.username, u.bot, gm.nick, gm.communication_disabled_until, gm.joined_at,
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

    let member_user_ids: Vec<String> = members.iter().map(|m| m.user_id.clone()).collect();
    let mut member_roles_map =
        queries::fetch_member_roles_for_users(db, guild_id, &member_user_ids).await?;
    for member in &mut members {
        if let Some(role_ids) = member_roles_map.remove(&member.user_id) {
            member.role_ids = role_ids;
        }
    }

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

    let audit_rows = sqlx::query_as::<_, GuildAuditLogPreviewRow>(
        r#"
        SELECT id, user_id, target_id, action_type, reason, options_json, changes_json, created_at
        FROM guild_audit_logs
        WHERE guild_id = ?
        ORDER BY id_num DESC
        LIMIT 100
        "#,
    )
    .bind(guild_id)
    .fetch_all(db)
    .await?;

    let role_names: HashMap<String, String> = roles
        .iter()
        .map(|r| (r.id.clone(), r.name.clone()))
        .collect();
    let audit_logs = hydrate_audit_logs(db, audit_rows, &channel_names, &role_names).await?;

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
        audit_logs,
    })
}

fn is_user_target_action(action: Option<AuditLogActionType>) -> bool {
    matches!(
        action,
        Some(
            AuditLogActionType::MemberKick
                | AuditLogActionType::MemberPrune
                | AuditLogActionType::MemberBanAdd
                | AuditLogActionType::MemberBanRemove
                | AuditLogActionType::MemberUpdate
                | AuditLogActionType::MemberRoleUpdate
                | AuditLogActionType::MemberMove
                | AuditLogActionType::MemberDisconnect
                | AuditLogActionType::BotAdd
        )
    )
}

fn format_audit_value_brief(opt: Option<&serde_json::Value>) -> String {
    match opt {
        None | Some(serde_json::Value::Null) => "-".to_string(),
        Some(serde_json::Value::String(s)) => {
            if s.chars().count() > 24 {
                let truncated: String = s.chars().take(21).collect();
                format!("{truncated}...")
            } else {
                s.clone()
            }
        }
        Some(serde_json::Value::Bool(b)) => b.to_string(),
        Some(serde_json::Value::Number(n)) => n.to_string(),
        Some(serde_json::Value::Array(arr)) => format!("[{}]", arr.len()),
        Some(serde_json::Value::Object(_)) => "{...}".to_string(),
    }
}

fn summarize_audit_changes(changes_json: Option<&str>) -> Option<String> {
    let parsed: Vec<AuditLogChange> = changes_json.and_then(|s| serde_json::from_str(s).ok())?;
    if parsed.is_empty() {
        return None;
    }
    if parsed.len() == 1 {
        let c = &parsed[0];
        return Some(format!(
            "{}: {} -> {}",
            c.key,
            format_audit_value_brief(c.old_value.as_ref()),
            format_audit_value_brief(c.new_value.as_ref())
        ));
    }
    let keys: Vec<&str> = parsed.iter().take(4).map(|c| c.key.as_str()).collect();
    let mut joined = keys.join(", ");
    if parsed.len() > 4 {
        joined.push_str(&format!(" (+{})", parsed.len() - 4));
    }
    Some(joined)
}

async fn hydrate_audit_logs(
    db: &MySqlPool,
    rows: Vec<GuildAuditLogPreviewRow>,
    channel_names: &HashMap<String, String>,
    role_names: &HashMap<String, String>,
) -> Result<Vec<GuildAuditLogPreview>, AppError> {
    if rows.is_empty() {
        return Ok(Vec::new());
    }

    let mut user_ids_set = HashSet::new();
    for row in &rows {
        if row.user_id != "0" {
            user_ids_set.insert(row.user_id.clone());
        }
        let action = AuditLogActionType::try_from_u32(row.action_type);
        if is_user_target_action(action)
            && let Some(ref tid) = row.target_id
            && tid != "0"
        {
            user_ids_set.insert(tid.clone());
        }
    }

    let mut usernames_by_id: HashMap<String, String> = HashMap::new();
    let user_ids: Vec<String> = user_ids_set.into_iter().collect();
    for chunk in user_ids.chunks(500) {
        let mut qb =
            QueryBuilder::<MySql>::new("SELECT id, username, deleted FROM users WHERE id IN (");
        let mut sep = qb.separated(", ");
        for uid in chunk {
            sep.push_bind(uid);
        }
        qb.push(")");
        let fetched: Vec<(String, String, bool)> = qb.build_query_as().fetch_all(db).await?;
        for (uid, uname, deleted) in fetched {
            let label = if deleted {
                "Deleted User".to_string()
            } else {
                uname
            };
            usernames_by_id.insert(uid, label);
        }
    }

    let out = rows
        .into_iter()
        .map(|row| {
            let action = AuditLogActionType::try_from_u32(row.action_type);
            let actor_username = if row.user_id == "0" {
                "System".to_string()
            } else {
                usernames_by_id
                    .get(&row.user_id)
                    .cloned()
                    .unwrap_or_else(|| row.user_id.clone())
            };
            let target_label = row
                .target_id
                .as_deref()
                .map(|tid| {
                    if is_user_target_action(action) {
                        if tid == "0" {
                            "System".to_string()
                        } else {
                            usernames_by_id
                                .get(tid)
                                .cloned()
                                .unwrap_or_else(|| tid.to_string())
                        }
                    } else if matches!(
                        action,
                        Some(
                            AuditLogActionType::ChannelCreate
                                | AuditLogActionType::ChannelUpdate
                                | AuditLogActionType::ChannelDelete
                                | AuditLogActionType::ChannelOverwriteCreate
                                | AuditLogActionType::ChannelOverwriteUpdate
                                | AuditLogActionType::ChannelOverwriteDelete
                                | AuditLogActionType::ThreadCreate
                                | AuditLogActionType::ThreadUpdate
                                | AuditLogActionType::ThreadDelete
                        )
                    ) {
                        channel_names
                            .get(tid)
                            .map(|n| format!("#{n}"))
                            .unwrap_or_else(|| tid.to_string())
                    } else if matches!(
                        action,
                        Some(
                            AuditLogActionType::RoleCreate
                                | AuditLogActionType::RoleUpdate
                                | AuditLogActionType::RoleDelete
                        )
                    ) {
                        role_names
                            .get(tid)
                            .map(|n| format!("@{n}"))
                            .unwrap_or_else(|| tid.to_string())
                    } else if action == Some(AuditLogActionType::GuildUpdate) {
                        "Guild".to_string()
                    } else {
                        tid.to_string()
                    }
                })
                .or_else(|| {
                    let opts = row
                        .options_json
                        .as_deref()
                        .and_then(|s| serde_json::from_str::<AuditLogOptions>(s).ok())?;
                    opts.channel_id.map(|cid| {
                        channel_names
                            .get(&cid)
                            .map(|n| format!("#{n}"))
                            .unwrap_or(cid)
                    })
                });
            let changes_summary = summarize_audit_changes(row.changes_json.as_deref());

            GuildAuditLogPreview {
                id: row.id,
                action_type: row.action_type,
                actor_id: row.user_id,
                actor_username,
                target_id: row.target_id,
                target_label,
                reason: row.reason,
                changes_summary,
                created_at: row.created_at,
            }
        })
        .collect();

    Ok(out)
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

    #[test]
    fn audit_log_preview_labels_actions_and_summarizes_changes() {
        let preview = GuildAuditLogPreview {
            id: "1".into(),
            action_type: AuditLogActionType::BotAdd as u32,
            actor_id: "0".into(),
            actor_username: "System".into(),
            target_id: Some("2".into()),
            target_label: Some("Parrot".into()),
            reason: None,
            changes_summary: summarize_audit_changes(Some(
                r#"[{"key":"nick","old_value":null,"new_value":"Helper"}]"#,
            )),
            created_at: 0,
        };
        assert_eq!(preview.action_label(), "Bot Add");
        assert_eq!(
            preview.changes_summary.as_deref(),
            Some("nick: - -> Helper")
        );

        let multi = summarize_audit_changes(Some(
            r#"[{"key":"a"},{"key":"b"},{"key":"c"},{"key":"d"},{"key":"e"}]"#,
        ));
        assert_eq!(multi.as_deref(), Some("a, b, c, d (+1)"));
        assert_eq!(summarize_audit_changes(None), None);
    }

    #[test]
    fn member_preview_checks_timeout_activity() {
        let mut m = GuildMemberPreview {
            user_id: "1".into(),
            username: "alice".into(),
            bot: false,
            nick: None,
            communication_disabled_until: None,
            joined_at: 0,
            role_count: 0,
            role_ids: Vec::new(),
        };
        assert!(!m.is_timed_out(1_000));
        m.communication_disabled_until = Some(2_000);
        assert!(m.is_timed_out(1_000));
        assert!(!m.is_timed_out(2_000));
    }
}
