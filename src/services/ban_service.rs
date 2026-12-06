use chrono::Utc;
use serde_json::Value;

use crate::AppState;
use crate::constants::audit_log::AuditLogActionType;
use crate::constants::flags::PermissionFlags;
use crate::constants::gateway::events;
use crate::constants::limits::{
    MAX_AUDIT_LOG_REASON_LENGTH, MAX_BAN_DELETE_MESSAGE_DAYS, MAX_BAN_DELETE_MESSAGE_SECONDS,
    MAX_BAN_DURATION_SECONDS, MIN_BAN_DURATION_SECONDS,
};
use crate::error::{AppError, ValidationCode};
use crate::models::audit_log::AuditLogOptions;
use crate::models::ban::{GuildBanResponse, GuildBanRow};
use crate::models::gateway::events::{GuildBanEvent, GuildMemberRemoveUser};
use crate::models::rest::bans::CreateGuildBanRequest;
use crate::models::serde_helpers::millis_to_iso;
use crate::services::{
    audit_log_service, member_service, message_service, permission_service, role,
};
use crate::utils::snowflake::{DISCORD_SNOWFLAKE, validate_snowflake};

#[derive(sqlx::FromRow)]
pub(crate) struct BanRemovalRow {
    pub id: String,
    pub moderator_id: String,
    pub banned_at: u64,
    pub expires_at: Option<u64>,
    pub reason: Option<String>,
}

impl BanRemovalRow {
    pub const SELECT_COLS: &'static str = "id, moderator_id, banned_at, expires_at, reason";
}

pub(crate) fn ban_audit_snapshot(
    user_id: &str,
    moderator_id: &str,
    banned_at: u64,
    expires_at: Option<u64>,
    reason: Option<&str>,
) -> Vec<(&'static str, Value)> {
    vec![
        ("user_id", Value::String(user_id.to_string())),
        ("moderator_id", Value::String(moderator_id.to_string())),
        ("banned_at", Value::String(millis_to_iso(banned_at))),
        (
            "expires_at",
            expires_at.map_or(Value::Null, |ts| Value::String(millis_to_iso(ts))),
        ),
        (
            "reason",
            reason.map_or(Value::Null, |r| Value::String(r.to_string())),
        ),
    ]
}

const SECONDS_PER_DAY: u64 = 86_400;

fn resolve_delete_message_seconds(
    delete_message_seconds: Option<i64>,
    delete_message_days: Option<i64>,
) -> Result<u64, AppError> {
    if let Some(secs) = delete_message_seconds {
        if !(0..=MAX_BAN_DELETE_MESSAGE_SECONDS as i64).contains(&secs) {
            return Err(AppError::validation(
                "delete_message_seconds",
                ValidationCode::ValueMustBeIntegerInRange,
                "delete_message_seconds must be between 0 and 604800.",
            ));
        }
        return Ok(secs as u64);
    }

    if let Some(days) = delete_message_days {
        if !(0..=MAX_BAN_DELETE_MESSAGE_DAYS as i64).contains(&days) {
            return Err(AppError::validation(
                "delete_message_days",
                ValidationCode::ValueMustBeIntegerInRange,
                "delete_message_days must be between 0 and 7.",
            ));
        }
        return Ok((days as u64) * SECONDS_PER_DAY);
    }

    Ok(0)
}

fn resolve_ban_expires_at(
    ban_duration_seconds: Option<i64>,
    now_ms: u64,
) -> Result<Option<u64>, AppError> {
    let Some(dur) = ban_duration_seconds else {
        return Ok(None);
    };
    if dur == 0 {
        return Ok(None);
    }
    if !(MIN_BAN_DURATION_SECONDS as i64..=MAX_BAN_DURATION_SECONDS as i64).contains(&dur) {
        return Err(AppError::validation(
            "ban_duration_seconds",
            ValidationCode::ValueMustBeIntegerInRange,
            "ban_duration_seconds must be 0 (permanent) or between 60 and 63072000 seconds.",
        ));
    }
    Ok(Some(
        now_ms.saturating_add((dur as u64).saturating_mul(1000)),
    ))
}

fn normalize_ban_reason(
    body_reason: Option<Option<String>>,
    audit_reason: Option<&str>,
) -> Result<(Option<String>, Option<String>), AppError> {
    let normalized_body = match body_reason.flatten() {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                None
            } else if trimmed.chars().count() > MAX_AUDIT_LOG_REASON_LENGTH {
                return Err(AppError::validation(
                    "reason",
                    ValidationCode::StringLengthInvalid,
                    "Ban reason must not exceed 512 characters.",
                ));
            } else if trimmed
                .chars()
                .any(|c| c.is_control() && c != '\n' && c != '\r' && c != '\t')
            {
                return Err(AppError::validation(
                    "reason",
                    ValidationCode::InvalidFormat,
                    "reason cannot contain control characters.",
                ));
            } else {
                Some(trimmed.to_string())
            }
        }
        None => None,
    };

    let audit_owned = audit_reason.map(str::to_string);
    let stored_reason = normalized_body.or_else(|| audit_owned.clone());
    let effective_audit = audit_owned.or_else(|| stored_reason.clone());
    Ok((stored_reason, effective_audit))
}

async fn require_ban_permission(
    state: &AppState,
    guild_id: &str,
    actor_id: &str,
) -> Result<(), AppError> {
    validate_snowflake("guild_id", guild_id)?;
    let perms = permission_service::compute_guild_permissions(state, guild_id, actor_id).await?;
    if !perms.contains(PermissionFlags::BAN_MEMBERS) {
        return Err(AppError::missing_permissions());
    }
    Ok(())
}

pub async fn list_bans(
    state: &AppState,
    guild_id: &str,
    actor_id: &str,
) -> Result<Vec<GuildBanResponse>, AppError> {
    require_ban_permission(state, guild_id, actor_id).await?;

    let now_ms = Utc::now().timestamp_millis().max(0) as u64;
    sqlx::query(
        "DELETE FROM guild_bans WHERE guild_id = ? AND expires_at IS NOT NULL AND expires_at <= ?",
    )
    .bind(guild_id)
    .bind(now_ms)
    .execute(&state.db)
    .await?;

    let rows = sqlx::query_as::<_, GuildBanRow>(&format!(
        "{} WHERE gb.guild_id = ? AND (gb.expires_at IS NULL OR gb.expires_at > ?) ORDER BY gb.banned_at DESC",
        GuildBanRow::SELECT_FROM
    ))
    .bind(guild_id)
    .bind(now_ms)
    .fetch_all(&state.db)
    .await?;

    let settings = state.settings();
    Ok(rows
        .into_iter()
        .map(|row| row.into_response_with_settings(&settings))
        .collect())
}

pub async fn get_ban(
    state: &AppState,
    guild_id: &str,
    actor_id: &str,
    target_user_id: &str,
) -> Result<GuildBanResponse, AppError> {
    require_ban_permission(state, guild_id, actor_id).await?;
    if validate_snowflake("user_id", target_user_id).is_err() {
        return Err(AppError::unknown_ban());
    }

    let row = sqlx::query_as::<_, GuildBanRow>(&format!(
        "{} WHERE gb.guild_id = ? AND gb.user_id = ? LIMIT 1",
        GuildBanRow::SELECT_FROM
    ))
    .bind(guild_id)
    .bind(target_user_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(AppError::unknown_ban)?;

    let now_ms = Utc::now().timestamp_millis().max(0) as u64;
    if row.expires_at.is_some_and(|exp| exp <= now_ms) {
        sqlx::query("DELETE FROM guild_bans WHERE guild_id = ? AND user_id = ?")
            .bind(guild_id)
            .bind(target_user_id)
            .execute(&state.db)
            .await?;
        return Err(AppError::unknown_ban());
    }

    let settings = state.settings();
    Ok(row.into_response_with_settings(&settings))
}

pub async fn ban_member(
    state: &AppState,
    guild_id: &str,
    actor_id: &str,
    target_user_id: &str,
    payload: CreateGuildBanRequest,
    audit_reason: Option<&str>,
) -> Result<(), AppError> {
    require_ban_permission(state, guild_id, actor_id).await?;

    if target_user_id == actor_id {
        return Err(AppError::unknown_member());
    }
    if validate_snowflake("user_id", target_user_id).is_err() {
        return Err(AppError::unknown_user());
    }

    let delete_seconds = resolve_delete_message_seconds(
        payload.delete_message_seconds,
        payload.delete_message_days,
    )?;
    let now_ms = Utc::now().timestamp_millis().max(0) as u64;
    let expires_at = resolve_ban_expires_at(payload.ban_duration_seconds, now_ms)?;
    let (stored_reason, effective_audit_reason) =
        normalize_ban_reason(payload.reason, audit_reason)?;

    let mut tx = state.db.begin().await?;

    let owner_id: String = sqlx::query_scalar("SELECT owner_id FROM guilds WHERE id = ?")
        .bind(guild_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(AppError::unknown_guild)?;

    // Lock target user row in deterministic (guild -> user) order to serialize against concurrent joins.
    let user_exists: Option<(i32,)> =
        sqlx::query_as("SELECT 1 FROM users WHERE id = ? AND deleted = FALSE LIMIT 1 FOR UPDATE")
            .bind(target_user_id)
            .fetch_optional(&mut *tx)
            .await?;
    if user_exists.is_none() {
        return Err(AppError::unknown_user());
    }

    if target_user_id == owner_id {
        return Err(AppError::missing_permissions());
    }

    let is_target_member: Option<(i32,)> =
        sqlx::query_as("SELECT 1 FROM guild_members WHERE guild_id = ? AND user_id = ? FOR UPDATE")
            .bind(guild_id)
            .bind(target_user_id)
            .fetch_optional(&mut *tx)
            .await?;

    if is_target_member.is_some() && actor_id != owner_id {
        let actor_highest =
            role::highest_member_role_position(&mut *tx, guild_id, actor_id).await?;
        let target_highest =
            role::highest_member_role_position(&mut *tx, guild_id, target_user_id).await?;
        if actor_highest <= target_highest {
            return Err(AppError::missing_permissions());
        }
    }

    let previous_ban = sqlx::query_as::<_, (String, u64, Option<u64>, Option<String>)>(
        "SELECT moderator_id, banned_at, expires_at, reason FROM guild_bans WHERE guild_id = ? AND user_id = ? FOR UPDATE",
    )
    .bind(guild_id)
    .bind(target_user_id)
    .fetch_optional(&mut *tx)
    .await?
    .filter(|(_, _, exp, _)| !exp.is_some_and(|e| e <= now_ms));

    let ban_id = DISCORD_SNOWFLAKE.generate(None).to_string();
    sqlx::query(
        r#"
        INSERT INTO guild_bans (id, banned_at, guild_id, user_id, moderator_id, expires_at, reason)
        VALUES (?, ?, ?, ?, ?, ?, ?)
        ON DUPLICATE KEY UPDATE
            banned_at = VALUES(banned_at),
            moderator_id = VALUES(moderator_id),
            expires_at = VALUES(expires_at),
            reason = VALUES(reason)
        "#,
    )
    .bind(&ban_id)
    .bind(now_ms)
    .bind(guild_id)
    .bind(target_user_id)
    .bind(actor_id)
    .bind(expires_at)
    .bind(&stored_reason)
    .execute(&mut *tx)
    .await?;

    let (was_member, removed_threads) = if is_target_member.is_some() {
        member_service::remove_member_tx(&mut tx, guild_id, target_user_id).await?
    } else {
        (false, Vec::new())
    };

    tx.commit().await?;

    if was_member {
        member_service::after_member_removed(state, guild_id, target_user_id, removed_threads)
            .await;
    }

    permission_service::dispatch_guild_with_permission(
        state,
        guild_id,
        PermissionFlags::BAN_MEMBERS,
        false,
        events::GUILD_BAN_ADD,
        &GuildBanEvent {
            guild_id,
            user: GuildMemberRemoveUser { id: target_user_id },
        },
    )
    .await;

    let prev_snap = previous_ban.as_ref().map(|(mod_id, bat, exp, r)| {
        ban_audit_snapshot(target_user_id, mod_id, *bat, *exp, r.as_deref())
    });
    let next_snap = ban_audit_snapshot(
        target_user_id,
        actor_id,
        now_ms,
        expires_at,
        stored_reason.as_deref(),
    );
    audit_log_service::record_best_effort(
        state,
        audit_log_service::RecordAuditLog {
            guild_id,
            actor_id,
            action: AuditLogActionType::MemberBanAdd,
            target_id: Some(target_user_id),
            reason: effective_audit_reason.as_deref(),
            options: AuditLogOptions {
                delete_message_seconds: (delete_seconds > 0).then_some(delete_seconds),
                ..Default::default()
            },
            changes: audit_log_service::compute_snapshot_changes(
                prev_snap.as_deref(),
                Some(&next_snap),
            ),
        },
    )
    .await;

    if delete_seconds > 0 {
        let cutoff_ms = now_ms.saturating_sub(delete_seconds.saturating_mul(1000));
        if let Err(err) =
            message_service::purge_user_guild_messages(state, guild_id, target_user_id, cutoff_ms)
                .await
        {
            tracing::error!(
                error = %err,
                guild_id = %guild_id,
                user_id = %target_user_id,
                "Failed to purge banned user's messages"
            );
        }
    }

    Ok(())
}

pub async fn unban_member(
    state: &AppState,
    guild_id: &str,
    actor_id: &str,
    target_user_id: &str,
    audit_reason: Option<&str>,
) -> Result<(), AppError> {
    require_ban_permission(state, guild_id, actor_id).await?;

    let not_banned_err = || {
        AppError::validation(
            "user_id",
            ValidationCode::UserIsNotBanned,
            "This user isn't banned.",
        )
    };

    if validate_snowflake("user_id", target_user_id).is_err() {
        return Err(not_banned_err());
    }

    let now_ms = Utc::now().timestamp_millis().max(0) as u64;
    let mut tx = state.db.begin().await?;

    let existing = sqlx::query_as::<_, BanRemovalRow>(&format!(
        "SELECT {} FROM guild_bans WHERE guild_id = ? AND user_id = ? FOR UPDATE",
        BanRemovalRow::SELECT_COLS
    ))
    .bind(guild_id)
    .bind(target_user_id)
    .fetch_optional(&mut *tx)
    .await?;

    let Some(BanRemovalRow {
        id: ban_id,
        moderator_id,
        banned_at,
        expires_at,
        reason: old_reason,
    }) = existing
    else {
        return Err(not_banned_err());
    };

    sqlx::query("DELETE FROM guild_bans WHERE id = ?")
        .bind(&ban_id)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;

    if expires_at.is_some_and(|exp| exp <= now_ms) {
        return Err(not_banned_err());
    }

    let prev_snap = ban_audit_snapshot(
        target_user_id,
        &moderator_id,
        banned_at,
        expires_at,
        old_reason.as_deref(),
    );
    audit_log_service::record_best_effort(
        state,
        audit_log_service::RecordAuditLog {
            guild_id,
            actor_id,
            action: AuditLogActionType::MemberBanRemove,
            target_id: Some(target_user_id),
            reason: audit_reason,
            options: AuditLogOptions::default(),
            changes: audit_log_service::compute_snapshot_changes(Some(&prev_snap), None),
        },
    )
    .await;

    permission_service::dispatch_guild_with_permission(
        state,
        guild_id,
        PermissionFlags::BAN_MEMBERS,
        false,
        events::GUILD_BAN_REMOVE,
        &GuildBanEvent {
            guild_id,
            user: GuildMemberRemoveUser { id: target_user_id },
        },
    )
    .await;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_delete_message_seconds_precedence_and_bounds() {
        assert_eq!(resolve_delete_message_seconds(None, None).unwrap(), 0);
        assert_eq!(
            resolve_delete_message_seconds(Some(3600), Some(7)).unwrap(),
            3600
        );
        assert_eq!(
            resolve_delete_message_seconds(None, Some(2)).unwrap(),
            172_800
        );
        assert_eq!(
            resolve_delete_message_seconds(Some(604_800), None).unwrap(),
            604_800
        );
        assert!(resolve_delete_message_seconds(Some(-1), None).is_err());
        assert!(resolve_delete_message_seconds(Some(604_801), None).is_err());
        assert!(resolve_delete_message_seconds(None, Some(-1)).is_err());
        assert!(resolve_delete_message_seconds(None, Some(8)).is_err());
    }

    #[test]
    fn resolves_temp_ban_duration_bounds() {
        let now = 1_700_000_000_000u64;
        assert_eq!(resolve_ban_expires_at(None, now).unwrap(), None);
        assert_eq!(resolve_ban_expires_at(Some(0), now).unwrap(), None);
        assert_eq!(
            resolve_ban_expires_at(Some(60), now).unwrap(),
            Some(now + 60_000)
        );
        assert_eq!(
            resolve_ban_expires_at(Some(MAX_BAN_DURATION_SECONDS as i64), now).unwrap(),
            Some(now + MAX_BAN_DURATION_SECONDS * 1000)
        );
        assert!(resolve_ban_expires_at(Some(59), now).is_err());
        assert!(resolve_ban_expires_at(Some(-10), now).is_err());
        assert!(resolve_ban_expires_at(Some(MAX_BAN_DURATION_SECONDS as i64 + 1), now).is_err());
    }

    #[test]
    fn normalizes_ban_reason_with_audit_header_fallback() {
        assert_eq!(
            normalize_ban_reason(None, Some("From header")).unwrap(),
            (
                Some("From header".to_string()),
                Some("From header".to_string())
            )
        );
        assert_eq!(
            normalize_ban_reason(Some(Some("  From body  ".to_string())), Some("From header"))
                .unwrap(),
            (
                Some("From body".to_string()),
                Some("From header".to_string())
            )
        );
        assert_eq!(
            normalize_ban_reason(Some(Some("   ".to_string())), Some("From header")).unwrap(),
            (
                Some("From header".to_string()),
                Some("From header".to_string())
            )
        );
        assert!(normalize_ban_reason(Some(Some("x".repeat(513))), None).is_err());
        assert!(normalize_ban_reason(Some(Some("bad\0reason".to_string())), None).is_err());
    }
}
