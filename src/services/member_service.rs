use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{MySql, MySqlConnection, QueryBuilder, Transaction};

use crate::AppState;
use crate::constants::audit_log::{AuditLogActionType, JoinSourceType};
use crate::constants::flags::PermissionFlags;
use crate::constants::gateway::events;
use crate::constants::limits::{
    DEFAULT_MEMBERS_PAGE_LIMIT, MAX_AUDIT_LOG_REASON_LENGTH, MAX_GUILD_ROLES, MAX_GUILDS_PER_USER,
    MAX_MEMBERS_PAGE_LIMIT, MAX_NICK_LENGTH, MAX_TIMEOUT_DURATION_MS,
};
use crate::error::{AppError, ValidationCode};
use crate::models::audit_log::AuditLogOptions;
use crate::models::gateway::events::{
    GuildDeleteEvent, GuildMemberAddEvent, GuildMemberRemoveEvent, GuildMemberRemoveUser,
    GuildMemberUpdateEvent, ThreadMembersUpdateEvent,
};
use crate::models::guild_member::{GuildMemberResponse, GuildMemberUserRow, is_timeout_active};
use crate::models::rest::guilds::{UpdateCurrentMemberRequest, UpdateGuildMemberRequest};
use crate::models::serde_helpers::{TimestampInput, millis_to_iso};
use crate::services::{
    audit_log_service, entitlement_service, guild, permission_service, queries, role,
};
use crate::utils::snowflake::validate_snowflake;

pub async fn is_member_conn(
    conn: &mut MySqlConnection,
    guild_id: &str,
    user_id: &str,
) -> Result<bool, AppError> {
    let exists: Option<(i32,)> =
        sqlx::query_as("SELECT 1 FROM guild_members WHERE guild_id = ? AND user_id = ? LIMIT 1")
            .bind(guild_id)
            .bind(user_id)
            .fetch_optional(&mut *conn)
            .await?;

    Ok(exists.is_some())
}

pub async fn is_member(state: &AppState, guild_id: &str, user_id: &str) -> Result<bool, AppError> {
    let mut conn = state.db.acquire().await?;
    is_member_conn(&mut conn, guild_id, user_id).await
}

pub async fn require_member(
    state: &AppState,
    guild_id: &str,
    user_id: &str,
) -> Result<(), AppError> {
    if !is_member(state, guild_id, user_id).await? {
        let guild_exists: Option<(i32,)> =
            sqlx::query_as("SELECT 1 FROM guilds WHERE id = ? LIMIT 1")
                .bind(guild_id)
                .fetch_optional(&state.db)
                .await?;
        if guild_exists.is_none() {
            return Err(AppError::unknown_guild());
        }
        return Err(AppError::missing_permissions());
    }
    Ok(())
}

#[derive(Debug, Clone, Copy)]
pub struct JoinSource<'a> {
    pub kind: JoinSourceType,
    pub invite_code: Option<&'a str>,
    pub inviter_id: Option<&'a str>,
}

pub async fn insert_member_tx(
    conn: &mut sqlx::MySqlConnection,
    user_id: &str,
    guild_id: &str,
    premium_everyone: bool,
) -> Result<bool, AppError> {
    insert_member_tx_with_source(conn, user_id, guild_id, None, premium_everyone).await
}

pub async fn insert_member_tx_with_source(
    conn: &mut sqlx::MySqlConnection,
    user_id: &str,
    guild_id: &str,
    source: Option<JoinSource<'_>>,
    premium_everyone: bool,
) -> Result<bool, AppError> {
    let guild_exists: Option<(String,)> = sqlx::query_as("SELECT id FROM guilds WHERE id = ?")
        .bind(guild_id)
        .fetch_optional(&mut *conn)
        .await?;

    if guild_exists.is_none() {
        return Err(AppError::unknown_guild());
    }

    // Lock target user row to serialize against concurrent bans and enforce max guilds limit.
    let user_row: Option<(bool, u32)> =
        sqlx::query_as("SELECT bot, premium_flags FROM users WHERE id = ? FOR UPDATE")
            .bind(user_id)
            .fetch_optional(&mut *conn)
            .await?;
    let Some((user_bot, user_premium_flags)) = user_row else {
        return Err(AppError::unknown_user());
    };

    let banned: Option<(String, Option<u64>)> = sqlx::query_as(
        "SELECT id, expires_at FROM guild_bans WHERE guild_id = ? AND user_id = ? ORDER BY (expires_at IS NULL) DESC, expires_at DESC LIMIT 1",
    )
    .bind(guild_id)
    .bind(user_id)
    .fetch_optional(&mut *conn)
    .await?;

    if let Some((_, expires_at)) = banned {
        let now_ms = chrono::Utc::now().timestamp_millis().max(0) as u64;
        if expires_at.is_some_and(|exp| exp <= now_ms) {
            sqlx::query(
                "DELETE FROM guild_bans WHERE guild_id = ? AND user_id = ? AND expires_at IS NOT NULL AND expires_at <= ?",
            )
            .bind(guild_id)
            .bind(user_id)
            .bind(now_ms)
            .execute(&mut *conn)
            .await?;
        } else {
            return Err(AppError::banned_from_guild());
        }
    }

    let already_member: Option<(i32,)> =
        sqlx::query_as("SELECT 1 FROM guild_members WHERE guild_id = ? AND user_id = ? LIMIT 1")
            .bind(guild_id)
            .bind(user_id)
            .fetch_optional(&mut *conn)
            .await?;

    if already_member.is_some() {
        return Ok(false);
    }

    let max_guilds =
        if entitlement_service::has_user_premium(premium_everyone, user_bot, user_premium_flags) {
            crate::constants::limits::MAX_GUILDS_PREMIUM
        } else {
            MAX_GUILDS_PER_USER
        };
    let joined_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM guild_members WHERE user_id = ?")
            .bind(user_id)
            .fetch_one(&mut *conn)
            .await?;
    if joined_count >= max_guilds {
        return Err(AppError::max_guilds());
    }

    let now = Utc::now().timestamp_millis() as u64;
    let (join_source_type, source_invite_code, inviter_id) = match source {
        Some(s) => (Some(s.kind as u8), s.invite_code, s.inviter_id),
        None => (None, None, None),
    };
    let res = sqlx::query(
        "INSERT INTO guild_members (user_id, guild_id, joined_at, join_source_type, source_invite_code, inviter_id) VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(user_id)
    .bind(guild_id)
    .bind(now)
    .bind(join_source_type)
    .bind(source_invite_code)
    .bind(inviter_id)
    .execute(&mut *conn)
    .await;

    match res {
        Ok(_) => Ok(true),
        Err(sqlx::Error::Database(db_err)) if db_err.is_unique_violation() => Ok(false),
        Err(err) => Err(err.into()),
    }
}

pub async fn on_member_joined(
    state: &AppState,
    user_id: &str,
    guild_id: &str,
) -> Result<(), AppError> {
    if let Ok(member) = fetch_member_response(state, guild_id, user_id).await {
        let evt = GuildMemberAddEvent {
            guild_id: guild_id.to_string(),
            member,
        };
        state
            .dispatch_guild(events::GUILD_MEMBER_ADD, &evt, guild_id)
            .await;
    }

    state.add_user_guild(user_id, guild_id).await;
    crate::gateway::handlers::lazy_request::refresh_guild_member_lists(state, guild_id).await;

    guild::dispatch_guild_create_to_user(state, guild_id, user_id).await?;

    Ok(())
}

#[allow(dead_code)]
pub async fn add_member_to_guild(
    state: &AppState,
    user_id: &str,
    guild_id: &str,
) -> Result<(), AppError> {
    add_member_to_guild_with_source(state, user_id, guild_id, None).await
}

pub async fn add_member_to_guild_with_source(
    state: &AppState,
    user_id: &str,
    guild_id: &str,
    source: Option<JoinSource<'_>>,
) -> Result<(), AppError> {
    let mut tx = state.db.begin().await?;
    let inserted = insert_member_tx_with_source(
        &mut tx,
        user_id,
        guild_id,
        source,
        state.settings().community.premium_everyone,
    )
    .await?;
    tx.commit().await?;

    if inserted {
        on_member_joined(state, user_id, guild_id).await?;
    }

    Ok(())
}

#[derive(Debug, Clone)]
pub struct RemovedThreadMember {
    pub thread_id: String,
    pub parent_id: String,
    pub thread_kind: u32,
    pub member_count: u32,
}

pub async fn remove_member_tx(
    tx: &mut Transaction<'_, MySql>,
    guild_id: &str,
    user_id: &str,
) -> Result<(bool, Vec<RemovedThreadMember>), AppError> {
    let mut affected_threads: Vec<(String, String, u32)> = sqlx::query_as(
        r#"
        SELECT tm.thread_id, ct.parent_id, c.type
        FROM thread_members tm
        INNER JOIN channel_threads ct ON ct.channel_id = tm.thread_id
        INNER JOIN channels c ON c.id = tm.thread_id
        WHERE ct.guild_id = ? AND tm.user_id = ?
        "#,
    )
    .bind(guild_id)
    .bind(user_id)
    .fetch_all(&mut **tx)
    .await?;
    affected_threads.sort_unstable_by(|a, b| a.0.cmp(&b.0));

    let removed_threads = if affected_threads.is_empty() {
        Vec::new()
    } else {
        sqlx::query(
            r#"
            DELETE tm FROM thread_members tm
            INNER JOIN channel_threads ct ON ct.channel_id = tm.thread_id
            WHERE ct.guild_id = ? AND tm.user_id = ?
            "#,
        )
        .bind(guild_id)
        .bind(user_id)
        .execute(&mut **tx)
        .await?;

        let mut counts_by_thread: HashMap<String, u32> =
            HashMap::with_capacity(affected_threads.len());
        for chunk in affected_threads.chunks(500) {
            let mut cqb = QueryBuilder::<MySql>::new(
                "SELECT thread_id, COUNT(*) AS cnt FROM thread_members WHERE thread_id IN (",
            );
            let mut sep = cqb.separated(", ");
            for (tid, _, _) in chunk {
                sep.push_bind(tid);
            }
            cqb.push(") GROUP BY thread_id");
            let rows: Vec<(String, i64)> = cqb.build_query_as().fetch_all(&mut **tx).await?;
            for (tid, cnt) in rows {
                counts_by_thread.insert(tid, cnt.max(0) as u32);
            }

            let mut uqb = QueryBuilder::<MySql>::new(
                "UPDATE channel_threads SET member_count = CASE channel_id ",
            );
            for (tid, _, _) in chunk {
                let cnt = counts_by_thread.get(tid).copied().unwrap_or(0);
                uqb.push("WHEN ");
                uqb.push_bind(tid);
                uqb.push(" THEN ");
                uqb.push_bind(cnt);
                uqb.push(" ");
            }
            uqb.push("ELSE member_count END WHERE channel_id IN (");
            let mut sep = uqb.separated(", ");
            for (tid, _, _) in chunk {
                sep.push_bind(tid);
            }
            uqb.push(")");
            uqb.build().execute(&mut **tx).await?;
        }

        affected_threads
            .into_iter()
            .map(|(thread_id, parent_id, thread_kind)| {
                let member_count = counts_by_thread.get(&thread_id).copied().unwrap_or(0);
                RemovedThreadMember {
                    thread_id,
                    parent_id,
                    thread_kind,
                    member_count,
                }
            })
            .collect()
    };

    sqlx::query("DELETE FROM guild_member_roles WHERE guild_id = ? AND user_id = ?")
        .bind(guild_id)
        .bind(user_id)
        .execute(&mut **tx)
        .await?;

    // Clean up stale member-specific channel permission overwrites so they don't reactivate
    // on rejoin or block future channel overwrite edits.
    sqlx::query(
        r#"
        DELETE ow FROM channel_permission_overwrites ow
        INNER JOIN channels c ON c.id = ow.channel_id
        WHERE c.guild_id = ? AND ow.type = ? AND ow.target_id = ?
        "#,
    )
    .bind(guild_id)
    .bind(crate::constants::channel::OverwriteType::Member as u32)
    .bind(user_id)
    .execute(&mut **tx)
    .await?;

    let member_res = sqlx::query("DELETE FROM guild_members WHERE guild_id = ? AND user_id = ?")
        .bind(guild_id)
        .bind(user_id)
        .execute(&mut **tx)
        .await?;

    sqlx::query(
        "DELETE rs FROM read_states rs INNER JOIN channels c ON c.id = rs.channel_id WHERE rs.user_id = ? AND c.guild_id = ?",
    )
    .bind(user_id)
    .bind(guild_id)
    .execute(&mut **tx)
    .await?;

    Ok((member_res.rows_affected() > 0, removed_threads))
}

pub async fn after_member_removed(
    state: &AppState,
    guild_id: &str,
    user_id: &str,
    removed_threads: Vec<RemovedThreadMember>,
) {
    state.remove_user_guild(user_id, guild_id).await;
    crate::gateway::handlers::lazy_request::refresh_guild_member_lists(state, guild_id).await;

    state
        .dispatch_user(
            events::GUILD_DELETE,
            &GuildDeleteEvent { id: guild_id },
            user_id,
        )
        .await;

    state
        .dispatch_guild(
            events::GUILD_MEMBER_REMOVE,
            &GuildMemberRemoveEvent {
                guild_id,
                user: GuildMemberRemoveUser { id: user_id },
            },
            guild_id,
        )
        .await;

    for tm in removed_threads {
        permission_service::dispatch_thread_with_ctx(
            state,
            guild_id,
            &tm.parent_id,
            &tm.thread_id,
            tm.thread_kind,
            None,
            events::THREAD_MEMBERS_UPDATE,
            &ThreadMembersUpdateEvent {
                id: tm.thread_id.clone(),
                guild_id: guild_id.to_string(),
                member_count: tm.member_count,
                added_members: None,
                removed_member_ids: Some(vec![user_id.to_string()]),
            },
        )
        .await;
        crate::gateway::handlers::lazy_request::refresh_thread_member_lists(
            state,
            guild_id,
            &tm.thread_id,
        )
        .await;
    }
}

pub async fn leave_guild(state: &AppState, user_id: &str, guild_id: &str) -> Result<(), AppError> {
    let owner_id: String = sqlx::query_scalar("SELECT owner_id FROM guilds WHERE id = ?")
        .bind(guild_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(AppError::unknown_guild)?;

    if owner_id == user_id {
        return Err(AppError::validation(
            "guild_id",
            ValidationCode::CannotLeaveGuildAsOwner,
            "You can't leave a community as the owner.",
        ));
    }

    if !is_member(state, guild_id, user_id).await? {
        return Err(AppError::unknown_member());
    }

    let mut tx = state.db.begin().await?;
    let (_, removed_threads) = remove_member_tx(&mut tx, guild_id, user_id).await?;
    tx.commit().await?;

    after_member_removed(state, guild_id, user_id, removed_threads).await;

    Ok(())
}

pub async fn kick_member(
    state: &AppState,
    guild_id: &str,
    actor_id: &str,
    target_user_id: &str,
    reason: Option<&str>,
) -> Result<(), AppError> {
    validate_snowflake("guild_id", guild_id)?;
    if validate_snowflake("user_id", target_user_id).is_err() {
        return Err(AppError::unknown_member());
    }

    let actor_perms =
        permission_service::compute_guild_permissions(state, guild_id, actor_id).await?;
    if !actor_perms.contains(PermissionFlags::KICK_MEMBERS) {
        return Err(AppError::missing_permissions());
    }

    let mut tx = state.db.begin().await?;

    let owner_id: String = sqlx::query_scalar("SELECT owner_id FROM guilds WHERE id = ?")
        .bind(guild_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(AppError::unknown_guild)?;

    let target_exists: Option<(i32,)> =
        sqlx::query_as("SELECT 1 FROM guild_members WHERE guild_id = ? AND user_id = ? FOR UPDATE")
            .bind(guild_id)
            .bind(target_user_id)
            .fetch_optional(&mut *tx)
            .await?;
    if target_exists.is_none() || target_user_id == actor_id || target_user_id == owner_id {
        return Err(AppError::unknown_member());
    }

    if actor_id != owner_id {
        let actor_highest =
            role::highest_member_role_position(&mut *tx, guild_id, actor_id).await?;
        let target_highest =
            role::highest_member_role_position(&mut *tx, guild_id, target_user_id).await?;
        if actor_highest <= target_highest {
            return Err(AppError::missing_permissions());
        }
    }

    let (_, removed_threads) = remove_member_tx(&mut tx, guild_id, target_user_id).await?;
    tx.commit().await?;

    audit_log_service::record_best_effort(
        state,
        audit_log_service::RecordAuditLog {
            guild_id,
            actor_id,
            action: AuditLogActionType::MemberKick,
            target_id: Some(target_user_id),
            reason,
            options: AuditLogOptions::default(),
            changes: Vec::new(),
        },
    )
    .await;

    after_member_removed(state, guild_id, target_user_id, removed_threads).await;

    Ok(())
}

pub async fn get_guild_members(
    state: &AppState,
    guild_id: &str,
    user_id: &str,
    limit: Option<u32>,
    after: Option<&str>,
) -> Result<Vec<GuildMemberResponse>, AppError> {
    crate::utils::snowflake::validate_snowflake_opt("after", after)?;
    require_member(state, guild_id, user_id).await?;

    let limit = limit
        .unwrap_or(DEFAULT_MEMBERS_PAGE_LIMIT)
        .clamp(1, MAX_MEMBERS_PAGE_LIMIT);

    let mut qb = QueryBuilder::<MySql>::new(format!(
        "{} WHERE gm.guild_id = ",
        GuildMemberUserRow::SELECT_FROM
    ));
    qb.push_bind(guild_id);

    if let Some(after_id) = after {
        qb.push(" AND CAST(gm.user_id AS UNSIGNED) > CAST(");
        qb.push_bind(after_id);
        qb.push(" AS UNSIGNED)");
    }

    qb.push(" ORDER BY CAST(gm.user_id AS UNSIGNED) ASC LIMIT ");
    qb.push_bind(limit);

    let rows = qb
        .build_query_as::<GuildMemberUserRow>()
        .fetch_all(&state.db)
        .await?;

    let user_ids: Vec<String> = rows.iter().map(|m| m.user_id.clone()).collect();
    let mut roles_by_user =
        queries::fetch_member_roles_for_users(&state.db, guild_id, &user_ids).await?;

    let settings = state.settings();
    Ok(rows
        .into_iter()
        .map(|m| {
            let roles = roles_by_user.remove(&m.user_id).unwrap_or_default();
            m.into_member_response_with_settings(&settings, roles)
        })
        .collect())
}

pub async fn get_guild_member(
    state: &AppState,
    guild_id: &str,
    viewer_id: &str,
    target_user_id: &str,
) -> Result<GuildMemberResponse, AppError> {
    require_member(state, guild_id, viewer_id).await?;
    fetch_member_response(state, guild_id, target_user_id).await
}

pub async fn add_member_role(
    state: &AppState,
    guild_id: &str,
    actor_id: &str,
    target_user_id: &str,
    role_id: &str,
    audit_reason: Option<&str>,
) -> Result<(), AppError> {
    mutate_member_role(
        state,
        guild_id,
        actor_id,
        target_user_id,
        role_id,
        true,
        audit_reason,
    )
    .await
}

pub async fn remove_member_role(
    state: &AppState,
    guild_id: &str,
    actor_id: &str,
    target_user_id: &str,
    role_id: &str,
    audit_reason: Option<&str>,
) -> Result<(), AppError> {
    mutate_member_role(
        state,
        guild_id,
        actor_id,
        target_user_id,
        role_id,
        false,
        audit_reason,
    )
    .await
}

async fn mutate_member_role(
    state: &AppState,
    guild_id: &str,
    actor_id: &str,
    target_user_id: &str,
    role_id: &str,
    add: bool,
    audit_reason: Option<&str>,
) -> Result<(), AppError> {
    let actor_perms =
        permission_service::compute_guild_permissions(state, guild_id, actor_id).await?;
    if !actor_perms.contains(PermissionFlags::MANAGE_ROLES) {
        return Err(AppError::missing_permissions());
    }

    if role_id == guild_id {
        return Err(AppError::validation(
            "role_id",
            ValidationCode::InvalidRoleId,
            if add {
                "Cannot assign the @everyone role."
            } else {
                "Cannot remove the @everyone role."
            },
        ));
    }

    let mut tx = state.db.begin().await?;

    let owner_id: String = sqlx::query_scalar("SELECT owner_id FROM guilds WHERE id = ?")
        .bind(guild_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(AppError::unknown_guild)?;

    let target_exists: Option<(i32,)> =
        sqlx::query_as("SELECT 1 FROM guild_members WHERE guild_id = ? AND user_id = ? FOR UPDATE")
            .bind(guild_id)
            .bind(target_user_id)
            .fetch_optional(&mut *tx)
            .await?;
    if target_exists.is_none() {
        return Err(AppError::unknown_member());
    }

    let role_row: Option<(u32, String)> =
        sqlx::query_as("SELECT position, name FROM roles WHERE id = ? AND guild_id = ?")
            .bind(role_id)
            .bind(guild_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some((role_pos, role_name)) = role_row else {
        return Err(AppError::unknown_role());
    };

    if actor_id != owner_id {
        let highest_pos = role::highest_member_role_position(&mut *tx, guild_id, actor_id).await?;
        if highest_pos <= role_pos {
            return Err(AppError::missing_permissions());
        }
    }

    let prev_roles = queries::fetch_member_roles(&mut *tx, guild_id, target_user_id).await?;
    let res = if add {
        sqlx::query(
            "INSERT IGNORE INTO guild_member_roles (guild_id, user_id, role_id) VALUES (?, ?, ?)",
        )
        .bind(guild_id)
        .bind(target_user_id)
        .bind(role_id)
        .execute(&mut *tx)
        .await?
    } else {
        sqlx::query(
            "DELETE FROM guild_member_roles WHERE guild_id = ? AND user_id = ? AND role_id = ?",
        )
        .bind(guild_id)
        .bind(target_user_id)
        .bind(role_id)
        .execute(&mut *tx)
        .await?
    };

    let changed = res.rows_affected() > 0;
    let updated_member = if changed {
        let settings = state.settings();
        Some(fetch_member_response_tx(&mut tx, &settings, guild_id, target_user_id).await?)
    } else {
        None
    };

    tx.commit().await?;

    if let Some(member) = updated_member {
        let prev_snap = member_roles_audit_snapshot(target_user_id, &prev_roles);
        let next_snap = member_roles_audit_snapshot(target_user_id, &member.member.roles);
        dispatch_member_update(state, guild_id, member).await;
        audit_log_service::record_best_effort(
            state,
            audit_log_service::RecordAuditLog {
                guild_id,
                actor_id,
                action: AuditLogActionType::MemberRoleUpdate,
                target_id: Some(target_user_id),
                reason: audit_reason,
                options: AuditLogOptions {
                    role_name: Some(role_name),
                    ..Default::default()
                },
                changes: audit_log_service::compute_snapshot_changes(
                    Some(&prev_snap),
                    Some(&next_snap),
                ),
            },
        )
        .await;
    }

    Ok(())
}

pub async fn ensure_not_timed_out_conn(
    conn: &mut MySqlConnection,
    guild_id: &str,
    user_id: &str,
    perms: PermissionFlags,
) -> Result<(), AppError> {
    if perms.contains(PermissionFlags::ADMINISTRATOR) {
        return Ok(());
    }
    let until_ms: Option<u64> = sqlx::query_scalar::<_, Option<u64>>(
        "SELECT communication_disabled_until FROM guild_members WHERE guild_id = ? AND user_id = ?",
    )
    .bind(guild_id)
    .bind(user_id)
    .fetch_optional(&mut *conn)
    .await?
    .flatten();

    let now_ms = Utc::now().timestamp_millis().max(0) as u64;
    if is_timeout_active(until_ms, now_ms) {
        return Err(AppError::communication_disabled());
    }
    Ok(())
}

pub async fn ensure_not_timed_out(
    state: &AppState,
    guild_id: &str,
    user_id: &str,
    perms: PermissionFlags,
) -> Result<(), AppError> {
    if perms.contains(PermissionFlags::ADMINISTRATOR) {
        return Ok(());
    }
    let mut conn = state.db.acquire().await?;
    ensure_not_timed_out_conn(&mut conn, guild_id, user_id, perms).await
}

pub async fn update_current_member(
    state: &AppState,
    guild_id: &str,
    user_id: &str,
    payload: UpdateCurrentMemberRequest,
    audit_reason: Option<&str>,
) -> Result<GuildMemberResponse, AppError> {
    let perms = permission_service::compute_guild_permissions(state, guild_id, user_id).await?;
    if payload.communication_disabled_until.is_some() {
        return Err(AppError::missing_permissions());
    }

    let mut changed = false;
    let mut prev_nick: Option<String> = None;
    let mut updated_nick: Option<String> = None;
    if let Some(nick_opt) = payload.nick {
        let next_nick = normalize_nick_opt(nick_opt.as_deref())?;
        let row: Option<(Option<String>, Option<u64>)> = sqlx::query_as(
            "SELECT nick, communication_disabled_until FROM guild_members WHERE guild_id = ? AND user_id = ?",
        )
        .bind(guild_id)
        .bind(user_id)
        .fetch_optional(&state.db)
        .await?;

        let Some((current_nick, current_timeout)) = row else {
            return Err(AppError::unknown_member());
        };

        if perms.contains(PermissionFlags::CHANGE_NICKNAME) {
            let now_ms = Utc::now().timestamp_millis().max(0) as u64;
            if !perms.contains(PermissionFlags::ADMINISTRATOR)
                && is_timeout_active(current_timeout, now_ms)
            {
                return Err(AppError::communication_disabled());
            }
            if current_nick != next_nick {
                sqlx::query("UPDATE guild_members SET nick = ? WHERE guild_id = ? AND user_id = ?")
                    .bind(&next_nick)
                    .bind(guild_id)
                    .bind(user_id)
                    .execute(&state.db)
                    .await?;
                prev_nick = current_nick;
                updated_nick = next_nick;
                changed = true;
            }
        }
    }

    let member = fetch_member_response(state, guild_id, user_id).await?;
    if changed {
        let prev_snap = member_nick_audit_snapshot(user_id, prev_nick.as_deref());
        let next_snap = member_nick_audit_snapshot(user_id, updated_nick.as_deref());
        dispatch_member_update(state, guild_id, member.clone()).await;
        audit_log_service::record_best_effort(
            state,
            audit_log_service::RecordAuditLog {
                guild_id,
                actor_id: user_id,
                action: AuditLogActionType::MemberUpdate,
                target_id: Some(user_id),
                reason: audit_reason,
                options: AuditLogOptions::default(),
                changes: audit_log_service::compute_snapshot_changes(
                    Some(&prev_snap),
                    Some(&next_snap),
                ),
            },
        )
        .await;
    }
    Ok(member)
}

fn member_nick_audit_snapshot(user_id: &str, nick: Option<&str>) -> Vec<(&'static str, Value)> {
    vec![
        ("user_id", Value::String(user_id.to_string())),
        (
            "nick",
            nick.map_or(Value::Null, |n| Value::String(n.to_string())),
        ),
    ]
}

fn member_roles_audit_snapshot(user_id: &str, roles: &[String]) -> Vec<(&'static str, Value)> {
    let mut sorted = roles.to_vec();
    sorted.sort();
    vec![
        ("user_id", Value::String(user_id.to_string())),
        (
            "roles",
            Value::Array(sorted.into_iter().map(Value::String).collect()),
        ),
    ]
}

fn member_full_audit_snapshot(
    user_id: &str,
    nick: Option<&str>,
    roles: &[String],
    timeout_ms: Option<u64>,
) -> Vec<(&'static str, Value)> {
    let mut sorted = roles.to_vec();
    sorted.sort();
    vec![
        ("user_id", Value::String(user_id.to_string())),
        (
            "nick",
            nick.map_or(Value::Null, |n| Value::String(n.to_string())),
        ),
        (
            "roles",
            Value::Array(sorted.into_iter().map(Value::String).collect()),
        ),
        (
            "communication_disabled_until",
            timeout_ms.map_or(Value::Null, |ts| Value::String(millis_to_iso(ts))),
        ),
    ]
}

pub async fn update_member(
    state: &AppState,
    guild_id: &str,
    actor_id: &str,
    target_user_id: &str,
    payload: UpdateGuildMemberRequest,
    audit_reason: Option<&str>,
) -> Result<GuildMemberResponse, AppError> {
    if validate_snowflake("user_id", target_user_id).is_err() {
        return Err(AppError::unknown_member());
    }

    let actor_perms =
        permission_service::compute_guild_permissions(state, guild_id, actor_id).await?;

    let next_nick_req = match payload.nick {
        Some(nick_opt) => Some(normalize_nick_opt(nick_opt.as_deref())?),
        None => None,
    };

    let now_ms = Utc::now().timestamp_millis().max(0) as u64;
    let next_timeout_req = match payload.communication_disabled_until {
        Some(ts_opt) => Some(parse_timeout_input(ts_opt, now_ms)?),
        None => None,
    };
    let timeout_reason = match payload.timeout_reason {
        Some(reason_opt) => normalize_timeout_reason_opt(reason_opt.as_deref())?,
        None => None,
    };

    if next_timeout_req.is_some()
        && (target_user_id == actor_id || !actor_perms.contains(PermissionFlags::MODERATE_MEMBERS))
    {
        return Err(AppError::missing_permissions());
    }

    let mut tx = state.db.begin().await?;

    let owner_id: String = sqlx::query_scalar("SELECT owner_id FROM guilds WHERE id = ?")
        .bind(guild_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(AppError::unknown_guild)?;

    let current_row = sqlx::query_as::<_, (Option<String>, Option<u64>)>(
        "SELECT nick, communication_disabled_until FROM guild_members WHERE guild_id = ? AND user_id = ? FOR UPDATE",
    )
    .bind(guild_id)
    .bind(target_user_id)
    .fetch_optional(&mut *tx)
    .await?;

    let Some((current_nick, current_timeout)) = current_row else {
        return Err(AppError::unknown_member());
    };
    let initial_roles = queries::fetch_member_roles(&mut *tx, guild_id, target_user_id).await?;
    let mut final_nick = current_nick.clone();
    let mut final_timeout = current_timeout;
    let mut final_roles = initial_roles.clone();
    let timeout_requested = next_timeout_req.is_some();

    let mut changed = false;
    let is_owner = actor_id == owner_id;
    let mut cached_actor_highest: Option<u32> = None;
    let mut cached_target_highest: Option<u32> = None;

    if let Some(next_nick) = next_nick_req {
        if target_user_id == actor_id {
            if actor_perms.contains(PermissionFlags::CHANGE_NICKNAME)
                || actor_perms.contains(PermissionFlags::MANAGE_NICKNAMES)
            {
                if !actor_perms.contains(PermissionFlags::ADMINISTRATOR)
                    && is_timeout_active(current_timeout, now_ms)
                {
                    return Err(AppError::communication_disabled());
                }
                if current_nick != next_nick {
                    sqlx::query(
                        "UPDATE guild_members SET nick = ? WHERE guild_id = ? AND user_id = ?",
                    )
                    .bind(&next_nick)
                    .bind(guild_id)
                    .bind(target_user_id)
                    .execute(&mut *tx)
                    .await?;
                    final_nick = next_nick;
                    changed = true;
                }
            }
        } else {
            if !actor_perms.contains(PermissionFlags::MANAGE_NICKNAMES) {
                return Err(AppError::missing_permissions());
            }
            if !is_owner {
                if target_user_id == owner_id {
                    return Err(AppError::missing_permissions());
                }
                let actor_highest =
                    role::highest_member_role_position(&mut *tx, guild_id, actor_id).await?;
                cached_actor_highest = Some(actor_highest);
                let target_highest =
                    role::highest_member_role_position(&mut *tx, guild_id, target_user_id).await?;
                cached_target_highest = Some(target_highest);
                if actor_highest <= target_highest {
                    return Err(AppError::missing_permissions());
                }
            }
            if current_nick != next_nick {
                sqlx::query("UPDATE guild_members SET nick = ? WHERE guild_id = ? AND user_id = ?")
                    .bind(&next_nick)
                    .bind(guild_id)
                    .bind(target_user_id)
                    .execute(&mut *tx)
                    .await?;
                final_nick = next_nick;
                changed = true;
            }
        }
    }

    if let Some(next_timeout) = next_timeout_req {
        let target_perms =
            permission_service::compute_guild_permissions_conn(&mut tx, guild_id, target_user_id)
                .await?;
        if target_perms.contains(PermissionFlags::ADMINISTRATOR) {
            return Err(AppError::missing_permissions());
        }
        if !is_owner {
            let actor_highest = match cached_actor_highest {
                Some(pos) => pos,
                None => {
                    let pos =
                        role::highest_member_role_position(&mut *tx, guild_id, actor_id).await?;
                    cached_actor_highest = Some(pos);
                    pos
                }
            };
            let target_highest = match cached_target_highest {
                Some(pos) => pos,
                None => {
                    role::highest_member_role_position(&mut *tx, guild_id, target_user_id).await?
                }
            };
            if actor_highest <= target_highest {
                return Err(AppError::missing_permissions());
            }
        }

        if current_timeout != next_timeout {
            sqlx::query(
                "UPDATE guild_members SET communication_disabled_until = ? WHERE guild_id = ? AND user_id = ?",
            )
            .bind(next_timeout)
            .bind(guild_id)
            .bind(target_user_id)
            .execute(&mut *tx)
            .await?;
            final_timeout = next_timeout;
            changed = true;
        }
    }

    if let Some(raw_roles) = payload.roles {
        if !actor_perms.contains(PermissionFlags::MANAGE_ROLES) {
            return Err(AppError::missing_permissions());
        }
        if raw_roles.len() > MAX_GUILD_ROLES as usize {
            return Err(AppError::validation(
                "roles",
                ValidationCode::InvalidFormat,
                "Too many roles specified.",
            ));
        }
        if raw_roles.iter().any(|r| r == guild_id) {
            return Err(AppError::validation(
                "roles",
                ValidationCode::InvalidRoleId,
                "Cannot assign the @everyone role.",
            ));
        }

        let guild_roles = sqlx::query_as::<_, (String, u32)>(
            "SELECT id, position FROM roles WHERE guild_id = ? AND id != ?",
        )
        .bind(guild_id)
        .bind(guild_id)
        .fetch_all(&mut *tx)
        .await?;
        let role_pos_by_id: HashMap<String, u32> = guild_roles.into_iter().collect();

        let mut seen = HashSet::new();
        let mut next_roles = Vec::new();
        for rid in raw_roles {
            if role_pos_by_id.contains_key(&rid) && seen.insert(rid.clone()) {
                next_roles.push(rid);
            }
        }

        let current_roles: Vec<String> = sqlx::query_scalar(
            "SELECT role_id FROM guild_member_roles WHERE guild_id = ? AND user_id = ? AND role_id != ?",
        )
        .bind(guild_id)
        .bind(target_user_id)
        .bind(guild_id)
        .fetch_all(&mut *tx)
        .await?;
        let current_set: HashSet<String> = current_roles.into_iter().collect();

        if seen != current_set {
            if !is_owner {
                let actor_highest = match cached_actor_highest {
                    Some(pos) => pos,
                    None => {
                        role::highest_member_role_position(&mut *tx, guild_id, actor_id).await?
                    }
                };
                for rid in seen.symmetric_difference(&current_set) {
                    let allowed = role_pos_by_id
                        .get(rid)
                        .is_some_and(|&pos| actor_highest > pos);
                    if !allowed {
                        return Err(AppError::missing_permissions());
                    }
                }
            }

            sqlx::query("DELETE FROM guild_member_roles WHERE guild_id = ? AND user_id = ?")
                .bind(guild_id)
                .bind(target_user_id)
                .execute(&mut *tx)
                .await?;

            for chunk in next_roles.chunks(500) {
                let mut qb = QueryBuilder::<MySql>::new(
                    "INSERT INTO guild_member_roles (guild_id, user_id, role_id) ",
                );
                qb.push_values(chunk, |mut b, rid| {
                    b.push_bind(guild_id)
                        .push_bind(target_user_id)
                        .push_bind(rid);
                });
                qb.build().execute(&mut *tx).await?;
            }
            final_roles = next_roles;
            changed = true;
        }
    }

    let settings = state.settings();
    let member = fetch_member_response_tx(&mut tx, &settings, guild_id, target_user_id).await?;
    tx.commit().await?;

    if changed {
        let prev_snap = member_full_audit_snapshot(
            target_user_id,
            current_nick.as_deref(),
            &initial_roles,
            current_timeout,
        );
        let next_snap = member_full_audit_snapshot(
            target_user_id,
            final_nick.as_deref(),
            &final_roles,
            final_timeout,
        );
        let effective_reason = audit_reason.or_else(|| {
            timeout_requested
                .then_some(timeout_reason.as_deref())
                .flatten()
        });
        dispatch_member_update(state, guild_id, member.clone()).await;
        audit_log_service::record_best_effort(
            state,
            audit_log_service::RecordAuditLog {
                guild_id,
                actor_id,
                action: AuditLogActionType::MemberUpdate,
                target_id: Some(target_user_id),
                reason: effective_reason,
                options: AuditLogOptions::default(),
                changes: audit_log_service::compute_snapshot_changes(
                    Some(&prev_snap),
                    Some(&next_snap),
                ),
            },
        )
        .await;
    }

    Ok(member)
}

async fn dispatch_member_update(state: &AppState, guild_id: &str, member: GuildMemberResponse) {
    let evt = GuildMemberUpdateEvent {
        guild_id: guild_id.to_string(),
        member,
    };
    state
        .dispatch_guild(events::GUILD_MEMBER_UPDATE, &evt, guild_id)
        .await;
    crate::gateway::handlers::lazy_request::refresh_guild_member_lists(state, guild_id).await;
}

fn parse_timeout_input(raw: Option<TimestampInput>, now_ms: u64) -> Result<Option<u64>, AppError> {
    let Some(ts) = raw else {
        return Ok(None);
    };
    match ts {
        TimestampInput::Empty => Ok(None),
        TimestampInput::Invalid => Err(AppError::validation(
            "communication_disabled_until",
            ValidationCode::InvalidTimeoutValue,
            "Invalid timeout timestamp.",
        )),
        TimestampInput::Iso(s) => {
            let parsed = DateTime::parse_from_rfc3339(&s).map_err(|_| {
                AppError::validation(
                    "communication_disabled_until",
                    ValidationCode::InvalidTimeoutValue,
                    "Invalid timeout timestamp.",
                )
            })?;
            let target_ms = parsed.timestamp_millis();
            if target_ms <= 0 || (target_ms as u64) <= now_ms {
                return Ok(None);
            }
            let target_u64 = target_ms as u64;
            if target_u64.saturating_sub(now_ms) > MAX_TIMEOUT_DURATION_MS {
                return Err(AppError::validation(
                    "communication_disabled_until",
                    ValidationCode::TimeoutCannotExceed365Days,
                    "Timeout cannot exceed 365 days from now.",
                ));
            }
            Ok(Some(target_u64))
        }
    }
}

fn normalize_timeout_reason_opt(raw: Option<&str>) -> Result<Option<String>, AppError> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if trimmed.chars().count() > MAX_AUDIT_LOG_REASON_LENGTH {
        return Err(AppError::validation(
            "timeout_reason",
            ValidationCode::StringLengthInvalid,
            "Timeout reason must be between 1 and 512 characters.",
        ));
    }
    crate::utils::validation::reject_control_chars("timeout_reason", trimmed)?;
    Ok(Some(trimmed.to_string()))
}

fn normalize_nick_opt(raw: Option<&str>) -> Result<Option<String>, AppError> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if trimmed.chars().count() > MAX_NICK_LENGTH {
        return Err(AppError::validation(
            "nick",
            ValidationCode::StringLengthInvalid,
            "Nickname must be between 1 and 32 characters.",
        ));
    }
    crate::utils::validation::reject_control_chars("nick", trimmed)?;
    Ok(Some(trimmed.to_string()))
}

pub async fn fetch_member_response_with_roles(
    state: &AppState,
    guild_id: &str,
    user_id: &str,
    preloaded_roles: Option<Vec<String>>,
) -> Result<GuildMemberResponse, AppError> {
    let mut conn = state.db.acquire().await?;
    let settings = state.settings();
    fetch_member_response_conn(&mut conn, &settings, guild_id, user_id, preloaded_roles).await
}

async fn fetch_member_response(
    state: &AppState,
    guild_id: &str,
    user_id: &str,
) -> Result<GuildMemberResponse, AppError> {
    fetch_member_response_with_roles(state, guild_id, user_id, None).await
}

async fn fetch_member_response_tx(
    conn: &mut sqlx::MySqlConnection,
    settings: &crate::settings::RuntimeSettings,
    guild_id: &str,
    user_id: &str,
) -> Result<GuildMemberResponse, AppError> {
    fetch_member_response_conn(conn, settings, guild_id, user_id, None).await
}

async fn fetch_member_response_conn(
    conn: &mut sqlx::MySqlConnection,
    settings: &crate::settings::RuntimeSettings,
    guild_id: &str,
    user_id: &str,
    preloaded_roles: Option<Vec<String>>,
) -> Result<GuildMemberResponse, AppError> {
    let row = sqlx::query_as::<_, GuildMemberUserRow>(&format!(
        "{} WHERE gm.guild_id = ? AND gm.user_id = ?",
        GuildMemberUserRow::SELECT_FROM
    ))
    .bind(guild_id)
    .bind(user_id)
    .fetch_optional(&mut *conn)
    .await?
    .ok_or_else(AppError::unknown_member)?;

    let roles = match preloaded_roles {
        Some(r) => r,
        None => queries::fetch_member_roles(&mut *conn, guild_id, user_id).await?,
    };

    Ok(row.into_member_response_with_settings(settings, roles))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_timeout_inputs_per_fluxer_spec() {
        let now_ms = 1_700_000_000_000u64;

        assert_eq!(parse_timeout_input(None, now_ms).unwrap(), None);
        assert_eq!(
            parse_timeout_input(Some(TimestampInput::Empty), now_ms).unwrap(),
            None
        );
        assert!(parse_timeout_input(Some(TimestampInput::Invalid), now_ms).is_err());

        // Past timestamps clear the timeout instead of failing.
        let past = crate::models::serde_helpers::millis_to_iso(now_ms - 1_000);
        assert_eq!(
            parse_timeout_input(Some(TimestampInput::Iso(past)), now_ms).unwrap(),
            None
        );

        let exact_now = crate::models::serde_helpers::millis_to_iso(now_ms);
        assert_eq!(
            parse_timeout_input(Some(TimestampInput::Iso(exact_now)), now_ms).unwrap(),
            None
        );

        let valid = crate::models::serde_helpers::millis_to_iso(now_ms + 60_000);
        assert_eq!(
            parse_timeout_input(Some(TimestampInput::Iso(valid)), now_ms).unwrap(),
            Some(now_ms + 60_000)
        );

        let max_valid =
            crate::models::serde_helpers::millis_to_iso(now_ms + MAX_TIMEOUT_DURATION_MS);
        assert_eq!(
            parse_timeout_input(Some(TimestampInput::Iso(max_valid)), now_ms).unwrap(),
            Some(now_ms + MAX_TIMEOUT_DURATION_MS)
        );

        let too_far =
            crate::models::serde_helpers::millis_to_iso(now_ms + MAX_TIMEOUT_DURATION_MS + 1_000);
        assert!(parse_timeout_input(Some(TimestampInput::Iso(too_far)), now_ms).is_err());
    }
}
