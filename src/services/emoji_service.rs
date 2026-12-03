use std::collections::HashMap;
use std::sync::Arc;

use chrono::Utc;
use serde_json::Value;
use sqlx::{FromRow, MySql, QueryBuilder};

use crate::AppState;
use crate::constants::audit_log::AuditLogActionType;
use crate::constants::flags::PermissionFlags;
use crate::constants::gateway::events;
use crate::constants::guild::{FEATURE_DISCOVERABLE, effective_guild_features};
use crate::constants::limits::{
    MAX_BULK_GUILD_EMOJIS, MAX_EMOJI_NAME_LENGTH, MIN_EMOJI_NAME_LENGTH,
};
use crate::error::{AppError, ValidationCode};
use crate::models::audit_log::AuditLogOptions;
use crate::models::emoji::{
    BulkCreateGuildEmojiFailedItem, BulkCreateGuildEmojiRequest, BulkCreateGuildEmojiResponse,
    CloneGuildEmojiRequest, CreateGuildEmojiRequest, GuildEmoji, GuildEmojiMetadataResponse,
    GuildEmojiRow, GuildEmojiWithUser, GuildEmojiWithUserRow, GuildExpressionSourceGuildResponse,
    UpdateGuildEmojiRequest,
};
use crate::models::gateway::events::GuildEmojisUpdateEvent;
use crate::services::media_service::{
    self, MediaStorageTarget, MediaUploadKind, decode_and_validate_upload,
};
use crate::services::{audit_log_service, entitlement_service, member_service, permission_service};
use crate::utils::snowflake::{DISCORD_SNOWFLAKE, validate_snowflake};

#[derive(FromRow)]
struct EmojiQuotaRow {
    total_cnt: i64,
    static_cnt: i64,
    animated_cnt: i64,
}

#[derive(FromRow)]
struct SourceEmojiRow {
    id: String,
    guild_id: String,
    name: String,
    animated: bool,
    guild_name: String,
    guild_icon: Option<String>,
    guild_discoverable: bool,
}

pub fn validate_emoji_name(raw: &str) -> Result<String, AppError> {
    let trimmed = raw.trim();
    if !(MIN_EMOJI_NAME_LENGTH..=MAX_EMOJI_NAME_LENGTH).contains(&trimmed.len()) {
        return Err(AppError::validation(
            "name",
            ValidationCode::StringLengthInvalid,
            format!(
                "Emoji name must be between {} and {} characters.",
                MIN_EMOJI_NAME_LENGTH, MAX_EMOJI_NAME_LENGTH
            ),
        ));
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Err(AppError::validation(
            "name",
            ValidationCode::InvalidFormat,
            "Emoji name can only contain letters, numbers, and underscores.",
        ));
    }
    Ok(trimmed.to_string())
}

pub async fn fetch_guild_emojis(
    state: &AppState,
    guild_id: &str,
) -> Result<Vec<GuildEmoji>, AppError> {
    let rows = sqlx::query_as::<_, GuildEmojiRow>(
        "SELECT id, guild_id, name, animated, creator_id, created_at FROM guild_emojis WHERE guild_id = ? ORDER BY id_num ASC",
    )
    .bind(guild_id)
    .fetch_all(&state.db)
    .await?;

    Ok(rows.into_iter().map(GuildEmoji::from).collect())
}

pub async fn fetch_guild_emojis_batch(
    state: &AppState,
    guild_ids: &[String],
) -> Result<HashMap<String, Vec<GuildEmoji>>, AppError> {
    if guild_ids.is_empty() {
        return Ok(HashMap::new());
    }

    let mut map: HashMap<String, Vec<GuildEmoji>> = HashMap::new();
    for chunk in guild_ids.chunks(500) {
        let mut qb = QueryBuilder::<MySql>::new(
            "SELECT id, guild_id, name, animated, creator_id, created_at FROM guild_emojis WHERE guild_id IN (",
        );
        let mut sep = qb.separated(", ");
        for gid in chunk {
            sep.push_bind(gid);
        }
        qb.push(") ORDER BY id_num ASC");

        let rows = qb
            .build_query_as::<GuildEmojiRow>()
            .fetch_all(&state.db)
            .await?;
        for row in rows {
            let gid = row.guild_id.clone();
            map.entry(gid).or_default().push(GuildEmoji::from(row));
        }
    }

    Ok(map)
}

pub async fn fetch_guild_emoji_ids(db: &sqlx::MySqlPool, guild_id: &str) -> Vec<String> {
    sqlx::query_scalar("SELECT id FROM guild_emojis WHERE guild_id = ?")
        .bind(guild_id)
        .fetch_all(db)
        .await
        .unwrap_or_default()
}

pub async fn list_guild_emojis(
    state: &AppState,
    guild_id: &str,
    user_id: &str,
) -> Result<Vec<GuildEmojiWithUser>, AppError> {
    validate_snowflake("guild_id", guild_id).map_err(|_| AppError::unknown_guild())?;
    member_service::require_member(state, guild_id, user_id).await?;

    let settings = state.settings();
    let rows = sqlx::query_as::<_, GuildEmojiWithUserRow>(
        r#"
        SELECT
            ge.id, ge.guild_id, ge.name, ge.animated, ge.creator_id,
            u.username, u.discriminator, u.global_name, u.avatar, u.avatar_color,
            u.bot, u.public_flags, u.premium_flags
        FROM guild_emojis ge
        LEFT JOIN users u ON u.id = ge.creator_id
        WHERE ge.guild_id = ?
        ORDER BY ge.id_num ASC
        "#,
    )
    .bind(guild_id)
    .fetch_all(&state.db)
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| row.into_response_with_settings(&settings))
        .collect())
}

async fn require_create_emoji_permission(
    state: &AppState,
    guild_id: &str,
    user_id: &str,
) -> Result<(), AppError> {
    let perms = permission_service::compute_guild_permissions(state, guild_id, user_id).await?;
    if !perms.intersects(PermissionFlags::MANAGE_EXPRESSIONS | PermissionFlags::CREATE_EXPRESSIONS)
    {
        return Err(AppError::missing_permissions());
    }
    Ok(())
}

async fn require_manage_emoji_permission(
    state: &AppState,
    guild_id: &str,
    user_id: &str,
    creator_id: Option<&str>,
) -> Result<(), AppError> {
    let perms = permission_service::compute_guild_permissions(state, guild_id, user_id).await?;
    let can_manage = perms.contains(PermissionFlags::MANAGE_EXPRESSIONS)
        || (creator_id == Some(user_id) && perms.contains(PermissionFlags::CREATE_EXPRESSIONS));
    if !can_manage {
        return Err(AppError::missing_permissions());
    }
    Ok(())
}

async fn check_emoji_quota_tx(
    tx: &mut sqlx::Transaction<'_, MySql>,
    guild_id: &str,
    animated: bool,
    max_total: i64,
    max_static: i64,
    max_animated: i64,
) -> Result<(), AppError> {
    let row = sqlx::query_as::<_, EmojiQuotaRow>(
        r#"
        SELECT
            COUNT(*) AS total_cnt,
            COALESCE(SUM(CASE WHEN animated = 0 THEN 1 ELSE 0 END), 0) AS static_cnt,
            COALESCE(SUM(CASE WHEN animated = 1 THEN 1 ELSE 0 END), 0) AS animated_cnt
        FROM guild_emojis
        WHERE guild_id = ?
        "#,
    )
    .bind(guild_id)
    .fetch_one(&mut **tx)
    .await?;

    if row.total_cnt >= max_total
        || (animated && row.animated_cnt >= max_animated)
        || (!animated && row.static_cnt >= max_static)
    {
        return Err(AppError::max_emojis());
    }
    Ok(())
}

async fn insert_emoji_tx(
    state: &AppState,
    guild_id: &str,
    creator_id: &str,
    emoji_id: &str,
    name: &str,
    animated: bool,
) -> Result<GuildEmoji, AppError> {
    let now = Utc::now().timestamp_millis().max(0) as u64;
    let mut tx = state.db.begin().await?;

    let guild_row: Option<(bool, u32)> =
        sqlx::query_as("SELECT discoverable, feature_flags FROM guilds WHERE id = ? FOR UPDATE")
            .bind(guild_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some((discoverable, feature_flags)) = guild_row else {
        return Err(AppError::unknown_guild());
    };

    let features = effective_guild_features(
        discoverable,
        feature_flags,
        state.settings().community.premium_everyone,
    );
    let (max_total, max_static, max_animated) =
        entitlement_service::guild_emoji_limits_for_features(&features);
    check_emoji_quota_tx(
        &mut tx,
        guild_id,
        animated,
        max_total,
        max_static,
        max_animated,
    )
    .await?;

    sqlx::query(
        "INSERT INTO guild_emojis (id, guild_id, name, animated, creator_id, created_at) VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(emoji_id)
    .bind(guild_id)
    .bind(name)
    .bind(animated)
    .bind(creator_id)
    .bind(now)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    Ok(GuildEmoji {
        id: emoji_id.to_string(),
        name: name.to_string(),
        animated,
        nsfw: false,
    })
}

pub async fn create_emoji(
    state: &AppState,
    guild_id: &str,
    user_id: &str,
    payload: CreateGuildEmojiRequest,
    audit_reason: Option<&str>,
) -> Result<GuildEmoji, AppError> {
    validate_snowflake("guild_id", guild_id).map_err(|_| AppError::unknown_guild())?;
    require_create_emoji_permission(state, guild_id, user_id).await?;
    media_service::ensure_uploads_enabled(state.settings().media.uploads_enabled, "image")?;

    let name = validate_emoji_name(&payload.name)?;
    let decoded =
        decode_and_validate_upload("image", &payload.image, MediaUploadKind::Emoji).await?;
    let emoji_id = DISCORD_SNOWFLAKE.generate(None).to_string();

    let media_dir = &state.config.media_dir;
    let target = MediaStorageTarget::Emoji {
        emoji_id: &emoji_id,
    };
    media_service::write_media_file(media_dir, &target, Arc::clone(&decoded.bytes)).await?;

    let emoji =
        match insert_emoji_tx(state, guild_id, user_id, &emoji_id, &name, decoded.animated).await {
            Ok(e) => e,
            Err(err) => {
                media_service::delete_emoji_file(media_dir, &emoji_id).await;
                return Err(err);
            }
        };

    dispatch_guild_emojis_update(state, guild_id).await;
    record_emoji_audit(
        state,
        guild_id,
        user_id,
        AuditLogActionType::EmojiCreate,
        &emoji.id,
        audit_reason,
        None,
        Some(&emoji),
    )
    .await;

    Ok(emoji)
}

pub async fn bulk_create_emojis(
    state: &AppState,
    guild_id: &str,
    user_id: &str,
    payload: BulkCreateGuildEmojiRequest,
    audit_reason: Option<&str>,
) -> Result<BulkCreateGuildEmojiResponse, AppError> {
    validate_snowflake("guild_id", guild_id).map_err(|_| AppError::unknown_guild())?;
    if payload.emojis.is_empty() || payload.emojis.len() > MAX_BULK_GUILD_EMOJIS {
        return Err(AppError::validation(
            "emojis",
            ValidationCode::ValueMustBeIntegerInRange,
            format!("Bulk create accepts between 1 and {MAX_BULK_GUILD_EMOJIS} emojis."),
        ));
    }
    require_create_emoji_permission(state, guild_id, user_id).await?;
    media_service::ensure_uploads_enabled(state.settings().media.uploads_enabled, "emojis")?;

    let mut success = Vec::new();
    let mut failed = Vec::new();
    let media_dir = &state.config.media_dir;

    for item in payload.emojis {
        let item_name = item.name.clone();
        let name = match validate_emoji_name(&item.name) {
            Ok(n) => n,
            Err(err) => {
                failed.push(BulkCreateGuildEmojiFailedItem {
                    name: item_name,
                    error: err.to_string(),
                });
                continue;
            }
        };

        let decoded =
            match decode_and_validate_upload("image", &item.image, MediaUploadKind::Emoji).await {
                Ok(d) => d,
                Err(err) => {
                    failed.push(BulkCreateGuildEmojiFailedItem {
                        name: item_name,
                        error: err.to_string(),
                    });
                    continue;
                }
            };

        let emoji_id = DISCORD_SNOWFLAKE.generate(None).to_string();
        let target = MediaStorageTarget::Emoji {
            emoji_id: &emoji_id,
        };
        if let Err(err) =
            media_service::write_media_file(media_dir, &target, Arc::clone(&decoded.bytes)).await
        {
            failed.push(BulkCreateGuildEmojiFailedItem {
                name: item_name,
                error: err.to_string(),
            });
            continue;
        }

        match insert_emoji_tx(state, guild_id, user_id, &emoji_id, &name, decoded.animated).await {
            Ok(emoji) => {
                record_emoji_audit(
                    state,
                    guild_id,
                    user_id,
                    AuditLogActionType::EmojiCreate,
                    &emoji.id,
                    audit_reason,
                    None,
                    Some(&emoji),
                )
                .await;
                success.push(emoji);
            }
            Err(err) => {
                media_service::delete_emoji_file(media_dir, &emoji_id).await;
                failed.push(BulkCreateGuildEmojiFailedItem {
                    name: item_name,
                    error: err.to_string(),
                });
            }
        }
    }

    if !success.is_empty() {
        dispatch_guild_emojis_update(state, guild_id).await;
    }

    Ok(BulkCreateGuildEmojiResponse { success, failed })
}

pub async fn clone_emoji(
    state: &AppState,
    guild_id: &str,
    user_id: &str,
    payload: CloneGuildEmojiRequest,
    audit_reason: Option<&str>,
) -> Result<GuildEmoji, AppError> {
    validate_snowflake("guild_id", guild_id).map_err(|_| AppError::unknown_guild())?;
    validate_snowflake("source_emoji_id", &payload.source_emoji_id)?;
    require_create_emoji_permission(state, guild_id, user_id).await?;
    media_service::ensure_uploads_enabled(state.settings().media.uploads_enabled, "emoji_id")?;

    let src = load_accessible_emoji_source(state, &payload.source_emoji_id, user_id).await?;
    let new_emoji_id = DISCORD_SNOWFLAKE.generate(None).to_string();
    let media_dir = &state.config.media_dir;

    let (animated, _) = media_service::clone_emoji_file(media_dir, &src.id, &new_emoji_id).await?;

    let emoji = match insert_emoji_tx(
        state,
        guild_id,
        user_id,
        &new_emoji_id,
        &src.name,
        animated || src.animated,
    )
    .await
    {
        Ok(e) => e,
        Err(err) => {
            media_service::delete_emoji_file(media_dir, &new_emoji_id).await;
            return Err(err);
        }
    };

    dispatch_guild_emojis_update(state, guild_id).await;
    record_emoji_audit(
        state,
        guild_id,
        user_id,
        AuditLogActionType::EmojiCreate,
        &emoji.id,
        audit_reason,
        None,
        Some(&emoji),
    )
    .await;

    Ok(emoji)
}

pub async fn update_emoji(
    state: &AppState,
    guild_id: &str,
    emoji_id: &str,
    user_id: &str,
    payload: UpdateGuildEmojiRequest,
    audit_reason: Option<&str>,
) -> Result<GuildEmoji, AppError> {
    validate_snowflake("guild_id", guild_id).map_err(|_| AppError::unknown_guild())?;
    validate_snowflake("emoji_id", emoji_id).map_err(|_| AppError::unknown_emoji())?;
    let name = validate_emoji_name(&payload.name)?;

    let existing = sqlx::query_as::<_, GuildEmojiRow>(
        "SELECT id, guild_id, name, animated, creator_id, created_at FROM guild_emojis WHERE id = ? AND guild_id = ?",
    )
    .bind(emoji_id)
    .bind(guild_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(AppError::unknown_emoji)?;

    require_manage_emoji_permission(state, guild_id, user_id, existing.creator_id.as_deref())
        .await?;

    if existing.name == name {
        return Ok(GuildEmoji::from(existing));
    }

    sqlx::query("UPDATE guild_emojis SET name = ? WHERE id = ? AND guild_id = ?")
        .bind(&name)
        .bind(emoji_id)
        .bind(guild_id)
        .execute(&state.db)
        .await?;

    let prev = GuildEmoji::from(existing);
    let updated = GuildEmoji {
        id: prev.id.clone(),
        name,
        animated: prev.animated,
        nsfw: false,
    };

    dispatch_guild_emojis_update(state, guild_id).await;
    record_emoji_audit(
        state,
        guild_id,
        user_id,
        AuditLogActionType::EmojiUpdate,
        emoji_id,
        audit_reason,
        Some(&prev),
        Some(&updated),
    )
    .await;

    Ok(updated)
}

pub async fn delete_emoji(
    state: &AppState,
    guild_id: &str,
    emoji_id: &str,
    user_id: &str,
    audit_reason: Option<&str>,
) -> Result<(), AppError> {
    validate_snowflake("guild_id", guild_id).map_err(|_| AppError::unknown_guild())?;
    validate_snowflake("emoji_id", emoji_id).map_err(|_| AppError::unknown_emoji())?;

    let existing = sqlx::query_as::<_, GuildEmojiRow>(
        "SELECT id, guild_id, name, animated, creator_id, created_at FROM guild_emojis WHERE id = ? AND guild_id = ?",
    )
    .bind(emoji_id)
    .bind(guild_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(AppError::unknown_emoji)?;

    require_manage_emoji_permission(state, guild_id, user_id, existing.creator_id.as_deref())
        .await?;

    let res = sqlx::query("DELETE FROM guild_emojis WHERE id = ? AND guild_id = ?")
        .bind(emoji_id)
        .bind(guild_id)
        .execute(&state.db)
        .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::unknown_emoji());
    }

    media_service::delete_emoji_file(&state.config.media_dir, emoji_id).await;
    dispatch_guild_emojis_update(state, guild_id).await;

    let prev = GuildEmoji::from(existing);
    record_emoji_audit(
        state,
        guild_id,
        user_id,
        AuditLogActionType::EmojiDelete,
        emoji_id,
        audit_reason,
        Some(&prev),
        None,
    )
    .await;

    Ok(())
}

pub async fn get_emoji_metadata(
    state: &AppState,
    emoji_id: &str,
    viewer_id: &str,
) -> Result<GuildEmojiMetadataResponse, AppError> {
    if validate_snowflake("emoji_id", emoji_id).is_err() {
        return Err(AppError::unknown_emoji());
    }
    let src = load_accessible_emoji_source(state, emoji_id, viewer_id).await?;
    Ok(GuildEmojiMetadataResponse {
        id: src.id,
        guild_id: src.guild_id,
        name: src.name,
        animated: src.animated,
        allow_cloning: true,
    })
}

pub async fn get_emoji_source(
    state: &AppState,
    emoji_id: &str,
    viewer_id: &str,
) -> Result<GuildExpressionSourceGuildResponse, AppError> {
    if validate_snowflake("emoji_id", emoji_id).is_err() {
        return Err(AppError::unknown_emoji());
    }
    let src = load_accessible_emoji_source(state, emoji_id, viewer_id).await?;
    let mut features = Vec::new();
    if src.guild_discoverable {
        features.push(FEATURE_DISCOVERABLE.to_string());
    }
    Ok(GuildExpressionSourceGuildResponse {
        id: src.guild_id,
        name: src.guild_name,
        icon: src.guild_icon,
        features,
    })
}

async fn load_accessible_emoji_source(
    state: &AppState,
    emoji_id: &str,
    viewer_id: &str,
) -> Result<SourceEmojiRow, AppError> {
    let row = sqlx::query_as::<_, SourceEmojiRow>(
        r#"
        SELECT
            ge.id, ge.guild_id, ge.name, ge.animated,
            g.name AS guild_name, g.icon AS guild_icon, g.discoverable AS guild_discoverable
        FROM guild_emojis ge
        INNER JOIN guilds g ON g.id = ge.guild_id
        WHERE ge.id = ?
        LIMIT 1
        "#,
    )
    .bind(emoji_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(AppError::unknown_emoji)?;

    if !row.guild_discoverable
        && !member_service::is_member(state, &row.guild_id, viewer_id).await?
    {
        return Err(AppError::unknown_emoji());
    }

    Ok(row)
}

async fn dispatch_guild_emojis_update(state: &AppState, guild_id: &str) {
    let Ok(emojis) = fetch_guild_emojis(state, guild_id).await else {
        return;
    };
    let evt = GuildEmojisUpdateEvent {
        guild_id,
        emojis: &emojis,
    };
    state
        .dispatch_guild(events::GUILD_EMOJIS_UPDATE, &evt, guild_id)
        .await;
}

fn emoji_audit_snapshot(emoji: &GuildEmoji) -> Vec<(&'static str, Value)> {
    vec![
        ("name", Value::String(emoji.name.clone())),
        ("animated", Value::Bool(emoji.animated)),
    ]
}

#[allow(clippy::too_many_arguments)]
async fn record_emoji_audit(
    state: &AppState,
    guild_id: &str,
    actor_id: &str,
    action: AuditLogActionType,
    emoji_id: &str,
    reason: Option<&str>,
    prev: Option<&GuildEmoji>,
    next: Option<&GuildEmoji>,
) {
    let prev_snap = prev.map(emoji_audit_snapshot);
    let next_snap = next.map(emoji_audit_snapshot);
    audit_log_service::record_best_effort(
        state,
        audit_log_service::RecordAuditLog {
            guild_id,
            actor_id,
            action,
            target_id: Some(emoji_id),
            reason,
            options: AuditLogOptions::default(),
            changes: audit_log_service::compute_snapshot_changes(
                prev_snap.as_deref(),
                next_snap.as_deref(),
            ),
        },
    )
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emoji_name_validation_matches_fluxer_rules() {
        assert_eq!(validate_emoji_name("  pepe_01 ").unwrap(), "pepe_01");
        assert!(validate_emoji_name("a").is_err());
        assert!(validate_emoji_name(&"x".repeat(33)).is_err());
        assert!(validate_emoji_name("bad-name").is_err());
        assert!(validate_emoji_name("bad name").is_err());
        assert!(validate_emoji_name("😀😀").is_err());
    }
}
