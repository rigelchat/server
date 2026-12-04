use std::sync::Arc;

use serde_json::Value;
use sqlx::{MySql, QueryBuilder};

use crate::AppState;
use crate::constants::audit_log::AuditLogActionType;
use crate::constants::channel::OverwriteType;
use crate::constants::flags::PermissionFlags;
use crate::constants::gateway::events;
use crate::constants::limits::{
    MAX_COLOR_VALUE, MAX_GUILD_ROLES, MAX_ROLE_NAME_LENGTH, MAX_ROLE_UNICODE_EMOJI_LENGTH,
};
use crate::error::{AppError, ValidationCode};
use crate::models::audit_log::{AuditLogChange, AuditLogOptions};
use crate::models::gateway::events::{GuildRoleBulkEvent, GuildRoleDeleteEvent, GuildRoleEvent};
use crate::models::rest::roles::{CreateRoleRequest, UpdateRoleRequest};
use crate::models::role::{Role, RoleRow};
use crate::services::media_service::{
    self, MediaPatch, MediaStorageTarget, MediaUploadKind, strip_animation_prefix,
};
use crate::services::{audit_log_service, member_service, permission_service};
use crate::utils::snowflake::{DISCORD_SNOWFLAKE, validate_snowflake};
use crate::utils::validation::reject_control_chars;

pub async fn fetch_guild_role_ids(db: &sqlx::MySqlPool, guild_id: &str) -> Vec<String> {
    sqlx::query_scalar("SELECT id FROM roles WHERE guild_id = ?")
        .bind(guild_id)
        .fetch_all(db)
        .await
        .unwrap_or_default()
}

pub async fn fetch_guild_roles(state: &AppState, guild_id: &str) -> Result<Vec<Role>, AppError> {
    let rows = sqlx::query_as::<_, RoleRow>(&format!(
        "SELECT {} FROM roles WHERE guild_id = ? ORDER BY position DESC, CAST(id AS UNSIGNED) DESC",
        RoleRow::SELECT_COLS
    ))
    .bind(guild_id)
    .fetch_all(&state.db)
    .await?;

    Ok(rows.into_iter().map(Role::from).collect())
}

pub async fn get_guild_roles(
    state: &AppState,
    guild_id: &str,
    user_id: &str,
    can_see_thread_perms: bool,
) -> Result<Vec<Role>, AppError> {
    member_service::require_member(state, guild_id, user_id).await?;
    let mut roles = fetch_guild_roles(state, guild_id).await?;
    if !can_see_thread_perms {
        let mask = !PermissionFlags::THREAD_GATED_BITS.bits();
        for r in &mut roles {
            r.permissions &= mask;
        }
    }
    Ok(roles)
}

pub async fn highest_member_role_position<'e, E>(
    executor: E,
    guild_id: &str,
    user_id: &str,
) -> Result<u32, AppError>
where
    E: sqlx::Executor<'e, Database = MySql>,
{
    let pos: Option<u32> = sqlx::query_scalar(
        r#"
        SELECT MAX(r.position)
        FROM roles r
        INNER JOIN guild_member_roles gmr
            ON gmr.role_id = r.id AND gmr.guild_id = r.guild_id
        WHERE r.guild_id = ? AND gmr.user_id = ?
        "#,
    )
    .bind(guild_id)
    .bind(user_id)
    .fetch_one(executor)
    .await?;

    Ok(pos.unwrap_or(0))
}

pub async fn create_role(
    state: &AppState,
    guild_id: &str,
    user_id: &str,
    can_write_thread_perms: bool,
    payload: CreateRoleRequest,
    audit_reason: Option<&str>,
) -> Result<Role, AppError> {
    let actor_perms =
        permission_service::compute_guild_permissions(state, guild_id, user_id).await?;
    if !actor_perms.contains(PermissionFlags::MANAGE_ROLES) {
        return Err(AppError::missing_permissions());
    }

    let name = match payload.name {
        Some(raw) => validate_role_name(&raw)?,
        None => "new role".to_string(),
    };

    let color = payload.color.unwrap_or(0);
    if color > MAX_COLOR_VALUE {
        return Err(AppError::validation(
            "color",
            ValidationCode::ColorValueTooHigh,
            "Color value must not exceed 0xffffff.",
        ));
    }

    let hoist = payload.hoist.unwrap_or(false);
    let mentionable = payload.mentionable.unwrap_or(false);

    let icon_val = payload
        .icon
        .as_ref()
        .and_then(|o| o.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let emoji_val = payload
        .unicode_emoji
        .as_ref()
        .and_then(|o| o.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if payload.icon_source_role_id.is_some()
        && (payload.icon.is_some() || payload.unicode_emoji.is_some())
    {
        return Err(AppError::validation(
            "icon_source_role_id",
            ValidationCode::RoleIconSourceAndIconExclusive,
            "Cannot specify icon_source_role_id together with icon or unicode_emoji.",
        ));
    }
    if icon_val.is_some() && emoji_val.is_some() {
        return Err(AppError::validation(
            "icon",
            ValidationCode::RoleIconAndEmojiExclusive,
            "Role cannot have both icon and unicode_emoji.",
        ));
    }

    let mut icon_upload = None;
    if let Some(raw_icon) = icon_val {
        media_service::ensure_uploads_enabled(state.settings().media.uploads_enabled, "icon")?;
        let decoded =
            media_service::decode_and_validate_upload("icon", raw_icon, MediaUploadKind::RoleIcon)
                .await?;
        if decoded.animated {
            return Err(AppError::validation(
                "icon",
                ValidationCode::InvalidImageFormat,
                "Role icons cannot be animated.",
            ));
        }
        icon_upload = Some(decoded);
    }

    let mut unicode_emoji = validate_role_emoji_opt(emoji_val)?;
    let role_id = DISCORD_SNOWFLAKE.generate(None).to_string();
    let media_dir = &state.config.media_dir;
    let mut icon = icon_upload.as_ref().map(|d| d.storage_hash.clone());
    let mut wrote_role_icon_dir = false;

    if let Some(ref src_id) = payload.icon_source_role_id {
        validate_snowflake("icon_source_role_id", src_id).map_err(|_| AppError::unknown_role())?;
        let src: Option<(Option<String>, Option<String>)> =
            sqlx::query_as("SELECT icon, unicode_emoji FROM roles WHERE id = ? AND guild_id = ?")
                .bind(src_id)
                .bind(guild_id)
                .fetch_optional(&state.db)
                .await?;
        let Some((src_icon, src_emoji)) = src else {
            return Err(AppError::unknown_role());
        };
        if let Some(ref hash) = src_icon {
            media_service::ensure_uploads_enabled(
                state.settings().media.uploads_enabled,
                "icon_source_role_id",
            )?;
            let clean_hash = strip_animation_prefix(hash);
            media_service::clone_role_icon_file(media_dir, src_id, &role_id, clean_hash).await?;
            wrote_role_icon_dir = true;
            icon = Some(clean_hash.to_string());
        } else {
            icon = None;
        }
        unicode_emoji = src_emoji;
    } else if let Some(ref decoded) = icon_upload {
        let target = MediaStorageTarget::RoleIcon {
            role_id: &role_id,
            storage_hash: &decoded.storage_hash,
        };
        media_service::write_media_file(media_dir, &target, Arc::clone(&decoded.bytes)).await?;
        wrote_role_icon_dir = true;
    }

    let tx_res: Result<(Vec<Role>, Role), AppError> = async {
        let mut tx = state.db.begin().await?;

        let owner_id: String =
            sqlx::query_scalar("SELECT owner_id FROM guilds WHERE id = ? FOR UPDATE")
                .bind(guild_id)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(AppError::unknown_guild)?;

        let role_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM roles WHERE guild_id = ?")
            .bind(guild_id)
            .fetch_one(&mut *tx)
            .await?;
        if role_count >= MAX_GUILD_ROLES {
            return Err(AppError::max_guild_roles());
        }

        if let Some(ref src_id) = payload.icon_source_role_id {
            let src_exists: Option<(i32,)> =
                sqlx::query_as("SELECT 1 FROM roles WHERE id = ? AND guild_id = ?")
                    .bind(src_id)
                    .bind(guild_id)
                    .fetch_optional(&mut *tx)
                    .await?;
            if src_exists.is_none() {
                return Err(AppError::unknown_role());
            }
        }

        let permissions = match payload.permissions {
            Some(raw) => {
                let mut truncated = PermissionFlags::from_bits_truncate(raw).bits();
                if !can_write_thread_perms {
                    truncated &= !PermissionFlags::THREAD_GATED_BITS.bits();
                }
                if user_id != owner_id && (truncated & !actor_perms.bits()) != 0 {
                    return Err(AppError::missing_permissions());
                }
                truncated
            }
            None => {
                let everyone_perms: Option<u64> = sqlx::query_scalar(
                    "SELECT permissions FROM roles WHERE id = ? AND guild_id = ?",
                )
                .bind(guild_id)
                .bind(guild_id)
                .fetch_optional(&mut *tx)
                .await?;
                everyone_perms.unwrap_or(0)
            }
        };

        let existing_rows = sqlx::query_as::<_, RoleRow>(&format!(
            "SELECT {} FROM roles WHERE guild_id = ? AND id != ? ORDER BY position ASC, CAST(id AS UNSIGNED) ASC FOR UPDATE",
            RoleRow::SELECT_COLS
        ))
        .bind(guild_id)
        .bind(guild_id)
        .fetch_all(&mut *tx)
        .await?;

        let mut shifted_roles = Vec::new();
        for (idx, mut r) in existing_rows.into_iter().enumerate() {
            let new_pos = (idx + 2) as u32;
            if r.position != new_pos {
                sqlx::query("UPDATE roles SET position = ? WHERE id = ? AND guild_id = ?")
                    .bind(new_pos)
                    .bind(&r.id)
                    .bind(guild_id)
                    .execute(&mut *tx)
                    .await?;
                r.position = new_pos;
                shifted_roles.push(Role::from(r));
            }
        }
        shifted_roles.reverse();

        sqlx::query(
            r#"
            INSERT INTO roles (id, guild_id, position, name, color, icon, unicode_emoji, hoist, mentionable, permissions)
            VALUES (?, ?, 1, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&role_id)
        .bind(guild_id)
        .bind(&name)
        .bind(color)
        .bind(&icon)
        .bind(&unicode_emoji)
        .bind(hoist)
        .bind(mentionable)
        .bind(permissions)
        .execute(&mut *tx)
        .await?;

        let created_row = sqlx::query_as::<_, RoleRow>(&format!(
            "SELECT {} FROM roles WHERE id = ? AND guild_id = ?",
            RoleRow::SELECT_COLS
        ))
        .bind(&role_id)
        .bind(guild_id)
        .fetch_one(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok((shifted_roles, Role::from(created_row)))
    }
    .await;

    let (shifted_roles, mut role) = match tx_res {
        Ok(res) => res,
        Err(err) => {
            if wrote_role_icon_dir {
                media_service::delete_role_icon_dir(media_dir, &role_id).await;
            }
            return Err(err);
        }
    };

    if !shifted_roles.is_empty() {
        state
            .dispatch_guild(
                events::GUILD_ROLE_UPDATE_BULK,
                &GuildRoleBulkEvent {
                    guild_id,
                    roles: &shifted_roles,
                },
                guild_id,
            )
            .await;
    }

    state
        .dispatch_guild(
            events::GUILD_ROLE_CREATE,
            &GuildRoleEvent {
                guild_id,
                role: &role,
            },
            guild_id,
        )
        .await;

    let snap = role_audit_snapshot(&role);
    audit_log_service::record_best_effort(
        state,
        audit_log_service::RecordAuditLog {
            guild_id,
            actor_id: user_id,
            action: AuditLogActionType::RoleCreate,
            target_id: Some(&role.id),
            reason: audit_reason,
            options: AuditLogOptions::default(),
            changes: audit_log_service::compute_snapshot_changes(None, Some(&snap)),
        },
    )
    .await;

    if !can_write_thread_perms {
        role.permissions &= !PermissionFlags::THREAD_GATED_BITS.bits();
    }
    Ok(role)
}

pub async fn update_role(
    state: &AppState,
    guild_id: &str,
    role_id: &str,
    user_id: &str,
    can_write_thread_perms: bool,
    payload: UpdateRoleRequest,
    audit_reason: Option<&str>,
) -> Result<Role, AppError> {
    let actor_perms =
        permission_service::compute_guild_permissions(state, guild_id, user_id).await?;
    if !actor_perms.contains(PermissionFlags::MANAGE_ROLES) {
        return Err(AppError::missing_permissions());
    }

    let is_everyone = role_id == guild_id;

    let icon_non_null = payload
        .icon
        .as_ref()
        .and_then(|o| o.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let emoji_non_null = payload
        .unicode_emoji
        .as_ref()
        .and_then(|o| o.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if is_everyone {
        if icon_non_null.is_some() {
            return Err(AppError::validation(
                "icon",
                ValidationCode::CannotSetIconOnEveryoneRole,
                "Cannot set icon on the @everyone role.",
            ));
        }
        if emoji_non_null.is_some() {
            return Err(AppError::validation(
                "unicode_emoji",
                ValidationCode::CannotSetIconOnEveryoneRole,
                "Cannot set unicode_emoji on the @everyone role.",
            ));
        }
    }

    if icon_non_null.is_some() && emoji_non_null.is_some() {
        return Err(AppError::validation(
            "icon",
            ValidationCode::RoleIconAndEmojiExclusive,
            "Role cannot have both icon and unicode_emoji.",
        ));
    }

    let validated_name = if !is_everyone && let Some(raw_name) = &payload.name {
        Some(validate_role_name(raw_name)?)
    } else {
        None
    };

    if let Some(color) = payload.color
        && color > MAX_COLOR_VALUE
    {
        return Err(AppError::validation(
            "color",
            ValidationCode::ColorValueTooHigh,
            "Color value must not exceed 0xffffff.",
        ));
    }

    let validated_unicode_emoji = if let Some(val) = emoji_non_null {
        validate_role_emoji_opt(Some(val))?
    } else {
        None
    };

    media_service::ensure_patch_upload_allowed(
        state.settings().media.uploads_enabled,
        "icon",
        &payload.icon,
    )?;

    if icon_non_null.is_some() {
        let owner_id: String = sqlx::query_scalar("SELECT owner_id FROM guilds WHERE id = ?")
            .bind(guild_id)
            .fetch_optional(&state.db)
            .await?
            .ok_or_else(AppError::unknown_guild)?;
        let target_pos: u32 =
            sqlx::query_scalar("SELECT position FROM roles WHERE id = ? AND guild_id = ?")
                .bind(role_id)
                .fetch_optional(&state.db)
                .await?
                .ok_or_else(AppError::unknown_role)?;
        if user_id != owner_id {
            let highest_pos = highest_member_role_position(&state.db, guild_id, user_id).await?;
            if highest_pos <= target_pos {
                return Err(AppError::missing_permissions());
            }
        }
    }

    let icon_patch = MediaPatch::parse("icon", &payload.icon, MediaUploadKind::RoleIcon).await?;
    if let MediaPatch::Upload(ref decoded) = icon_patch
        && decoded.animated
    {
        return Err(AppError::validation(
            "icon",
            ValidationCode::InvalidImageFormat,
            "Role icons cannot be animated.",
        ));
    }

    let media_dir = &state.config.media_dir;
    let mut icon_written = false;
    if let MediaPatch::Upload(ref decoded) = icon_patch {
        let target = MediaStorageTarget::RoleIcon {
            role_id,
            storage_hash: &decoded.storage_hash,
        };
        icon_written =
            media_service::write_media_file(media_dir, &target, Arc::clone(&decoded.bytes)).await?;
    }

    let tx_res: Result<(Role, Role, bool), AppError> = async {
        let mut tx = state.db.begin().await?;

        let owner_id: String = sqlx::query_scalar("SELECT owner_id FROM guilds WHERE id = ?")
            .bind(guild_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(AppError::unknown_guild)?;

        let current = sqlx::query_as::<_, RoleRow>(&format!(
            "SELECT {} FROM roles WHERE id = ? AND guild_id = ? FOR UPDATE",
            RoleRow::SELECT_COLS
        ))
        .bind(role_id)
        .bind(guild_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(AppError::unknown_role)?;

        if user_id != owner_id {
            let highest_pos = highest_member_role_position(&mut *tx, guild_id, user_id).await?;
            if highest_pos <= current.position {
                return Err(AppError::missing_permissions());
            }
        }

        let mut query = QueryBuilder::<MySql>::new("UPDATE roles SET ");
        let mut sep = query.separated(", ");
        let mut has_updates = false;
        let mut needs_member_list_refresh = false;

        if let Some(ref name) = validated_name {
            sep.push("name = ");
            sep.push_bind_unseparated(name.as_str());
            has_updates = true;
        }

        if let Some(color) = payload.color {
            sep.push("color = ");
            sep.push_bind_unseparated(color);
            has_updates = true;
        }

        if let Some(raw_perms) = payload.permissions {
            let truncated = PermissionFlags::from_bits_truncate(raw_perms).bits();
            let new_perms = if can_write_thread_perms {
                truncated
            } else {
                let preserved = current.permissions & PermissionFlags::THREAD_GATED_BITS.bits();
                (truncated & !PermissionFlags::THREAD_GATED_BITS.bits()) | preserved
            };
            let added = new_perms & !current.permissions;
            if user_id != owner_id && (added & !actor_perms.bits()) != 0 {
                return Err(AppError::missing_permissions());
            }
            if new_perms != current.permissions {
                needs_member_list_refresh = true;
            }
            sep.push("permissions = ");
            sep.push_bind_unseparated(new_perms);
            has_updates = true;
        }

        if !is_everyone && let Some(hoist) = payload.hoist {
            if hoist != current.hoist {
                needs_member_list_refresh = true;
            }
            sep.push("hoist = ");
            sep.push_bind_unseparated(hoist);
            has_updates = true;
        }

        if !is_everyone && let Some(hoist_pos) = payload.hoist_position {
            if hoist_pos != current.hoist_position {
                needs_member_list_refresh = true;
            }
            sep.push("hoist_position = ");
            sep.push_bind_unseparated(hoist_pos);
            has_updates = true;
        }

        if !is_everyone && let Some(mentionable) = payload.mentionable {
            sep.push("mentionable = ");
            sep.push_bind_unseparated(mentionable);
            has_updates = true;
        }

        if let MediaPatch::Upload(ref decoded) = icon_patch {
            sep.push("icon = ");
            sep.push_bind_unseparated(Some(decoded.storage_hash.as_str()));
            sep.push("unicode_emoji = ");
            sep.push_bind_unseparated(Option::<String>::None);
            has_updates = true;
        } else if let Some(ref emoji) = validated_unicode_emoji {
            sep.push("unicode_emoji = ");
            sep.push_bind_unseparated(Some(emoji.as_str()));
            sep.push("icon = ");
            sep.push_bind_unseparated(Option::<String>::None);
            has_updates = true;
        } else {
            if matches!(icon_patch, MediaPatch::Clear) {
                sep.push("icon = ");
                sep.push_bind_unseparated(Option::<String>::None);
                has_updates = true;
            }
            if payload.unicode_emoji.is_some() {
                sep.push("unicode_emoji = ");
                sep.push_bind_unseparated(Option::<String>::None);
                has_updates = true;
            }
        }

        let prev_role = Role::from(current);

        if !has_updates {
            tx.commit().await?;
            return Ok((prev_role.clone(), prev_role, false));
        }

        query.push(" WHERE id = ");
        query.push_bind(role_id);
        query.push(" AND guild_id = ");
        query.push_bind(guild_id);
        query.build().execute(&mut *tx).await?;

        let updated_row = sqlx::query_as::<_, RoleRow>(&format!(
            "SELECT {} FROM roles WHERE id = ? AND guild_id = ?",
            RoleRow::SELECT_COLS
        ))
        .bind(role_id)
        .bind(guild_id)
        .fetch_one(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok((
            prev_role,
            Role::from(updated_row),
            needs_member_list_refresh,
        ))
    }
    .await;

    let (prev_role, mut updated, needs_member_list_refresh) = match tx_res {
        Ok(res) => res,
        Err(err) => {
            if icon_written && let MediaPatch::Upload(ref decoded) = icon_patch {
                media_service::remove_file_best_effort(
                    media_dir,
                    &MediaStorageTarget::RoleIcon {
                        role_id,
                        storage_hash: &decoded.storage_hash,
                    },
                )
                .await;
            }
            return Err(err);
        }
    };

    if prev_role.icon != updated.icon {
        let old_target = prev_role
            .icon
            .as_deref()
            .map(strip_animation_prefix)
            .map(|h| MediaStorageTarget::RoleIcon {
                role_id,
                storage_hash: h,
            });
        media_service::delete_asset_file_if_replaced(
            media_dir,
            old_target,
            prev_role.icon.as_deref(),
            updated.icon.as_deref(),
        )
        .await;
    }

    if prev_role.name == updated.name
        && prev_role.color == updated.color
        && prev_role.permissions == updated.permissions
        && prev_role.hoist == updated.hoist
        && prev_role.hoist_position == updated.hoist_position
        && prev_role.mentionable == updated.mentionable
        && prev_role.icon == updated.icon
        && prev_role.unicode_emoji == updated.unicode_emoji
    {
        if !can_write_thread_perms {
            updated.permissions &= !PermissionFlags::THREAD_GATED_BITS.bits();
        }
        return Ok(updated);
    }
    state
        .dispatch_guild(
            events::GUILD_ROLE_UPDATE,
            &GuildRoleEvent {
                guild_id,
                role: &updated,
            },
            guild_id,
        )
        .await;

    let prev_snap = role_audit_snapshot(&prev_role);
    let next_snap = role_audit_snapshot(&updated);
    let mut changes =
        audit_log_service::compute_snapshot_changes(Some(&prev_snap), Some(&next_snap));
    if prev_role.permissions != updated.permissions {
        changes.push(AuditLogChange {
            key: "permissions_diff".to_string(),
            old_value: None,
            new_value: Some(audit_log_service::compute_permissions_diff(
                prev_role.permissions,
                updated.permissions,
            )),
        });
    }
    audit_log_service::record_best_effort(
        state,
        audit_log_service::RecordAuditLog {
            guild_id,
            actor_id: user_id,
            action: AuditLogActionType::RoleUpdate,
            target_id: Some(role_id),
            reason: audit_reason,
            options: AuditLogOptions {
                role_name: Some(updated.name.clone()),
                ..Default::default()
            },
            changes,
        },
    )
    .await;

    if needs_member_list_refresh {
        crate::gateway::handlers::lazy_request::refresh_guild_member_lists(state, guild_id).await;
    }

    if !can_write_thread_perms {
        updated.permissions &= !PermissionFlags::THREAD_GATED_BITS.bits();
    }
    Ok(updated)
}

pub async fn delete_role(
    state: &AppState,
    guild_id: &str,
    role_id: &str,
    user_id: &str,
    audit_reason: Option<&str>,
) -> Result<(), AppError> {
    let actor_perms =
        permission_service::compute_guild_permissions(state, guild_id, user_id).await?;
    if !actor_perms.contains(PermissionFlags::MANAGE_ROLES) {
        return Err(AppError::missing_permissions());
    }

    if role_id == guild_id {
        return Err(AppError::missing_permissions_with(
            "Cannot delete the @everyone role.",
        ));
    }

    let mut tx = state.db.begin().await?;

    let owner_id: String =
        sqlx::query_scalar("SELECT owner_id FROM guilds WHERE id = ? FOR UPDATE")
            .bind(guild_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(AppError::unknown_guild)?;

    let target_row: Option<RoleRow> = sqlx::query_as(&format!(
        "SELECT {} FROM roles WHERE id = ? AND guild_id = ? FOR UPDATE",
        RoleRow::SELECT_COLS
    ))
    .bind(role_id)
    .bind(guild_id)
    .fetch_optional(&mut *tx)
    .await?;

    let Some(target_row) = target_row else {
        return Err(AppError::unknown_role());
    };
    let target_pos = target_row.position;
    let deleted_role = Role::from(target_row);

    if user_id != owner_id {
        let highest_pos = highest_member_role_position(&mut *tx, guild_id, user_id).await?;
        if highest_pos <= target_pos {
            return Err(AppError::missing_permissions());
        }
    }

    sqlx::query(
        r#"
        DELETE o FROM channel_permission_overwrites o
        INNER JOIN channels c ON c.id = o.channel_id
        WHERE c.guild_id = ? AND o.type = ? AND o.target_id = ?
        "#,
    )
    .bind(guild_id)
    .bind(OverwriteType::Role as u32)
    .bind(role_id)
    .execute(&mut *tx)
    .await?;

    sqlx::query("DELETE FROM roles WHERE id = ? AND guild_id = ?")
        .bind(role_id)
        .bind(guild_id)
        .execute(&mut *tx)
        .await?;

    let remaining_rows = sqlx::query_as::<_, RoleRow>(&format!(
        "SELECT {} FROM roles WHERE guild_id = ? AND id != ? ORDER BY position ASC, CAST(id AS UNSIGNED) ASC FOR UPDATE",
        RoleRow::SELECT_COLS
    ))
    .bind(guild_id)
    .bind(guild_id)
    .fetch_all(&mut *tx)
    .await?;

    let mut shifted_roles = Vec::new();
    let mut pos_updates: Vec<(String, u32)> = Vec::new();
    for (idx, mut r) in remaining_rows.into_iter().enumerate() {
        let new_pos = (idx + 1) as u32;
        if r.position != new_pos {
            pos_updates.push((r.id.clone(), new_pos));
            r.position = new_pos;
            shifted_roles.push(Role::from(r));
        }
    }
    if !pos_updates.is_empty() {
        let mut qb = QueryBuilder::<MySql>::new("UPDATE roles SET position = CASE id ");
        for (id, new_pos) in &pos_updates {
            qb.push("WHEN ")
                .push_bind(id)
                .push(" THEN ")
                .push_bind(*new_pos)
                .push(" ");
        }
        qb.push("END WHERE guild_id = ")
            .push_bind(guild_id)
            .push(" AND id IN (");
        let mut sep = qb.separated(", ");
        for (id, _) in &pos_updates {
            sep.push_bind(id);
        }
        qb.push(")");
        qb.build().execute(&mut *tx).await?;
    }
    shifted_roles.reverse();

    tx.commit().await?;

    media_service::delete_role_icon_dir(&state.config.media_dir, role_id).await;

    state
        .dispatch_guild(
            events::GUILD_ROLE_DELETE,
            &GuildRoleDeleteEvent { guild_id, role_id },
            guild_id,
        )
        .await;

    if !shifted_roles.is_empty() {
        state
            .dispatch_guild(
                events::GUILD_ROLE_UPDATE_BULK,
                &GuildRoleBulkEvent {
                    guild_id,
                    roles: &shifted_roles,
                },
                guild_id,
            )
            .await;
    }

    crate::gateway::handlers::lazy_request::refresh_guild_member_lists(state, guild_id).await;

    let deleted_snap = role_audit_snapshot(&deleted_role);
    audit_log_service::record_best_effort(
        state,
        audit_log_service::RecordAuditLog {
            guild_id,
            actor_id: user_id,
            action: AuditLogActionType::RoleDelete,
            target_id: Some(role_id),
            reason: audit_reason,
            options: AuditLogOptions::default(),
            changes: audit_log_service::compute_snapshot_changes(Some(&deleted_snap), None),
        },
    )
    .await;

    Ok(())
}

pub(crate) fn role_audit_snapshot(role: &Role) -> Vec<(&'static str, Value)> {
    let opt_str = |v: &Option<String>| {
        v.as_deref()
            .map_or(Value::Null, |s| Value::String(s.to_string()))
    };
    vec![
        ("role_id", Value::String(role.id.clone())),
        ("name", Value::String(role.name.clone())),
        ("permissions", Value::String(role.permissions.to_string())),
        ("position", Value::from(role.position)),
        (
            "hoist_position",
            role.hoist_position.map_or(Value::Null, Value::from),
        ),
        ("color", Value::from(role.color)),
        ("icon_hash", opt_str(&role.icon)),
        ("unicode_emoji", opt_str(&role.unicode_emoji)),
        ("hoist", Value::Bool(role.hoist)),
        ("mentionable", Value::Bool(role.mentionable)),
    ]
}

fn validate_role_name(raw: &str) -> Result<String, AppError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_ROLE_NAME_LENGTH {
        return Err(AppError::validation(
            "name",
            ValidationCode::StringLengthInvalid,
            "Role name must be between 1 and 100 characters.",
        ));
    }
    reject_control_chars("name", trimmed)?;
    Ok(trimmed.to_string())
}

fn validate_role_emoji_opt(raw: Option<&str>) -> Result<Option<String>, AppError> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if trimmed.len() > MAX_ROLE_UNICODE_EMOJI_LENGTH || trimmed.chars().any(char::is_control) {
        return Err(AppError::validation(
            "unicode_emoji",
            ValidationCode::StringLengthInvalid,
            "Invalid unicode_emoji.",
        ));
    }
    Ok(Some(trimmed.to_string()))
}
