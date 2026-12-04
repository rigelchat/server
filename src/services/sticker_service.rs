use std::collections::{HashMap, HashSet};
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
    MAX_BULK_GUILD_STICKERS, MAX_MESSAGE_STICKERS, MAX_STICKER_DESCRIPTION_LENGTH,
    MAX_STICKER_NAME_LENGTH, MAX_STICKER_TAG_LENGTH, MAX_STICKER_TAGS, MIN_STICKER_NAME_LENGTH,
    MIN_STICKER_TAG_LENGTH,
};
use crate::error::{AppError, ValidationCode};
use crate::models::audit_log::AuditLogOptions;
use crate::models::emoji::GuildExpressionSourceGuildResponse;
use crate::models::gateway::events::GuildStickersUpdateEvent;
use crate::models::sticker::{
    BulkCreateGuildStickerFailedItem, BulkCreateGuildStickerRequest,
    BulkCreateGuildStickerResponse, CloneGuildStickerRequest, CreateGuildStickerRequest,
    GuildSticker, GuildStickerMetadataResponse, GuildStickerRow, GuildStickerWithUser,
    GuildStickerWithUserRow, MessageStickerRow, UpdateGuildStickerRequest, parse_tags_json,
    serialize_tags_json,
};
use crate::services::media_service::{
    self, MediaStorageTarget, MediaUploadKind, decode_and_validate_upload,
};
use crate::services::{audit_log_service, entitlement_service, member_service, permission_service};
use crate::utils::snowflake::{DISCORD_SNOWFLAKE, validate_snowflake};
use crate::utils::validation::reject_control_chars;

#[derive(FromRow)]
struct SourceStickerRow {
    id: String,
    guild_id: String,
    name: String,
    description: String,
    tags_json: Option<String>,
    animated: bool,
    guild_name: String,
    guild_icon: Option<String>,
    guild_discoverable: bool,
}

pub fn validate_sticker_name(raw: &str) -> Result<String, AppError> {
    let trimmed = raw.trim();
    let char_len = trimmed.chars().count();
    if !(MIN_STICKER_NAME_LENGTH..=MAX_STICKER_NAME_LENGTH).contains(&char_len) {
        return Err(AppError::validation(
            "name",
            ValidationCode::StringLengthInvalid,
            format!(
                "Sticker name must be between {MIN_STICKER_NAME_LENGTH} and {MAX_STICKER_NAME_LENGTH} characters."
            ),
        ));
    }
    reject_control_chars("name", trimmed)?;
    Ok(trimmed.to_string())
}

pub fn validate_sticker_description(raw: Option<&str>) -> Result<String, AppError> {
    let Some(raw_str) = raw else {
        return Ok(String::new());
    };
    let trimmed = raw_str.trim();
    if trimmed.chars().count() > MAX_STICKER_DESCRIPTION_LENGTH {
        return Err(AppError::validation(
            "description",
            ValidationCode::StringLengthInvalid,
            format!(
                "Sticker description must be {MAX_STICKER_DESCRIPTION_LENGTH} characters or less."
            ),
        ));
    }
    reject_control_chars("description", trimmed)?;
    Ok(trimmed.to_string())
}

pub fn validate_sticker_tags(raw: Option<&[String]>) -> Result<Vec<String>, AppError> {
    let Some(tags) = raw else {
        return Ok(Vec::new());
    };
    if tags.len() > MAX_STICKER_TAGS {
        return Err(AppError::validation(
            "tags",
            ValidationCode::ValueMustBeIntegerInRange,
            format!("Sticker tags can contain at most {MAX_STICKER_TAGS} tags."),
        ));
    }
    let mut seen = HashSet::with_capacity(tags.len());
    let mut cleaned = Vec::with_capacity(tags.len());
    for tag in tags {
        let trimmed = tag.trim();
        let char_len = trimmed.chars().count();
        if !(MIN_STICKER_TAG_LENGTH..=MAX_STICKER_TAG_LENGTH).contains(&char_len) {
            return Err(AppError::validation(
                "tags",
                ValidationCode::StringLengthInvalid,
                format!(
                    "Each sticker tag must be between {MIN_STICKER_TAG_LENGTH} and {MAX_STICKER_TAG_LENGTH} characters."
                ),
            ));
        }
        reject_control_chars("tags", trimmed)?;
        let s = trimmed.to_string();
        if seen.insert(s.clone()) {
            cleaned.push(s);
        }
    }
    Ok(cleaned)
}

pub async fn fetch_guild_stickers(
    state: &AppState,
    guild_id: &str,
) -> Result<Vec<GuildSticker>, AppError> {
    let rows = sqlx::query_as::<_, GuildStickerRow>(
        "SELECT id, guild_id, name, description, tags_json, animated, creator_id, created_at FROM guild_stickers WHERE guild_id = ? ORDER BY id_num ASC",
    )
    .bind(guild_id)
    .fetch_all(&state.db)
    .await?;

    Ok(rows.into_iter().map(GuildSticker::from).collect())
}

pub async fn fetch_guild_stickers_batch(
    state: &AppState,
    guild_ids: &[String],
) -> Result<HashMap<String, Vec<GuildSticker>>, AppError> {
    if guild_ids.is_empty() {
        return Ok(HashMap::new());
    }

    let mut map: HashMap<String, Vec<GuildSticker>> = HashMap::new();
    for chunk in guild_ids.chunks(500) {
        let mut qb = QueryBuilder::<MySql>::new(
            "SELECT id, guild_id, name, description, tags_json, animated, creator_id, created_at FROM guild_stickers WHERE guild_id IN (",
        );
        let mut sep = qb.separated(", ");
        for gid in chunk {
            sep.push_bind(gid);
        }
        qb.push(") ORDER BY id_num ASC");
        let rows: Vec<GuildStickerRow> = qb.build_query_as().fetch_all(&state.db).await?;
        for r in rows {
            let gid = r.guild_id.clone();
            map.entry(gid).or_default().push(GuildSticker::from(r));
        }
    }

    Ok(map)
}

pub async fn fetch_guild_sticker_ids(db: &sqlx::MySqlPool, guild_id: &str) -> Vec<String> {
    sqlx::query_scalar("SELECT id FROM guild_stickers WHERE guild_id = ?")
        .bind(guild_id)
        .fetch_all(db)
        .await
        .unwrap_or_default()
}

pub async fn fetch_stickers_for_messages_batch(
    state: &AppState,
    msg_ids: &[String],
) -> Result<HashMap<String, Vec<GuildSticker>>, AppError> {
    if msg_ids.is_empty() {
        return Ok(HashMap::new());
    }

    let mut map: HashMap<String, Vec<GuildSticker>> = HashMap::new();
    for chunk in msg_ids.chunks(500) {
        let mut qb = QueryBuilder::<MySql>::new(
            "SELECT message_id, sticker_id, name, description, tags_json, animated FROM message_stickers WHERE message_id IN (",
        );
        let mut sep = qb.separated(", ");
        for mid in chunk {
            sep.push_bind(mid);
        }
        qb.push(") ORDER BY message_id ASC, position ASC");
        let rows: Vec<MessageStickerRow> = qb.build_query_as().fetch_all(&state.db).await?;
        for r in rows {
            let mid = r.message_id.clone();
            map.entry(mid).or_default().push(GuildSticker::from(r));
        }
    }

    Ok(map)
}

pub async fn list_guild_stickers(
    state: &AppState,
    guild_id: &str,
    user_id: &str,
) -> Result<Vec<GuildStickerWithUser>, AppError> {
    validate_snowflake("guild_id", guild_id).map_err(|_| AppError::unknown_guild())?;
    member_service::require_member(state, guild_id, user_id).await?;

    let settings = state.settings();
    let rows = sqlx::query_as::<_, GuildStickerWithUserRow>(
        r#"
        SELECT
            gs.id, gs.guild_id, gs.name, gs.description, gs.tags_json, gs.animated, gs.creator_id,
            u.username, u.discriminator, u.global_name, u.avatar, u.avatar_color,
            u.bot, u.public_flags, u.premium_flags
        FROM guild_stickers gs
        LEFT JOIN users u ON u.id = gs.creator_id
        WHERE gs.guild_id = ?
        ORDER BY gs.id_num ASC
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

async fn require_create_sticker_permission(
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

async fn require_manage_sticker_permission(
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

#[allow(clippy::too_many_arguments)]
async fn insert_sticker_tx(
    state: &AppState,
    guild_id: &str,
    creator_id: &str,
    sticker_id: &str,
    name: &str,
    description: &str,
    tags: &[String],
    animated: bool,
) -> Result<GuildSticker, AppError> {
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
    let max_stickers = entitlement_service::guild_sticker_limit_for_features(&features);

    let current_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM guild_stickers WHERE guild_id = ?")
            .bind(guild_id)
            .fetch_one(&mut *tx)
            .await?;
    if current_count >= max_stickers {
        return Err(AppError::max_stickers());
    }

    let now = Utc::now().timestamp_millis().max(0) as u64;
    let tags_json = serialize_tags_json(tags);

    sqlx::query(
        r#"
        INSERT INTO guild_stickers (id, guild_id, name, description, tags_json, animated, creator_id, created_at)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?)
        "#,
    )
    .bind(sticker_id)
    .bind(guild_id)
    .bind(name)
    .bind(description)
    .bind(&tags_json)
    .bind(animated)
    .bind(creator_id)
    .bind(now)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    Ok(GuildSticker {
        id: sticker_id.to_string(),
        name: name.to_string(),
        description: description.to_string(),
        tags: tags.to_vec(),
        animated,
        nsfw: false,
    })
}

pub async fn create_sticker(
    state: &AppState,
    guild_id: &str,
    user_id: &str,
    payload: CreateGuildStickerRequest,
    audit_reason: Option<&str>,
) -> Result<GuildSticker, AppError> {
    validate_snowflake("guild_id", guild_id).map_err(|_| AppError::unknown_guild())?;
    require_create_sticker_permission(state, guild_id, user_id).await?;
    media_service::ensure_uploads_enabled(state.settings().media.uploads_enabled, "image")?;

    let name = validate_sticker_name(&payload.name)?;
    let description = validate_sticker_description(payload.description.as_deref())?;
    let tags = validate_sticker_tags(payload.tags.as_deref())?;
    let decoded =
        decode_and_validate_upload("image", &payload.image, MediaUploadKind::Sticker).await?;
    let sticker_id = DISCORD_SNOWFLAKE.generate(None).to_string();

    let media_dir = &state.config.media_dir;
    let target = MediaStorageTarget::Sticker {
        sticker_id: &sticker_id,
    };
    media_service::write_media_file(media_dir, &target, Arc::clone(&decoded.bytes)).await?;

    let sticker = match insert_sticker_tx(
        state,
        guild_id,
        user_id,
        &sticker_id,
        &name,
        &description,
        &tags,
        decoded.animated,
    )
    .await
    {
        Ok(s) => s,
        Err(err) => {
            media_service::delete_sticker_file(media_dir, &sticker_id).await;
            return Err(err);
        }
    };

    dispatch_guild_stickers_update(state, guild_id).await;
    record_sticker_audit(
        state,
        guild_id,
        user_id,
        AuditLogActionType::StickerCreate,
        &sticker.id,
        audit_reason,
        None,
        Some(&sticker),
    )
    .await;

    Ok(sticker)
}

pub async fn bulk_create_stickers(
    state: &AppState,
    guild_id: &str,
    user_id: &str,
    payload: BulkCreateGuildStickerRequest,
    audit_reason: Option<&str>,
) -> Result<BulkCreateGuildStickerResponse, AppError> {
    validate_snowflake("guild_id", guild_id).map_err(|_| AppError::unknown_guild())?;
    if payload.stickers.is_empty() || payload.stickers.len() > MAX_BULK_GUILD_STICKERS {
        return Err(AppError::validation(
            "stickers",
            ValidationCode::ValueMustBeIntegerInRange,
            format!("Bulk create accepts between 1 and {MAX_BULK_GUILD_STICKERS} stickers."),
        ));
    }
    require_create_sticker_permission(state, guild_id, user_id).await?;
    media_service::ensure_uploads_enabled(state.settings().media.uploads_enabled, "stickers")?;

    let mut success = Vec::new();
    let mut failed = Vec::new();
    let media_dir = &state.config.media_dir;

    for item in payload.stickers {
        let item_name = item.name.clone();
        let name = match validate_sticker_name(&item.name) {
            Ok(n) => n,
            Err(err) => {
                failed.push(BulkCreateGuildStickerFailedItem {
                    name: item_name,
                    error: err.to_string(),
                });
                continue;
            }
        };
        let description = match validate_sticker_description(item.description.as_deref()) {
            Ok(d) => d,
            Err(err) => {
                failed.push(BulkCreateGuildStickerFailedItem {
                    name: item_name,
                    error: err.to_string(),
                });
                continue;
            }
        };
        let tags = match validate_sticker_tags(item.tags.as_deref()) {
            Ok(t) => t,
            Err(err) => {
                failed.push(BulkCreateGuildStickerFailedItem {
                    name: item_name,
                    error: err.to_string(),
                });
                continue;
            }
        };

        let decoded = match decode_and_validate_upload(
            "image",
            &item.image,
            MediaUploadKind::Sticker,
        )
        .await
        {
            Ok(d) => d,
            Err(err) => {
                failed.push(BulkCreateGuildStickerFailedItem {
                    name: item_name,
                    error: err.to_string(),
                });
                continue;
            }
        };

        let sticker_id = DISCORD_SNOWFLAKE.generate(None).to_string();
        let target = MediaStorageTarget::Sticker {
            sticker_id: &sticker_id,
        };
        if let Err(err) =
            media_service::write_media_file(media_dir, &target, Arc::clone(&decoded.bytes)).await
        {
            failed.push(BulkCreateGuildStickerFailedItem {
                name: item_name,
                error: err.to_string(),
            });
            continue;
        }

        match insert_sticker_tx(
            state,
            guild_id,
            user_id,
            &sticker_id,
            &name,
            &description,
            &tags,
            decoded.animated,
        )
        .await
        {
            Ok(sticker) => {
                record_sticker_audit(
                    state,
                    guild_id,
                    user_id,
                    AuditLogActionType::StickerCreate,
                    &sticker.id,
                    audit_reason,
                    None,
                    Some(&sticker),
                )
                .await;
                success.push(sticker);
            }
            Err(err) => {
                media_service::delete_sticker_file(media_dir, &sticker_id).await;
                failed.push(BulkCreateGuildStickerFailedItem {
                    name: item_name,
                    error: err.to_string(),
                });
            }
        }
    }

    if !success.is_empty() {
        dispatch_guild_stickers_update(state, guild_id).await;
    }

    Ok(BulkCreateGuildStickerResponse { success, failed })
}

pub async fn clone_sticker(
    state: &AppState,
    guild_id: &str,
    user_id: &str,
    payload: CloneGuildStickerRequest,
    audit_reason: Option<&str>,
) -> Result<GuildSticker, AppError> {
    validate_snowflake("guild_id", guild_id).map_err(|_| AppError::unknown_guild())?;
    let source_sticker_id = payload.source_sticker_id.trim().to_string();
    if validate_snowflake("source_sticker_id", &source_sticker_id).is_err() {
        return Err(AppError::unknown_sticker());
    }

    require_create_sticker_permission(state, guild_id, user_id).await?;
    media_service::ensure_uploads_enabled(
        state.settings().media.uploads_enabled,
        "source_sticker_id",
    )?;

    let src = load_accessible_sticker_source(state, &source_sticker_id, user_id).await?;
    let tags = parse_tags_json(src.tags_json.as_deref());
    let new_sticker_id = DISCORD_SNOWFLAKE.generate(None).to_string();
    let media_dir = &state.config.media_dir;
    let (animated, _) =
        media_service::clone_sticker_file(media_dir, &src.id, &new_sticker_id).await?;

    let sticker = match insert_sticker_tx(
        state,
        guild_id,
        user_id,
        &new_sticker_id,
        &src.name,
        &src.description,
        &tags,
        animated || src.animated,
    )
    .await
    {
        Ok(s) => s,
        Err(err) => {
            media_service::delete_sticker_file(media_dir, &new_sticker_id).await;
            return Err(err);
        }
    };

    dispatch_guild_stickers_update(state, guild_id).await;
    record_sticker_audit(
        state,
        guild_id,
        user_id,
        AuditLogActionType::StickerCreate,
        &sticker.id,
        audit_reason,
        None,
        Some(&sticker),
    )
    .await;

    Ok(sticker)
}

pub async fn update_sticker(
    state: &AppState,
    guild_id: &str,
    sticker_id: &str,
    user_id: &str,
    payload: UpdateGuildStickerRequest,
    audit_reason: Option<&str>,
) -> Result<GuildSticker, AppError> {
    validate_snowflake("guild_id", guild_id).map_err(|_| AppError::unknown_guild())?;
    validate_snowflake("sticker_id", sticker_id).map_err(|_| AppError::unknown_sticker())?;

    let req_name = match payload.name.as_deref() {
        Some(raw) => Some(validate_sticker_name(raw)?),
        None => None,
    };
    let req_description = match payload.description {
        Some(opt) => Some(validate_sticker_description(opt.as_deref())?),
        None => None,
    };
    let req_tags = match payload.tags {
        Some(opt) => Some(validate_sticker_tags(opt.as_deref())?),
        None => None,
    };

    let existing = sqlx::query_as::<_, GuildStickerRow>(
        "SELECT id, guild_id, name, description, tags_json, animated, creator_id, created_at FROM guild_stickers WHERE id = ? AND guild_id = ?",
    )
    .bind(sticker_id)
    .bind(guild_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(AppError::unknown_sticker)?;

    require_manage_sticker_permission(state, guild_id, user_id, existing.creator_id.as_deref())
        .await?;

    let prev = GuildSticker::from(existing);
    let next_name = req_name.unwrap_or_else(|| prev.name.clone());
    let next_description = req_description.unwrap_or_else(|| prev.description.clone());
    let next_tags = req_tags.unwrap_or_else(|| prev.tags.clone());

    if next_name == prev.name && next_description == prev.description && next_tags == prev.tags {
        return Ok(prev);
    }

    let next_tags_json = serialize_tags_json(&next_tags);
    sqlx::query(
        "UPDATE guild_stickers SET name = ?, description = ?, tags_json = ? WHERE id = ? AND guild_id = ?",
    )
    .bind(&next_name)
    .bind(&next_description)
    .bind(&next_tags_json)
    .bind(sticker_id)
    .bind(guild_id)
    .execute(&state.db)
    .await?;

    let updated = GuildSticker {
        id: prev.id.clone(),
        name: next_name,
        description: next_description,
        tags: next_tags,
        animated: prev.animated,
        nsfw: false,
    };

    dispatch_guild_stickers_update(state, guild_id).await;
    record_sticker_audit(
        state,
        guild_id,
        user_id,
        AuditLogActionType::StickerUpdate,
        sticker_id,
        audit_reason,
        Some(&prev),
        Some(&updated),
    )
    .await;

    Ok(updated)
}

pub async fn delete_sticker(
    state: &AppState,
    guild_id: &str,
    sticker_id: &str,
    user_id: &str,
    purge: bool,
    audit_reason: Option<&str>,
) -> Result<(), AppError> {
    validate_snowflake("guild_id", guild_id).map_err(|_| AppError::unknown_guild())?;
    validate_snowflake("sticker_id", sticker_id).map_err(|_| AppError::unknown_sticker())?;

    let existing = sqlx::query_as::<_, GuildStickerRow>(
        "SELECT id, guild_id, name, description, tags_json, animated, creator_id, created_at FROM guild_stickers WHERE id = ? AND guild_id = ?",
    )
    .bind(sticker_id)
    .bind(guild_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(AppError::unknown_sticker)?;

    require_manage_sticker_permission(state, guild_id, user_id, existing.creator_id.as_deref())
        .await?;

    let mut tx = state.db.begin().await?;
    let res = sqlx::query("DELETE FROM guild_stickers WHERE id = ? AND guild_id = ?")
        .bind(sticker_id)
        .bind(guild_id)
        .execute(&mut *tx)
        .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::unknown_sticker());
    }
    if purge {
        sqlx::query("DELETE FROM message_stickers WHERE sticker_id = ?")
            .bind(sticker_id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;

    media_service::delete_sticker_file(&state.config.media_dir, sticker_id).await;
    dispatch_guild_stickers_update(state, guild_id).await;

    let prev = GuildSticker::from(existing);
    record_sticker_audit(
        state,
        guild_id,
        user_id,
        AuditLogActionType::StickerDelete,
        sticker_id,
        audit_reason,
        Some(&prev),
        None,
    )
    .await;

    Ok(())
}

pub async fn get_sticker_metadata(
    state: &AppState,
    sticker_id: &str,
    viewer_id: &str,
) -> Result<GuildStickerMetadataResponse, AppError> {
    if validate_snowflake("sticker_id", sticker_id).is_err() {
        return Err(AppError::unknown_sticker());
    }
    let src = load_accessible_sticker_source(state, sticker_id, viewer_id).await?;
    Ok(GuildStickerMetadataResponse {
        id: src.id,
        guild_id: src.guild_id,
        name: src.name,
        description: src.description,
        tags: parse_tags_json(src.tags_json.as_deref()),
        animated: src.animated,
        allow_cloning: true,
    })
}

pub async fn get_sticker_source(
    state: &AppState,
    sticker_id: &str,
    viewer_id: &str,
) -> Result<GuildExpressionSourceGuildResponse, AppError> {
    if validate_snowflake("sticker_id", sticker_id).is_err() {
        return Err(AppError::unknown_sticker());
    }
    let src = load_accessible_sticker_source(state, sticker_id, viewer_id).await?;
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

async fn load_accessible_sticker_source(
    state: &AppState,
    sticker_id: &str,
    viewer_id: &str,
) -> Result<SourceStickerRow, AppError> {
    let row = sqlx::query_as::<_, SourceStickerRow>(
        r#"
        SELECT
            gs.id, gs.guild_id, gs.name, gs.description, gs.tags_json, gs.animated,
            g.name AS guild_name, g.icon AS guild_icon, g.discoverable AS guild_discoverable
        FROM guild_stickers gs
        INNER JOIN guilds g ON g.id = gs.guild_id
        WHERE gs.id = ?
        LIMIT 1
        "#,
    )
    .bind(sticker_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(AppError::unknown_sticker)?;

    if !row.guild_discoverable
        && !member_service::is_member(state, &row.guild_id, viewer_id).await?
    {
        return Err(AppError::unknown_sticker());
    }

    Ok(row)
}

/// Resolve message `sticker_ids` against `guild_stickers`, enforcing `USE_EXTERNAL_STICKERS` and source accessibility.
pub async fn resolve_message_stickers(
    state: &AppState,
    guild_id: &str,
    user_id: &str,
    perms: PermissionFlags,
    raw_sticker_ids: Option<Vec<String>>,
) -> Result<Vec<GuildSticker>, AppError> {
    let Some(ids) = raw_sticker_ids else {
        return Ok(Vec::new());
    };
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    if ids.len() > MAX_MESSAGE_STICKERS {
        return Err(AppError::validation(
            "sticker_ids",
            ValidationCode::ValueMustBeIntegerInRange,
            format!("You can send at most {MAX_MESSAGE_STICKERS} stickers per message."),
        ));
    }

    let mut seen = HashSet::with_capacity(ids.len());
    let mut ordered_ids = Vec::with_capacity(ids.len());
    for id in ids {
        if validate_snowflake("sticker_ids", &id).is_err() {
            return Err(AppError::unknown_sticker());
        }
        if seen.insert(id.clone()) {
            ordered_ids.push(id);
        }
    }

    #[derive(FromRow)]
    struct StickerGuildRow {
        id: String,
        guild_id: String,
        name: String,
        description: String,
        tags_json: Option<String>,
        animated: bool,
        guild_discoverable: bool,
    }

    let mut qb = QueryBuilder::<MySql>::new(
        r#"
        SELECT gs.id, gs.guild_id, gs.name, gs.description, gs.tags_json, gs.animated,
               g.discoverable AS guild_discoverable
        FROM guild_stickers gs
        INNER JOIN guilds g ON g.id = gs.guild_id
        WHERE gs.id IN (
        "#,
    );
    let mut sep = qb.separated(", ");
    for id in &ordered_ids {
        sep.push_bind(id);
    }
    qb.push(")");
    let rows: Vec<StickerGuildRow> = qb.build_query_as().fetch_all(&state.db).await?;

    let mut by_id: HashMap<String, StickerGuildRow> =
        rows.into_iter().map(|r| (r.id.clone(), r)).collect();

    let mut foreign_guild_ids = Vec::new();
    for id in &ordered_ids {
        let Some(row) = by_id.get(id) else {
            return Err(AppError::unknown_sticker());
        };
        if row.guild_id != guild_id && !row.guild_discoverable {
            foreign_guild_ids.push(row.guild_id.clone());
        }
    }

    let has_external = ordered_ids
        .iter()
        .filter_map(|id| by_id.get(id))
        .any(|row| row.guild_id != guild_id);
    if has_external && !perms.contains(PermissionFlags::USE_EXTERNAL_STICKERS) {
        return Err(AppError::missing_permissions());
    }

    if !foreign_guild_ids.is_empty() {
        foreign_guild_ids.sort_unstable();
        foreign_guild_ids.dedup();
        let mut mqb =
            QueryBuilder::<MySql>::new("SELECT guild_id FROM guild_members WHERE user_id = ");
        mqb.push_bind(user_id);
        mqb.push(" AND guild_id IN (");
        let mut sep = mqb.separated(", ");
        for gid in &foreign_guild_ids {
            sep.push_bind(gid);
        }
        mqb.push(")");
        let member_guilds: Vec<String> = mqb.build_query_scalar().fetch_all(&state.db).await?;
        let member_set: HashSet<String> = member_guilds.into_iter().collect();
        for id in &ordered_ids {
            if let Some(row) = by_id.get(id)
                && row.guild_id != guild_id
                && !row.guild_discoverable
                && !member_set.contains(&row.guild_id)
            {
                return Err(AppError::unknown_sticker());
            }
        }
    }

    let mut out = Vec::with_capacity(ordered_ids.len());
    for id in &ordered_ids {
        if let Some(r) = by_id.remove(id) {
            out.push(GuildSticker {
                id: r.id,
                name: r.name,
                description: r.description,
                tags: parse_tags_json(r.tags_json.as_deref()),
                animated: r.animated,
                nsfw: false,
            });
        }
    }
    Ok(out)
}

async fn dispatch_guild_stickers_update(state: &AppState, guild_id: &str) {
    let Ok(stickers) = fetch_guild_stickers(state, guild_id).await else {
        return;
    };
    let evt = GuildStickersUpdateEvent {
        guild_id,
        stickers: &stickers,
    };
    state
        .dispatch_guild(events::GUILD_STICKERS_UPDATE, &evt, guild_id)
        .await;
}

fn sticker_audit_snapshot(sticker: &GuildSticker) -> Vec<(&'static str, Value)> {
    vec![
        ("name", Value::String(sticker.name.clone())),
        ("description", Value::String(sticker.description.clone())),
        (
            "tags",
            Value::Array(sticker.tags.iter().cloned().map(Value::String).collect()),
        ),
        ("animated", Value::Bool(sticker.animated)),
    ]
}

#[allow(clippy::too_many_arguments)]
async fn record_sticker_audit(
    state: &AppState,
    guild_id: &str,
    actor_id: &str,
    action: AuditLogActionType,
    sticker_id: &str,
    reason: Option<&str>,
    prev: Option<&GuildSticker>,
    next: Option<&GuildSticker>,
) {
    let prev_snap = prev.map(sticker_audit_snapshot);
    let next_snap = next.map(sticker_audit_snapshot);
    audit_log_service::record_best_effort(
        state,
        audit_log_service::RecordAuditLog {
            guild_id,
            actor_id,
            action,
            target_id: Some(sticker_id),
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
    fn sticker_validation_matches_fluxer_rules() {
        assert_eq!(validate_sticker_name("  Happy Cat  ").unwrap(), "Happy Cat");
        assert!(validate_sticker_name("a").is_err());
        assert!(validate_sticker_name(&"x".repeat(31)).is_err());
        assert!(validate_sticker_name("bad\nname").is_err());

        assert_eq!(validate_sticker_description(None).unwrap(), "");
        assert_eq!(validate_sticker_description(Some("  hi  ")).unwrap(), "hi");
        assert!(validate_sticker_description(Some(&"a".repeat(501))).is_err());

        assert_eq!(
            validate_sticker_tags(Some(&[
                " cat ".to_string(),
                "happy".to_string(),
                "cat".to_string()
            ]))
            .unwrap(),
            vec!["cat".to_string(), "happy".to_string()]
        );
        assert!(validate_sticker_tags(Some(&vec!["x".to_string(); 11])).is_err());
        assert!(validate_sticker_tags(Some(&["   ".to_string()])).is_err());
        assert!(validate_sticker_tags(Some(&["x".repeat(31)])).is_err());
    }
}
