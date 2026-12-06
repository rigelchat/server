use std::collections::{HashMap, HashSet};

use chrono::Utc;
use serde_json::Value;
use sqlx::{FromRow, MySql, QueryBuilder, mysql::MySqlPool};

use crate::constants::audit_log::{AuditLogActionType, JoinSourceType};
use crate::constants::channel::ChannelType;
use crate::constants::flags::PermissionFlags;
use crate::constants::guild::{
    DiscoveryApplicationStatus, DiscoveryCategory, GuildPerkFlags, VerificationLevel,
};
use crate::constants::limits::{
    MAX_GUILD_ROLES, MAX_INVITE_AGE_SECONDS, MAX_INVITE_USES, MAX_INVITES_PER_GUILD,
    MAX_ROLE_NAME_LENGTH, MAX_TIMEOUT_DURATION_MS,
};
use crate::error::{AppError, ValidationCode};
use crate::models::audit_log::{AuditLogChange, AuditLogOptions};
use crate::models::serde_helpers::millis_to_iso;
use crate::services::{
    audit_log_service, ban_service, invite_service, member_service, permission_service, queries,
};
use crate::settings::SettingsStore;
use crate::utils::snowflake::{DISCORD_SNOWFLAKE, validate_snowflake};

use super::escape_like;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GuildFilter {
    #[default]
    All,
    PendingDiscovery,
    Discoverable,
    Nsfw,
    Perks,
}

impl GuildFilter {
    pub const fn next(self) -> Self {
        match self {
            Self::All => Self::PendingDiscovery,
            Self::PendingDiscovery => Self::Discoverable,
            Self::Discoverable => Self::Nsfw,
            Self::Nsfw => Self::Perks,
            Self::Perks => Self::All,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::PendingDiscovery => "Pending",
            Self::Discoverable => "Listed",
            Self::Nsfw => "NSFW",
            Self::Perks => "Perks",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GuildSort {
    #[default]
    PendingFirst,
    Members,
    Newest,
    Name,
}

impl GuildSort {
    pub const fn next(self) -> Self {
        match self {
            Self::PendingFirst => Self::Members,
            Self::Members => Self::Newest,
            Self::Newest => Self::Name,
            Self::Name => Self::PendingFirst,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::PendingFirst => "Pending",
            Self::Members => "Members",
            Self::Newest => "Newest",
            Self::Name => "Name",
        }
    }
}

#[derive(Debug, Clone, FromRow)]
struct AdminGuildRow {
    id: String,
    name: String,
    owner_id: String,
    owner_username: String,
    guild_description: Option<String>,
    vanity_url_code: Option<String>,
    verification_level: u8,
    nsfw: bool,
    discoverable: bool,
    feature_flags: u32,
    created_at: u64,
    member_count: i64,
    channel_count: i64,
    role_count: i64,
    invite_count: i64,
    ban_count: i64,
    discovery_status: Option<String>,
    discovery_description: Option<String>,
    discovery_category_type: Option<u8>,
    discovery_language: Option<String>,
    discovery_applied_at: Option<u64>,
    discovery_review_reason: Option<String>,
    discovery_removal_reason: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AdminGuildItem {
    pub id: String,
    pub name: String,
    pub owner_id: String,
    pub owner_username: String,
    pub guild_description: Option<String>,
    pub vanity_url_code: Option<String>,
    pub verification_level: u8,
    pub nsfw: bool,
    pub discoverable: bool,
    pub feature_flags: u32,
    pub created_at: u64,
    pub member_count: i64,
    pub channel_count: i64,
    pub role_count: i64,
    pub invite_count: i64,
    pub ban_count: i64,
    pub discovery_status: Option<String>,
    pub discovery_description: Option<String>,
    pub discovery_category_type: Option<u8>,
    pub discovery_language: Option<String>,
    pub discovery_applied_at: Option<u64>,
    pub discovery_review_reason: Option<String>,
    pub discovery_removal_reason: Option<String>,
    pub discovery_tags: Vec<String>,
}

impl AdminGuildItem {
    pub fn verification_label(&self) -> &'static str {
        match self.verification_level {
            0 => "None (0)",
            1 => "Low (1)",
            2 => "Medium (2)",
            3 => "High (3)",
            _ => "Very High (4)",
        }
    }

    pub fn discovery_category_name(&self) -> Option<&'static str> {
        self.discovery_category_type
            .map(|c| DiscoveryCategory::from(c).display_name())
    }

    pub fn perk_flags(&self) -> GuildPerkFlags {
        GuildPerkFlags::from_bits_truncate(self.feature_flags)
    }

    pub fn feature_summary(&self, premium_everyone: bool) -> String {
        let mut effective = self.perk_flags();
        if premium_everyone {
            effective |= GuildPerkFlags::PREMIUM_MAX;
        }
        let mut names = Vec::new();
        effective.push_feature_names(&mut names);
        if names.is_empty() {
            "Standard".to_string()
        } else if premium_everyone {
            format!("Global ({})", names.join(", "))
        } else {
            format!("Targeted ({})", names.join(", "))
        }
    }
}

#[derive(Debug, Clone)]
pub struct GuildListPage {
    pub items: Vec<AdminGuildItem>,
    pub total: u64,
}

fn push_guild_filters<'a>(
    qb: &mut QueryBuilder<'a, MySql>,
    pattern: &'a Option<String>,
    exact: &'a Option<String>,
    filter: GuildFilter,
) {
    qb.push(" WHERE 1 = 1");

    match filter {
        GuildFilter::All => {}
        GuildFilter::PendingDiscovery => {
            qb.push(" AND da.status = 'pending'");
        }
        GuildFilter::Discoverable => {
            qb.push(" AND g.discoverable = TRUE");
        }
        GuildFilter::Nsfw => {
            qb.push(" AND g.nsfw = TRUE");
        }
        GuildFilter::Perks => {
            qb.push(" AND g.feature_flags != 0");
        }
    }

    if let (Some(pat), Some(raw)) = (pattern, exact) {
        qb.push(" AND (LOWER(g.name) LIKE ");
        qb.push_bind(pat);
        qb.push(" ESCAPE '!' OR g.id = ");
        qb.push_bind(raw);
        qb.push(")");
    }
}

pub async fn list_guilds_page(
    db: &MySqlPool,
    search: Option<&str>,
    filter: GuildFilter,
    sort: GuildSort,
    limit: u32,
    offset: u32,
) -> Result<GuildListPage, AppError> {
    let limit = limit.clamp(1, 200);
    let (pattern, exact) = match search.map(str::trim).filter(|s| !s.is_empty()) {
        Some(trimmed) => (
            Some(format!("%{}%", escape_like(&trimmed.to_lowercase()))),
            Some(trimmed.to_string()),
        ),
        None => (None, None),
    };

    let mut count_qb = QueryBuilder::<MySql>::new(
        "SELECT COUNT(*) FROM guilds g LEFT JOIN discovery_applications da ON da.guild_id = g.id",
    );
    push_guild_filters(&mut count_qb, &pattern, &exact, filter);
    let total_raw: i64 = count_qb.build_query_scalar().fetch_one(db).await?;
    let total = total_raw.max(0) as u64;

    if total == 0 || u64::from(offset) >= total {
        return Ok(GuildListPage {
            items: Vec::new(),
            total,
        });
    }

    let mut qb = QueryBuilder::<MySql>::new(
        r#"
        SELECT
            g.id, g.name, g.owner_id,
            COALESCE(u.username, '(unknown)') AS owner_username,
            g.description AS guild_description,
            g.vanity_url_code, g.verification_level, g.nsfw, g.discoverable, g.feature_flags, g.created_at,
            (SELECT COUNT(*) FROM guild_members gm WHERE gm.guild_id = g.id) AS member_count,
            (SELECT COUNT(*) FROM channels c WHERE c.guild_id = g.id) AS channel_count,
            (SELECT COUNT(*) FROM roles r WHERE r.guild_id = g.id) AS role_count,
            (SELECT COUNT(*) FROM invites i WHERE i.guild_id = g.id) AS invite_count,
            (SELECT COUNT(*) FROM guild_bans gb WHERE gb.guild_id = g.id) AS ban_count,
            da.status AS discovery_status,
            da.description AS discovery_description,
            da.category_type AS discovery_category_type,
            da.primary_language AS discovery_language,
            da.applied_at AS discovery_applied_at,
            da.review_reason AS discovery_review_reason,
            da.removal_reason AS discovery_removal_reason
        FROM guilds g
        LEFT JOIN users u ON u.id = g.owner_id
        LEFT JOIN discovery_applications da ON da.guild_id = g.id
        "#,
    );
    push_guild_filters(&mut qb, &pattern, &exact, filter);

    match sort {
        GuildSort::PendingFirst => qb.push(
            " ORDER BY (CASE WHEN da.status = 'pending' THEN 0 ELSE 1 END) ASC, g.created_at DESC",
        ),
        GuildSort::Members => qb.push(" ORDER BY member_count DESC, g.created_at DESC"),
        GuildSort::Newest => qb.push(" ORDER BY g.created_at DESC, g.id DESC"),
        GuildSort::Name => qb.push(" ORDER BY LOWER(g.name) ASC, g.id ASC"),
    };

    qb.push(" LIMIT ");
    qb.push_bind(limit);
    qb.push(" OFFSET ");
    qb.push_bind(offset);

    let rows = qb.build_query_as::<AdminGuildRow>().fetch_all(db).await?;
    if rows.is_empty() {
        return Ok(GuildListPage {
            items: Vec::new(),
            total,
        });
    }

    let app_guild_ids: Vec<&str> = rows
        .iter()
        .filter(|r| r.discovery_status.is_some())
        .map(|r| r.id.as_str())
        .collect();

    let mut tags_by_guild: HashMap<String, Vec<String>> = HashMap::new();
    if !app_guild_ids.is_empty() {
        let mut tqb = QueryBuilder::<MySql>::new(
            "SELECT guild_id, tag FROM discovery_application_tags WHERE guild_id IN (",
        );
        let mut sep = tqb.separated(", ");
        for gid in &app_guild_ids {
            sep.push_bind(*gid);
        }
        tqb.push(") ORDER BY position ASC");
        let tag_rows: Vec<(String, String)> = tqb.build_query_as().fetch_all(db).await?;
        for (gid, tag) in tag_rows {
            tags_by_guild.entry(gid).or_default().push(tag);
        }
    }

    let items = rows
        .into_iter()
        .map(|r| {
            let discovery_tags = tags_by_guild.remove(&r.id).unwrap_or_default();
            AdminGuildItem {
                id: r.id,
                name: r.name,
                owner_id: r.owner_id,
                owner_username: r.owner_username,
                guild_description: r.guild_description,
                vanity_url_code: r.vanity_url_code,
                verification_level: r.verification_level,
                nsfw: r.nsfw,
                discoverable: r.discoverable,
                feature_flags: r.feature_flags,
                created_at: r.created_at,
                member_count: r.member_count,
                channel_count: r.channel_count,
                role_count: r.role_count,
                invite_count: r.invite_count,
                ban_count: r.ban_count,
                discovery_status: r.discovery_status,
                discovery_description: r.discovery_description,
                discovery_category_type: r.discovery_category_type,
                discovery_language: r.discovery_language,
                discovery_applied_at: r.discovery_applied_at,
                discovery_review_reason: r.discovery_review_reason,
                discovery_removal_reason: r.discovery_removal_reason,
                discovery_tags,
            }
        })
        .collect();

    Ok(GuildListPage { items, total })
}

pub async fn delete_guild(db: &MySqlPool, media_dir: &str, guild_id: &str) -> Result<(), AppError> {
    let emoji_ids = crate::services::emoji_service::fetch_guild_emoji_ids(db, guild_id).await;
    let sticker_ids = crate::services::sticker_service::fetch_guild_sticker_ids(db, guild_id).await;
    let role_ids = crate::services::role::fetch_guild_role_ids(db, guild_id).await;
    let channel_ids =
        crate::services::attachment_service::fetch_guild_channel_and_thread_ids(db, guild_id).await;
    let res = sqlx::query("DELETE FROM guilds WHERE id = ?")
        .bind(guild_id)
        .execute(db)
        .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::unknown_guild());
    }
    crate::services::media_service::delete_guild_media_assets(
        media_dir,
        guild_id,
        emoji_ids,
        sticker_ids,
        role_ids,
        channel_ids,
    )
    .await;
    Ok(())
}

pub async fn toggle_guild_nsfw(db: &MySqlPool, guild_id: &str) -> Result<bool, AppError> {
    let mut tx = db.begin().await?;
    let current: Option<bool> =
        sqlx::query_scalar("SELECT nsfw FROM guilds WHERE id = ? FOR UPDATE")
            .bind(guild_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some(nsfw) = current else {
        return Err(AppError::unknown_guild());
    };
    let next = !nsfw;
    sqlx::query("UPDATE guilds SET nsfw = ? WHERE id = ?")
        .bind(next)
        .bind(guild_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(next)
}

pub async fn transfer_ownership(
    db: &MySqlPool,
    guild_id: &str,
    new_owner_id: &str,
) -> Result<(), AppError> {
    let mut tx = db.begin().await?;
    let current_owner: Option<String> =
        sqlx::query_scalar("SELECT owner_id FROM guilds WHERE id = ? FOR UPDATE")
            .bind(guild_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some(owner_id) = current_owner else {
        return Err(AppError::unknown_guild());
    };
    if owner_id == new_owner_id {
        return Err(AppError::validation(
            "owner_id",
            ValidationCode::InvalidFormat,
            "Selected member is already the owner of this community.",
        ));
    }

    let target: Option<(bool,)> = sqlx::query_as(
        r#"
        SELECT u.bot
        FROM guild_members gm
        INNER JOIN users u ON u.id = gm.user_id
        WHERE gm.guild_id = ? AND gm.user_id = ?
        LIMIT 1
        "#,
    )
    .bind(guild_id)
    .bind(new_owner_id)
    .fetch_optional(&mut *tx)
    .await?;

    let Some((is_bot,)) = target else {
        return Err(AppError::unknown_member());
    };
    if is_bot {
        return Err(AppError::validation(
            "owner_id",
            ValidationCode::InvalidFormat,
            "Cannot transfer community ownership to a bot account.",
        ));
    }

    sqlx::query("UPDATE guilds SET owner_id = ? WHERE id = ?")
        .bind(new_owner_id)
        .bind(guild_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;

    audit_log_service::record_admin_best_effort(
        db,
        audit_log_service::RecordAuditLog {
            guild_id,
            actor_id: "0",
            action: AuditLogActionType::GuildUpdate,
            target_id: Some(guild_id),
            reason: None,
            options: AuditLogOptions::default(),
            changes: vec![AuditLogChange {
                key: "owner_id".to_string(),
                old_value: Some(Value::String(owner_id)),
                new_value: Some(Value::String(new_owner_id.to_string())),
            }],
        },
    )
    .await;
    Ok(())
}

pub async fn kick_member(
    db: &MySqlPool,
    media_dir: &str,
    guild_id: &str,
    user_id: &str,
) -> Result<(), AppError> {
    let mut tx = db.begin().await?;
    let owner_id: Option<String> =
        sqlx::query_scalar("SELECT owner_id FROM guilds WHERE id = ? FOR UPDATE")
            .bind(guild_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some(owner_id) = owner_id else {
        return Err(AppError::unknown_guild());
    };
    if owner_id == user_id {
        return Err(AppError::validation(
            "user_id",
            ValidationCode::InvalidFormat,
            "Cannot kick the community owner. Transfer ownership first.",
        ));
    }

    let (removed, _) =
        crate::services::member_service::remove_member_tx(&mut tx, guild_id, user_id).await?;
    if !removed {
        return Err(AppError::unknown_member());
    }

    tx.commit().await?;
    crate::services::media_service::delete_member_media_dir(media_dir, guild_id, user_id).await;
    audit_log_service::record_admin_best_effort(
        db,
        audit_log_service::RecordAuditLog {
            guild_id,
            actor_id: "0",
            action: AuditLogActionType::MemberKick,
            target_id: Some(user_id),
            reason: None,
            options: AuditLogOptions::default(),
            changes: Vec::new(),
        },
    )
    .await;
    Ok(())
}

pub async fn ban_member(
    db: &MySqlPool,
    media_dir: &str,
    guild_id: &str,
    user_id: &str,
    reason: Option<&str>,
) -> Result<(), AppError> {
    let user_id = user_id.trim();
    validate_snowflake("guild_id", guild_id).map_err(|_| AppError::unknown_guild())?;
    validate_snowflake("user_id", user_id)?;

    let mut tx = db.begin().await?;
    let owner_id: Option<String> =
        sqlx::query_scalar("SELECT owner_id FROM guilds WHERE id = ? FOR UPDATE")
            .bind(guild_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some(owner_id) = owner_id else {
        return Err(AppError::unknown_guild());
    };
    let user_exists: Option<(i32,)> =
        sqlx::query_as("SELECT 1 FROM users WHERE id = ? AND deleted = FALSE LIMIT 1 FOR UPDATE")
            .bind(user_id)
            .fetch_optional(&mut *tx)
            .await?;
    if user_exists.is_none() {
        return Err(AppError::unknown_user());
    }
    if owner_id == user_id {
        return Err(AppError::validation(
            "user_id",
            ValidationCode::InvalidFormat,
            "Cannot ban the community owner. Transfer ownership first.",
        ));
    }

    let _ = crate::services::member_service::remove_member_tx(&mut tx, guild_id, user_id).await?;

    let clean_reason = reason
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(500).collect::<String>());
    let ban_id = DISCORD_SNOWFLAKE.generate(None).to_string();
    let now = Utc::now().timestamp_millis().max(0) as u64;

    sqlx::query(
        r#"
        INSERT INTO guild_bans (id, banned_at, guild_id, user_id, moderator_id, expires_at, reason)
        VALUES (?, ?, ?, ?, '0', NULL, ?)
        ON DUPLICATE KEY UPDATE
            banned_at = VALUES(banned_at),
            moderator_id = '0',
            expires_at = NULL,
            reason = VALUES(reason)
        "#,
    )
    .bind(&ban_id)
    .bind(now)
    .bind(guild_id)
    .bind(user_id)
    .bind(&clean_reason)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    crate::services::media_service::delete_member_media_dir(media_dir, guild_id, user_id).await;

    let snap = ban_service::ban_audit_snapshot(user_id, "0", now, None, clean_reason.as_deref());
    audit_log_service::record_admin_best_effort(
        db,
        audit_log_service::RecordAuditLog {
            guild_id,
            actor_id: "0",
            action: AuditLogActionType::MemberBanAdd,
            target_id: Some(user_id),
            reason: clean_reason.as_deref(),
            options: AuditLogOptions::default(),
            changes: audit_log_service::compute_snapshot_changes(None, Some(&snap)),
        },
    )
    .await;
    Ok(())
}

pub async fn unban_user(db: &MySqlPool, guild_id: &str, user_id: &str) -> Result<bool, AppError> {
    let mut tx = db.begin().await?;
    let existing = sqlx::query_as::<_, ban_service::BanRemovalRow>(&format!(
        "SELECT {} FROM guild_bans WHERE guild_id = ? AND user_id = ? FOR UPDATE",
        ban_service::BanRemovalRow::SELECT_COLS
    ))
    .bind(guild_id)
    .bind(user_id)
    .fetch_optional(&mut *tx)
    .await?;

    let Some(ban_service::BanRemovalRow {
        id: ban_id,
        moderator_id: mod_id,
        banned_at,
        expires_at,
        reason,
    }) = existing
    else {
        return Ok(false);
    };
    sqlx::query("DELETE FROM guild_bans WHERE id = ?")
        .bind(&ban_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;

    let snap =
        ban_service::ban_audit_snapshot(user_id, &mod_id, banned_at, expires_at, reason.as_deref());
    audit_log_service::record_admin_best_effort(
        db,
        audit_log_service::RecordAuditLog {
            guild_id,
            actor_id: "0",
            action: AuditLogActionType::MemberBanRemove,
            target_id: Some(user_id),
            reason: None,
            options: AuditLogOptions::default(),
            changes: audit_log_service::compute_snapshot_changes(Some(&snap), None),
        },
    )
    .await;
    Ok(true)
}

pub async fn revoke_invite(db: &MySqlPool, guild_id: &str, code: &str) -> Result<bool, AppError> {
    let existing: Option<(String, String, u32, u32, Option<u64>)> = sqlx::query_as(
        "SELECT channel_id, inviter_id, max_uses, max_age, expires_at FROM invites WHERE guild_id = ? AND code = ? LIMIT 1",
    )
    .bind(guild_id)
    .bind(code)
    .fetch_optional(db)
    .await?;

    let res = sqlx::query("DELETE FROM invites WHERE guild_id = ? AND code = ?")
        .bind(guild_id)
        .bind(code)
        .execute(db)
        .await?;
    if res.rows_affected() == 0 {
        return Ok(false);
    }

    if let Some((channel_id, inviter_id, max_uses, max_age, _)) = existing {
        audit_log_service::record_admin_best_effort(
            db,
            audit_log_service::RecordAuditLog {
                guild_id,
                actor_id: "0",
                action: AuditLogActionType::InviteDelete,
                target_id: Some(code),
                reason: None,
                options: AuditLogOptions {
                    channel_id: Some(channel_id),
                    inviter_id: Some(inviter_id),
                    max_age: Some(max_age),
                    max_uses: Some(max_uses),
                    temporary: Some(false),
                    ..Default::default()
                },
                changes: Vec::new(),
            },
        )
        .await;
    }
    Ok(true)
}

pub async fn delete_channel(
    db: &MySqlPool,
    media_dir: &str,
    guild_id: &str,
    channel_id: &str,
) -> Result<bool, AppError> {
    let mut tx = db.begin().await?;
    let kind: Option<u32> =
        sqlx::query_scalar("SELECT type FROM channels WHERE id = ? AND guild_id = ? FOR UPDATE")
            .bind(channel_id)
            .bind(guild_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some(kind) = kind else {
        return Ok(false);
    };

    let attachment_channel_ids =
        crate::services::attachment_service::fetch_channel_and_thread_ids_tx(
            &mut tx,
            guild_id,
            channel_id,
            kind != ChannelType::GuildCategory as u32,
        )
        .await?;

    if kind != ChannelType::GuildCategory as u32 {
        sqlx::query(
            "DELETE FROM channels WHERE guild_id = ? AND parent_id = ? AND type IN (10, 11, 12)",
        )
        .bind(guild_id)
        .bind(channel_id)
        .execute(&mut *tx)
        .await?;
    }

    sqlx::query(
        r#"
        UPDATE guilds
        SET system_channel_id = IF(system_channel_id = ?, NULL, system_channel_id),
            rules_channel_id = IF(rules_channel_id = ?, NULL, rules_channel_id),
            afk_channel_id = IF(afk_channel_id = ?, NULL, afk_channel_id)
        WHERE id = ?
          AND (system_channel_id = ? OR rules_channel_id = ? OR afk_channel_id = ?)
        "#,
    )
    .bind(channel_id)
    .bind(channel_id)
    .bind(channel_id)
    .bind(guild_id)
    .bind(channel_id)
    .bind(channel_id)
    .bind(channel_id)
    .execute(&mut *tx)
    .await?;

    let res = sqlx::query("DELETE FROM channels WHERE id = ? AND guild_id = ?")
        .bind(channel_id)
        .bind(guild_id)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;
    let removed = res.rows_affected() > 0;
    if removed {
        crate::services::media_service::delete_channel_attachments_dirs(
            media_dir,
            attachment_channel_ids,
        )
        .await;
        let is_thread = ChannelType::is_thread(kind);
        audit_log_service::record_admin_best_effort(
            db,
            audit_log_service::RecordAuditLog {
                guild_id,
                actor_id: "0",
                action: if is_thread {
                    AuditLogActionType::ThreadDelete
                } else {
                    AuditLogActionType::ChannelDelete
                },
                target_id: Some(channel_id),
                reason: None,
                options: AuditLogOptions {
                    kind: Some(kind),
                    thread_scoped: ChannelType::requires_channel_threads_capability(kind)
                        .then_some(true),
                    ..Default::default()
                },
                changes: Vec::new(),
            },
        )
        .await;
    }
    Ok(removed)
}

pub async fn approve_discovery(db: &MySqlPool, guild_id: &str) -> Result<(), AppError> {
    let mut tx = db.begin().await?;

    let ver_level: Option<u8> =
        sqlx::query_scalar("SELECT verification_level FROM guilds WHERE id = ? FOR UPDATE")
            .bind(guild_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some(current_ver) = ver_level else {
        return Err(AppError::unknown_guild());
    };

    let exists: Option<(i32,)> =
        sqlx::query_as("SELECT 1 FROM discovery_applications WHERE guild_id = ? FOR UPDATE")
            .bind(guild_id)
            .fetch_optional(&mut *tx)
            .await?;
    if exists.is_none() {
        return Err(AppError::discovery_application_not_found());
    }

    let now = Utc::now().timestamp_millis().max(0) as u64;
    sqlx::query(
        r#"
        UPDATE discovery_applications
        SET status = ?, reviewed_at = ?, review_reason = NULL, removed_at = NULL, removal_reason = NULL
        WHERE guild_id = ?
        "#,
    )
    .bind(DiscoveryApplicationStatus::Approved.as_str())
    .bind(now)
    .bind(guild_id)
    .execute(&mut *tx)
    .await?;

    let next_ver = current_ver.max(VerificationLevel::Low as u8);
    sqlx::query("UPDATE guilds SET discoverable = TRUE, verification_level = ? WHERE id = ?")
        .bind(next_ver)
        .bind(guild_id)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;
    Ok(())
}

pub async fn reject_discovery(
    db: &MySqlPool,
    guild_id: &str,
    reason: Option<&str>,
) -> Result<(), AppError> {
    let mut tx = db.begin().await?;

    let guild_exists: Option<(String,)> =
        sqlx::query_as("SELECT id FROM guilds WHERE id = ? FOR UPDATE")
            .bind(guild_id)
            .fetch_optional(&mut *tx)
            .await?;
    if guild_exists.is_none() {
        return Err(AppError::unknown_guild());
    }

    let exists: Option<(i32,)> =
        sqlx::query_as("SELECT 1 FROM discovery_applications WHERE guild_id = ? FOR UPDATE")
            .bind(guild_id)
            .fetch_optional(&mut *tx)
            .await?;
    if exists.is_none() {
        return Err(AppError::discovery_application_not_found());
    }

    let clean_reason = reason
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(500).collect::<String>());
    let now = Utc::now().timestamp_millis().max(0) as u64;

    sqlx::query(
        r#"
        UPDATE discovery_applications
        SET status = ?, reviewed_at = ?, review_reason = ?
        WHERE guild_id = ?
        "#,
    )
    .bind(DiscoveryApplicationStatus::Rejected.as_str())
    .bind(now)
    .bind(&clean_reason)
    .bind(guild_id)
    .execute(&mut *tx)
    .await?;

    sqlx::query("UPDATE guilds SET discoverable = FALSE WHERE id = ?")
        .bind(guild_id)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;
    Ok(())
}

pub async fn remove_discovery(
    db: &MySqlPool,
    guild_id: &str,
    reason: Option<&str>,
) -> Result<(), AppError> {
    let mut tx = db.begin().await?;

    let discoverable: Option<bool> =
        sqlx::query_scalar("SELECT discoverable FROM guilds WHERE id = ? FOR UPDATE")
            .bind(guild_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some(is_discoverable) = discoverable else {
        return Err(AppError::unknown_guild());
    };

    let status: Option<String> = sqlx::query_scalar(
        "SELECT status FROM discovery_applications WHERE guild_id = ? FOR UPDATE",
    )
    .bind(guild_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(current_status) = status else {
        return Err(AppError::discovery_application_not_found());
    };
    if !is_discoverable && current_status != DiscoveryApplicationStatus::Approved.as_str() {
        return Err(AppError::validation(
            "discovery",
            ValidationCode::InvalidFormat,
            "Only approved/listed communities can be unlisted.",
        ));
    }

    let clean_reason = reason
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(500).collect::<String>());
    let now = Utc::now().timestamp_millis().max(0) as u64;

    sqlx::query(
        r#"
        UPDATE discovery_applications
        SET status = ?, removed_at = ?, removal_reason = ?
        WHERE guild_id = ?
        "#,
    )
    .bind(DiscoveryApplicationStatus::Removed.as_str())
    .bind(now)
    .bind(&clean_reason)
    .bind(guild_id)
    .execute(&mut *tx)
    .await?;

    sqlx::query("UPDATE guilds SET discoverable = FALSE WHERE id = ?")
        .bind(guild_id)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;
    Ok(())
}

pub async fn update_guild_feature_flags(
    db: &MySqlPool,
    guild_id: &str,
    flags: GuildPerkFlags,
) -> Result<GuildPerkFlags, AppError> {
    let mut tx = db.begin().await?;
    let exists: Option<(String,)> =
        sqlx::query_as("SELECT id FROM guilds WHERE id = ? LIMIT 1 FOR UPDATE")
            .bind(guild_id)
            .fetch_optional(&mut *tx)
            .await?;
    if exists.is_none() {
        return Err(AppError::unknown_guild());
    }

    let sanitized = GuildPerkFlags::from_bits_truncate(flags.bits());
    sqlx::query("UPDATE guilds SET feature_flags = ? WHERE id = ?")
        .bind(sanitized.bits())
        .bind(guild_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(sanitized)
}

#[derive(Debug, Clone)]
pub struct AddedGuildMember {
    pub user_id: String,
    pub username: String,
    pub is_bot: bool,
    pub created_role_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CreatedGuildInvite {
    pub code: String,
    pub channel_id: String,
    pub channel_name: String,
    pub max_uses: u32,
    pub max_age: u32,
    pub expires_at: Option<u64>,
}

fn parse_username_discriminator(raw: &str) -> Option<(&str, &str)> {
    let (name, disc) = raw.rsplit_once('#')?;
    let name = name.trim();
    if !name.is_empty() && disc.len() == 4 && disc.bytes().all(|b| b.is_ascii_digit()) {
        Some((name, disc))
    } else {
        None
    }
}

fn is_invite_capable_channel(kind: u32) -> bool {
    kind == ChannelType::GuildText as u32
        || kind == ChannelType::GuildVoice as u32
        || kind == ChannelType::GuildAnnouncement as u32
}

/// Parses timeout duration expressions (`10m`, `2h`, `1d`, `1w`, `60s`, plain minutes)
/// or clear markers (`""`, `"0"`, `"clear"`, `"off"`, `"none"`).
pub fn parse_timeout_duration_input(raw: &str, now_ms: u64) -> Result<Option<u64>, AppError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed == "0"
        || trimmed.eq_ignore_ascii_case("none")
        || trimmed.eq_ignore_ascii_case("clear")
        || trimmed.eq_ignore_ascii_case("off")
    {
        return Ok(None);
    }

    let (digits, mult_ms) = match trimmed.as_bytes().last().copied() {
        Some(b's' | b'S') => (&trimmed[..trimmed.len() - 1], 1_000u64),
        Some(b'm' | b'M') => (&trimmed[..trimmed.len() - 1], 60_000u64),
        Some(b'h' | b'H') => (&trimmed[..trimmed.len() - 1], 3_600_000u64),
        Some(b'd' | b'D') => (&trimmed[..trimmed.len() - 1], 86_400_000u64),
        Some(b'w' | b'W') => (&trimmed[..trimmed.len() - 1], 604_800_000u64),
        _ => (trimmed, 60_000u64),
    };

    let digits = digits.trim();
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(AppError::validation(
            "communication_disabled_until",
            ValidationCode::InvalidTimeoutValue,
            "Invalid timeout duration. Use e.g. 10m, 2h, 1d, 7d, or empty to clear.",
        ));
    }

    let qty: u64 = digits.parse().map_err(|_| {
        AppError::validation(
            "communication_disabled_until",
            ValidationCode::TimeoutCannotExceed365Days,
            "Timeout cannot exceed 365 days from now.",
        )
    })?;
    if qty == 0 {
        return Ok(None);
    }

    let duration_ms = qty.checked_mul(mult_ms).ok_or_else(|| {
        AppError::validation(
            "communication_disabled_until",
            ValidationCode::TimeoutCannotExceed365Days,
            "Timeout cannot exceed 365 days from now.",
        )
    })?;
    if duration_ms > MAX_TIMEOUT_DURATION_MS {
        return Err(AppError::validation(
            "communication_disabled_until",
            ValidationCode::TimeoutCannotExceed365Days,
            "Timeout cannot exceed 365 days from now.",
        ));
    }

    Ok(Some(now_ms.saturating_add(duration_ms)))
}

#[derive(FromRow)]
struct TargetUserRow {
    id: String,
    username: String,
    bot: bool,
}

async fn resolve_target_user_tx(
    tx: &mut sqlx::Transaction<'_, MySql>,
    query: &str,
) -> Result<TargetUserRow, AppError> {
    if validate_snowflake("user_id", query).is_ok() {
        let direct = sqlx::query_as::<_, TargetUserRow>(
            "SELECT id, username, bot FROM users WHERE id = ? AND deleted = FALSE LIMIT 1 FOR UPDATE",
        )
        .bind(query)
        .fetch_optional(&mut **tx)
        .await?;
        if let Some(u) = direct {
            return Ok(u);
        }
        let bot_uid: Option<Option<String>> =
            sqlx::query_scalar("SELECT bot_user_id FROM applications WHERE id = ? LIMIT 1")
                .bind(query)
                .fetch_optional(&mut **tx)
                .await?;
        let Some(Some(bot_id)) = bot_uid else {
            return Err(AppError::unknown_user());
        };
        return sqlx::query_as::<_, TargetUserRow>(
            "SELECT id, username, bot FROM users WHERE id = ? AND deleted = FALSE LIMIT 1 FOR UPDATE",
        )
        .bind(&bot_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(AppError::unknown_user);
    }

    if let Some((name, disc)) = parse_username_discriminator(query) {
        let mut rows = sqlx::query_as::<_, TargetUserRow>(
            "SELECT id, username, bot FROM users WHERE LOWER(username) = LOWER(?) AND discriminator = ? AND deleted = FALSE LIMIT 2 FOR UPDATE",
        )
        .bind(name)
        .bind(disc)
        .fetch_all(&mut **tx)
        .await?;
        if rows.is_empty() {
            return Err(AppError::unknown_user());
        }
        return Ok(rows.remove(0));
    }

    let mut rows = sqlx::query_as::<_, TargetUserRow>(
        "SELECT id, username, bot FROM users WHERE LOWER(username) = LOWER(?) AND deleted = FALSE LIMIT 2 FOR UPDATE",
    )
    .bind(query)
    .fetch_all(&mut **tx)
    .await?;
    if rows.len() > 1 {
        return Err(AppError::validation(
            "user",
            ValidationCode::InvalidFormat,
            "Multiple users share this username. Enter username#discriminator or user ID.",
        ));
    }
    if rows.is_empty() {
        return Err(AppError::unknown_user());
    }
    Ok(rows.remove(0))
}

async fn create_bot_managed_role_tx(
    tx: &mut sqlx::Transaction<'_, MySql>,
    guild_id: &str,
    bot_id: &str,
    bot_username: &str,
    perms: PermissionFlags,
) -> Result<String, AppError> {
    let role_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM roles WHERE guild_id = ?")
        .bind(guild_id)
        .fetch_one(&mut **tx)
        .await?;
    if role_count >= MAX_GUILD_ROLES {
        return Err(AppError::max_guild_roles());
    }

    let existing_roles: Vec<(String, u32)> = sqlx::query_as(
        "SELECT id, position FROM roles WHERE guild_id = ? AND id != ? ORDER BY position ASC, CAST(id AS UNSIGNED) ASC FOR UPDATE",
    )
    .bind(guild_id)
    .bind(guild_id)
    .fetch_all(&mut **tx)
    .await?;

    for (idx, (rid, pos)) in existing_roles.into_iter().enumerate() {
        let new_pos = (idx + 2) as u32;
        if pos != new_pos {
            sqlx::query("UPDATE roles SET position = ? WHERE id = ? AND guild_id = ?")
                .bind(new_pos)
                .bind(&rid)
                .bind(guild_id)
                .execute(&mut **tx)
                .await?;
        }
    }

    let app_name: Option<String> =
        sqlx::query_scalar("SELECT name FROM applications WHERE bot_user_id = ? LIMIT 1")
            .bind(bot_id)
            .fetch_optional(&mut **tx)
            .await?;
    let base_name = app_name.as_deref().unwrap_or(bot_username);
    let trimmed_name: String = base_name
        .trim()
        .chars()
        .take(MAX_ROLE_NAME_LENGTH)
        .collect();
    let role_name = if trimmed_name.is_empty() {
        "bot".to_string()
    } else {
        trimmed_name
    };

    let role_id = DISCORD_SNOWFLAKE.generate(None).to_string();
    sqlx::query(
        "INSERT INTO roles (id, guild_id, position, name, color, icon, unicode_emoji, hoist, mentionable, permissions) VALUES (?, ?, 1, ?, 0, NULL, NULL, FALSE, FALSE, ?)",
    )
    .bind(&role_id)
    .bind(guild_id)
    .bind(&role_name)
    .bind(perms.bits())
    .execute(&mut **tx)
    .await?;

    sqlx::query("INSERT INTO guild_member_roles (guild_id, user_id, role_id) VALUES (?, ?, ?)")
        .bind(guild_id)
        .bind(bot_id)
        .bind(&role_id)
        .execute(&mut **tx)
        .await?;

    Ok(role_id)
}

pub async fn add_member_or_bot(
    db: &MySqlPool,
    store: &SettingsStore,
    guild_id: &str,
    target_query: &str,
    create_bot_role_perms: Option<u64>,
) -> Result<AddedGuildMember, AppError> {
    validate_snowflake("guild_id", guild_id).map_err(|_| AppError::unknown_guild())?;
    let query = target_query.trim();
    if query.is_empty() {
        return Err(AppError::validation(
            "user",
            ValidationCode::InvalidFormat,
            "User/bot ID or username is required.",
        ));
    }
    let premium_everyone = store.get().community.premium_everyone;

    let mut tx = db.begin().await?;

    let guild_exists: Option<(String,)> =
        sqlx::query_as("SELECT id FROM guilds WHERE id = ? FOR UPDATE")
            .bind(guild_id)
            .fetch_optional(&mut *tx)
            .await?;
    if guild_exists.is_none() {
        return Err(AppError::unknown_guild());
    }

    let target = resolve_target_user_tx(&mut tx, query).await?;
    if !target.bot && create_bot_role_perms.is_some() {
        return Err(AppError::validation(
            "permissions",
            ValidationCode::InvalidFormat,
            "Managed bot role permissions can only be set for bot accounts.",
        ));
    }

    let source = member_service::JoinSource {
        kind: if target.bot {
            JoinSourceType::BotInvite
        } else {
            JoinSourceType::AdminForceAdd
        },
        invite_code: None,
        inviter_id: None,
    };
    let inserted = member_service::insert_member_tx_with_source(
        &mut tx,
        &target.id,
        guild_id,
        Some(source),
        premium_everyone,
    )
    .await?;
    if !inserted {
        return Err(if target.bot {
            AppError::bot_already_in_guild()
        } else {
            AppError::validation(
                "user",
                ValidationCode::InvalidFormat,
                "User is already a member of this community.",
            )
        });
    }

    let created_role_id = if target.bot
        && let Some(raw_perms) = create_bot_role_perms
    {
        let perms = PermissionFlags::from_bits_truncate(raw_perms);
        if perms.is_empty() {
            None
        } else {
            Some(
                create_bot_managed_role_tx(&mut tx, guild_id, &target.id, &target.username, perms)
                    .await?,
            )
        }
    } else {
        None
    };

    tx.commit().await?;

    if target.bot {
        audit_log_service::record_admin_best_effort(
            db,
            audit_log_service::RecordAuditLog {
                guild_id,
                actor_id: "0",
                action: AuditLogActionType::BotAdd,
                target_id: Some(&target.id),
                reason: None,
                options: AuditLogOptions {
                    integration_type: Some(0),
                    ..Default::default()
                },
                changes: Vec::new(),
            },
        )
        .await;
    }

    Ok(AddedGuildMember {
        user_id: target.id,
        username: target.username,
        is_bot: target.bot,
        created_role_id,
    })
}

pub async fn update_member_nick(
    db: &MySqlPool,
    guild_id: &str,
    user_id: &str,
    raw_nick: Option<&str>,
) -> Result<Option<String>, AppError> {
    validate_snowflake("guild_id", guild_id).map_err(|_| AppError::unknown_guild())?;
    validate_snowflake("user_id", user_id).map_err(|_| AppError::unknown_member())?;
    let next_nick = member_service::normalize_nick_opt(raw_nick)?;

    let mut tx = db.begin().await?;
    let guild_exists: Option<(String,)> =
        sqlx::query_as("SELECT id FROM guilds WHERE id = ? FOR UPDATE")
            .bind(guild_id)
            .fetch_optional(&mut *tx)
            .await?;
    if guild_exists.is_none() {
        return Err(AppError::unknown_guild());
    }

    let current: Option<(Option<String>,)> = sqlx::query_as(
        "SELECT nick FROM guild_members WHERE guild_id = ? AND user_id = ? FOR UPDATE",
    )
    .bind(guild_id)
    .bind(user_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((prev_nick,)) = current else {
        return Err(AppError::unknown_member());
    };

    let changed = prev_nick != next_nick;
    if changed {
        sqlx::query("UPDATE guild_members SET nick = ? WHERE guild_id = ? AND user_id = ?")
            .bind(&next_nick)
            .bind(guild_id)
            .bind(user_id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;

    if changed {
        audit_log_service::record_admin_best_effort(
            db,
            audit_log_service::RecordAuditLog {
                guild_id,
                actor_id: "0",
                action: AuditLogActionType::MemberUpdate,
                target_id: Some(user_id),
                reason: None,
                options: AuditLogOptions::default(),
                changes: vec![AuditLogChange {
                    key: "nick".to_string(),
                    old_value: Some(prev_nick.map_or(Value::Null, Value::String)),
                    new_value: Some(next_nick.clone().map_or(Value::Null, Value::String)),
                }],
            },
        )
        .await;
    }

    Ok(next_nick)
}

pub async fn update_member_timeout(
    db: &MySqlPool,
    guild_id: &str,
    user_id: &str,
    until_ms: Option<u64>,
    reason: Option<&str>,
) -> Result<Option<u64>, AppError> {
    validate_snowflake("guild_id", guild_id).map_err(|_| AppError::unknown_guild())?;
    validate_snowflake("user_id", user_id).map_err(|_| AppError::unknown_member())?;
    let clean_reason = member_service::normalize_timeout_reason_opt(reason)?;

    let now_ms = Utc::now().timestamp_millis().max(0) as u64;
    let effective_until = match until_ms {
        Some(ts) if ts <= now_ms => None,
        Some(ts) => {
            if ts.saturating_sub(now_ms) > MAX_TIMEOUT_DURATION_MS {
                return Err(AppError::validation(
                    "communication_disabled_until",
                    ValidationCode::TimeoutCannotExceed365Days,
                    "Timeout cannot exceed 365 days from now.",
                ));
            }
            Some(ts)
        }
        None => None,
    };

    let mut tx = db.begin().await?;
    let owner_id: Option<String> =
        sqlx::query_scalar("SELECT owner_id FROM guilds WHERE id = ? FOR UPDATE")
            .bind(guild_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some(owner_id) = owner_id else {
        return Err(AppError::unknown_guild());
    };

    let current: Option<(Option<u64>,)> = sqlx::query_as(
        "SELECT communication_disabled_until FROM guild_members WHERE guild_id = ? AND user_id = ? FOR UPDATE",
    )
    .bind(guild_id)
    .bind(user_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((prev_until,)) = current else {
        return Err(AppError::unknown_member());
    };

    if effective_until.is_some() {
        if owner_id == user_id {
            return Err(AppError::validation(
                "user_id",
                ValidationCode::InvalidFormat,
                "Cannot timeout the community owner.",
            ));
        }
        let target_perms =
            permission_service::compute_guild_permissions_conn(&mut tx, guild_id, user_id).await?;
        if target_perms.contains(PermissionFlags::ADMINISTRATOR) {
            return Err(AppError::validation(
                "user_id",
                ValidationCode::InvalidFormat,
                "Cannot timeout a member with Administrator permission.",
            ));
        }
    }

    let changed = prev_until != effective_until;
    if changed {
        sqlx::query(
            "UPDATE guild_members SET communication_disabled_until = ? WHERE guild_id = ? AND user_id = ?",
        )
        .bind(effective_until)
        .bind(guild_id)
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;

    if changed {
        audit_log_service::record_admin_best_effort(
            db,
            audit_log_service::RecordAuditLog {
                guild_id,
                actor_id: "0",
                action: AuditLogActionType::MemberUpdate,
                target_id: Some(user_id),
                reason: clean_reason.as_deref(),
                options: AuditLogOptions::default(),
                changes: vec![AuditLogChange {
                    key: "communication_disabled_until".to_string(),
                    old_value: Some(
                        prev_until.map_or(Value::Null, |ts| Value::String(millis_to_iso(ts))),
                    ),
                    new_value: Some(
                        effective_until.map_or(Value::Null, |ts| Value::String(millis_to_iso(ts))),
                    ),
                }],
            },
        )
        .await;
    }

    Ok(effective_until)
}

pub async fn update_member_roles(
    db: &MySqlPool,
    guild_id: &str,
    user_id: &str,
    role_ids: &[String],
) -> Result<Vec<String>, AppError> {
    validate_snowflake("guild_id", guild_id).map_err(|_| AppError::unknown_guild())?;
    validate_snowflake("user_id", user_id).map_err(|_| AppError::unknown_member())?;
    if role_ids.len() > MAX_GUILD_ROLES as usize {
        return Err(AppError::validation(
            "roles",
            ValidationCode::InvalidFormat,
            "Too many roles specified.",
        ));
    }
    if role_ids.iter().any(|r| r == guild_id) {
        return Err(AppError::validation(
            "roles",
            ValidationCode::InvalidRoleId,
            "Cannot assign the @everyone role.",
        ));
    }

    let mut tx = db.begin().await?;
    let guild_exists: Option<(String,)> =
        sqlx::query_as("SELECT id FROM guilds WHERE id = ? FOR UPDATE")
            .bind(guild_id)
            .fetch_optional(&mut *tx)
            .await?;
    if guild_exists.is_none() {
        return Err(AppError::unknown_guild());
    }

    let member_exists: Option<(i32,)> =
        sqlx::query_as("SELECT 1 FROM guild_members WHERE guild_id = ? AND user_id = ? FOR UPDATE")
            .bind(guild_id)
            .bind(user_id)
            .fetch_optional(&mut *tx)
            .await?;
    if member_exists.is_none() {
        return Err(AppError::unknown_member());
    }

    let valid_role_ids: Vec<String> =
        sqlx::query_scalar("SELECT id FROM roles WHERE guild_id = ? AND id != ?")
            .bind(guild_id)
            .bind(guild_id)
            .fetch_all(&mut *tx)
            .await?;
    let valid_set: HashSet<String> = valid_role_ids.into_iter().collect();

    let mut seen = HashSet::with_capacity(role_ids.len());
    let mut next_roles = Vec::with_capacity(role_ids.len());
    for rid in role_ids {
        if !valid_set.contains(rid) {
            return Err(AppError::unknown_role());
        }
        if seen.insert(rid.clone()) {
            next_roles.push(rid.clone());
        }
    }

    let prev_roles = queries::fetch_member_roles(&mut *tx, guild_id, user_id).await?;
    let prev_set: HashSet<&str> = prev_roles.iter().map(String::as_str).collect();
    let next_set: HashSet<&str> = next_roles.iter().map(String::as_str).collect();
    let changed = prev_set != next_set;

    if changed {
        sqlx::query("DELETE FROM guild_member_roles WHERE guild_id = ? AND user_id = ?")
            .bind(guild_id)
            .bind(user_id)
            .execute(&mut *tx)
            .await?;

        for chunk in next_roles.chunks(500) {
            let mut qb = QueryBuilder::<MySql>::new(
                "INSERT INTO guild_member_roles (guild_id, user_id, role_id) ",
            );
            qb.push_values(chunk, |mut b, rid| {
                b.push_bind(guild_id).push_bind(user_id).push_bind(rid);
            });
            qb.build().execute(&mut *tx).await?;
        }
    }

    tx.commit().await?;

    if changed {
        let prev_snap = member_service::member_roles_audit_snapshot(user_id, &prev_roles);
        let next_snap = member_service::member_roles_audit_snapshot(user_id, &next_roles);
        audit_log_service::record_admin_best_effort(
            db,
            audit_log_service::RecordAuditLog {
                guild_id,
                actor_id: "0",
                action: AuditLogActionType::MemberRoleUpdate,
                target_id: Some(user_id),
                reason: None,
                options: AuditLogOptions::default(),
                changes: audit_log_service::compute_snapshot_changes(
                    Some(&prev_snap),
                    Some(&next_snap),
                ),
            },
        )
        .await;
    }

    Ok(next_roles)
}

pub async fn create_invite(
    db: &MySqlPool,
    guild_id: &str,
    channel_query: Option<&str>,
    max_uses: Option<u32>,
    max_age_secs: Option<u32>,
) -> Result<CreatedGuildInvite, AppError> {
    validate_snowflake("guild_id", guild_id).map_err(|_| AppError::unknown_guild())?;
    let max_uses = max_uses.unwrap_or(0);
    if max_uses > MAX_INVITE_USES {
        return Err(AppError::validation(
            "max_uses",
            ValidationCode::ValueMustBeIntegerInRange,
            format!("Max uses must be between 0 and {MAX_INVITE_USES}."),
        ));
    }
    let max_age = max_age_secs.unwrap_or(0);
    if max_age > MAX_INVITE_AGE_SECONDS {
        return Err(AppError::validation(
            "max_age",
            ValidationCode::ValueMustBeIntegerInRange,
            format!("Max age must be between 0 and {MAX_INVITE_AGE_SECONDS} seconds."),
        ));
    }

    let cleaned_channel = channel_query
        .map(str::trim)
        .map(|s| s.trim_start_matches('#'))
        .filter(|s| !s.is_empty());

    let mut tx = db.begin().await?;
    let owner_id: Option<String> =
        sqlx::query_scalar("SELECT owner_id FROM guilds WHERE id = ? FOR UPDATE")
            .bind(guild_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some(owner_id) = owner_id else {
        return Err(AppError::unknown_guild());
    };

    let (channel_id, channel_name) = if let Some(q) = cleaned_channel {
        let row: Option<(String, String, u32)> = sqlx::query_as(
            r#"
            SELECT id, name, type
            FROM channels
            WHERE guild_id = ? AND (id = ? OR LOWER(name) = LOWER(?))
            ORDER BY
                (CASE WHEN id = ? THEN 0 ELSE 1 END) ASC,
                (CASE type WHEN 0 THEN 0 WHEN 5 THEN 1 WHEN 2 THEN 2 ELSE 9 END) ASC,
                position ASC,
                CAST(id AS UNSIGNED) ASC
            LIMIT 1
            "#,
        )
        .bind(guild_id)
        .bind(q)
        .bind(q)
        .bind(q)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((cid, cname, ctype)) = row else {
            return Err(AppError::unknown_channel());
        };
        if !is_invite_capable_channel(ctype) {
            return Err(AppError::invalid_channel_type());
        }
        (cid, cname)
    } else {
        let row: Option<(String, String)> = sqlx::query_as(
            r#"
            SELECT id, name
            FROM channels
            WHERE guild_id = ? AND type IN (?, ?, ?)
            ORDER BY
                (CASE type WHEN 0 THEN 0 WHEN 5 THEN 1 ELSE 2 END) ASC,
                position ASC,
                CAST(id AS UNSIGNED) ASC
            LIMIT 1
            "#,
        )
        .bind(guild_id)
        .bind(ChannelType::GuildText as u32)
        .bind(ChannelType::GuildAnnouncement as u32)
        .bind(ChannelType::GuildVoice as u32)
        .fetch_optional(&mut *tx)
        .await?;
        row.ok_or_else(|| {
            AppError::validation(
                "channel_id",
                ValidationCode::InvalidFormat,
                "This community has no text, announcement, or voice channel for invites.",
            )
        })?
    };

    let created_at = Utc::now().timestamp_millis().max(0) as u64;
    sqlx::query(
        r#"
        DELETE FROM invites
        WHERE guild_id = ?
          AND ((expires_at IS NOT NULL AND expires_at < ?) OR (max_uses > 0 AND uses >= max_uses))
        "#,
    )
    .bind(guild_id)
    .bind(created_at)
    .execute(&mut *tx)
    .await?;

    let invite_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM invites WHERE guild_id = ?")
        .bind(guild_id)
        .fetch_one(&mut *tx)
        .await?;
    if invite_count as u64 >= MAX_INVITES_PER_GUILD {
        return Err(AppError::max_invites());
    }

    let expires_at = (max_age > 0).then(|| created_at + u64::from(max_age) * 1000);
    let mut code = None;
    for attempt in 0..5 {
        let candidate = invite_service::generate_invite_code();
        let res = sqlx::query(
            "INSERT INTO invites (code, guild_id, channel_id, inviter_id, max_uses, created_at, expires_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&candidate)
        .bind(guild_id)
        .bind(&channel_id)
        .bind(&owner_id)
        .bind(max_uses)
        .bind(created_at)
        .bind(expires_at)
        .execute(&mut *tx)
        .await;
        match res {
            Ok(_) => {
                code = Some(candidate);
                break;
            }
            Err(sqlx::Error::Database(db_err))
                if db_err.is_unique_violation() && attempt + 1 < 5 =>
            {
                continue;
            }
            Err(err) => return Err(err.into()),
        }
    }
    let code = code.ok_or_else(|| AppError::internal("Failed to generate unique invite code."))?;

    tx.commit().await?;

    let snap = invite_service::invite_audit_snapshot(
        &code,
        &channel_id,
        guild_id,
        &owner_id,
        0,
        max_uses,
        max_age,
        false,
        created_at,
    );
    audit_log_service::record_admin_best_effort(
        db,
        audit_log_service::RecordAuditLog {
            guild_id,
            actor_id: "0",
            action: AuditLogActionType::InviteCreate,
            target_id: Some(&code),
            reason: None,
            options: AuditLogOptions {
                channel_id: Some(channel_id.clone()),
                inviter_id: Some(owner_id),
                max_age: Some(max_age),
                max_uses: Some(max_uses),
                temporary: Some(false),
                ..Default::default()
            },
            changes: audit_log_service::compute_snapshot_changes(None, Some(&snap)),
        },
    )
    .await;

    Ok(CreatedGuildInvite {
        code,
        channel_id,
        channel_name,
        max_uses,
        max_age,
        expires_at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guild_filter_and_sort_cycle_back_to_default() {
        let mut f = GuildFilter::All;
        for _ in 0..5 {
            f = f.next();
        }
        assert_eq!(f, GuildFilter::All);

        let mut s = GuildSort::PendingFirst;
        for _ in 0..4 {
            s = s.next();
        }
        assert_eq!(s, GuildSort::PendingFirst);
    }

    #[test]
    fn feature_summary_reflects_global_and_targeted_flags() {
        let mut item = AdminGuildItem {
            id: "1".into(),
            name: "Rigel".into(),
            owner_id: "2".into(),
            owner_username: "owner".into(),
            guild_description: None,
            vanity_url_code: None,
            verification_level: 0,
            nsfw: false,
            discoverable: false,
            feature_flags: 0,
            created_at: 0,
            member_count: 1,
            channel_count: 1,
            role_count: 1,
            invite_count: 0,
            ban_count: 0,
            discovery_status: None,
            discovery_description: None,
            discovery_category_type: None,
            discovery_language: None,
            discovery_applied_at: None,
            discovery_review_reason: None,
            discovery_removal_reason: None,
            discovery_tags: Vec::new(),
        };
        assert_eq!(item.feature_summary(false), "Standard");
        assert!(item.feature_summary(true).starts_with("Global ("));
        item.feature_flags = GuildPerkFlags::MORE_EMOJI.bits();
        assert_eq!(item.feature_summary(false), "Targeted (MORE_EMOJI)");
    }

    #[test]
    fn parses_username_discriminator_and_invite_capable_channels() {
        assert_eq!(
            parse_username_discriminator("Parrot#0042"),
            Some(("Parrot", "0042"))
        );
        assert_eq!(parse_username_discriminator("Parrot#42"), None);
        assert_eq!(parse_username_discriminator("#0042"), None);
        assert_eq!(parse_username_discriminator("plainuser"), None);

        assert!(is_invite_capable_channel(ChannelType::GuildText as u32));
        assert!(is_invite_capable_channel(ChannelType::GuildVoice as u32));
        assert!(is_invite_capable_channel(
            ChannelType::GuildAnnouncement as u32
        ));
        assert!(!is_invite_capable_channel(
            ChannelType::GuildCategory as u32
        ));
        assert!(!is_invite_capable_channel(ChannelType::GuildForum as u32));
        assert!(!is_invite_capable_channel(ChannelType::PublicThread as u32));
    }

    #[test]
    fn parses_timeout_duration_inputs_cleanly() {
        let now = 1_700_000_000_000u64;
        assert_eq!(parse_timeout_duration_input("", now).unwrap(), None);
        assert_eq!(parse_timeout_duration_input("clear", now).unwrap(), None);
        assert_eq!(parse_timeout_duration_input("0", now).unwrap(), None);
        assert_eq!(parse_timeout_duration_input("0m", now).unwrap(), None);

        assert_eq!(
            parse_timeout_duration_input("30s", now).unwrap(),
            Some(now + 30_000)
        );
        assert_eq!(
            parse_timeout_duration_input("10m", now).unwrap(),
            Some(now + 600_000)
        );
        assert_eq!(
            parse_timeout_duration_input("15", now).unwrap(),
            Some(now + 900_000)
        );
        assert_eq!(
            parse_timeout_duration_input("2H", now).unwrap(),
            Some(now + 7_200_000)
        );
        assert_eq!(
            parse_timeout_duration_input("1d", now).unwrap(),
            Some(now + 86_400_000)
        );
        assert_eq!(
            parse_timeout_duration_input("1w", now).unwrap(),
            Some(now + 604_800_000)
        );

        assert!(parse_timeout_duration_input("abc", now).is_err());
        assert!(parse_timeout_duration_input("400d", now).is_err());
    }
}
