use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde_json::Value;
use sqlx::{MySql, QueryBuilder};

use crate::AppState;
use crate::constants::audit_log::AuditLogActionType;
use crate::constants::channel::{ChannelType, OverwriteType};
use crate::constants::flags::PermissionFlags;
use crate::constants::gateway::events;
use crate::constants::limits::MAX_CHANNEL_OVERWRITES;
use crate::error::{AppError, ValidationCode};
use crate::gateway::session::GatewaySession;
use crate::models::audit_log::AuditLogOptions;
use crate::models::channel::{ChannelResponse, ChannelRow, PermissionOverwrite};
use crate::models::rest::channels::{PermissionOverwriteInput, SetPermissionOverwriteRequest};
use crate::services::{audit_log_service, permission_service, queries};
use crate::utils::snowflake::validate_snowflake;

use super::forum::{fetch_channel_forum_tags, fetch_guild_forum_tags};

pub async fn set_permission_overwrite(
    state: &AppState,
    channel_id: &str,
    overwrite_id: &str,
    user_id: &str,
    can_write_thread_perms: bool,
    payload: SetPermissionOverwriteRequest,
    audit_reason: Option<&str>,
) -> Result<(), AppError> {
    let current = sqlx::query_as::<_, ChannelRow>(&format!(
        "SELECT {} FROM channels WHERE id = ?",
        ChannelRow::SELECT_COLS
    ))
    .bind(channel_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(AppError::unknown_channel)?;

    if !can_write_thread_perms
        && (ChannelType::is_forum_like(current.kind) || ChannelType::is_thread(current.kind))
    {
        return Err(AppError::unknown_channel());
    }

    if ChannelType::is_thread(current.kind) {
        return Err(AppError::invalid_channel_type());
    }

    let (perm_ctx, _, actor_perms) = permission_service::require_channel_permission_with_ctx(
        state,
        &current.guild_id,
        channel_id,
        user_id,
        PermissionFlags::VIEW_CHANNEL | PermissionFlags::MANAGE_ROLES,
    )
    .await?;

    let owner_id: String = sqlx::query_scalar("SELECT owner_id FROM guilds WHERE id = ?")
        .bind(&current.guild_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(AppError::unknown_guild)?;

    let is_owner_or_admin =
        user_id == owner_id || actor_perms.contains(PermissionFlags::ADMINISTRATOR);

    validate_snowflake("overwrite_id", overwrite_id)?;

    // Resolve pre-mutation viewers before opening the transaction to avoid nested pool checkouts.
    let old_sessions = permission_service::filter_sessions_for_channel_with_ctx(
        state,
        &current.guild_id,
        channel_id,
        perm_ctx.as_ref(),
    )
    .await;

    let mut tx = state.db.begin().await?;
    let _: Option<(String,)> = sqlx::query_as("SELECT id FROM channels WHERE id = ? FOR UPDATE")
        .bind(channel_id)
        .fetch_optional(&mut *tx)
        .await?;
    let old_overwrites = queries::fetch_channel_overwrites(&mut *tx, channel_id).await?;

    let mut next_inputs: Vec<PermissionOverwriteInput> = old_overwrites
        .iter()
        .filter(|o| o.id != overwrite_id)
        .map(|o| PermissionOverwriteInput {
            id: o.id.clone(),
            kind: o.kind,
            allow: Some(o.allow),
            deny: Some(o.deny),
        })
        .collect();
    next_inputs.push(PermissionOverwriteInput {
        id: overwrite_id.to_string(),
        kind: payload.kind,
        allow: payload.allow,
        deny: payload.deny,
    });

    let new_overwrites = validate_and_normalize_overwrites(
        &mut tx,
        &current.guild_id,
        &next_inputs,
        actor_perms,
        is_owner_or_admin,
        can_write_thread_perms,
        Some(&old_overwrites),
    )
    .await?;

    replace_channel_overwrites(&mut tx, channel_id, &new_overwrites).await?;

    let synced_children = if current.kind == ChannelType::GuildCategory as u32 {
        propagate_category_overwrites(
            &mut tx,
            &current.guild_id,
            channel_id,
            &old_overwrites,
            &new_overwrites,
        )
        .await?
    } else {
        Vec::new()
    };

    let tags = if ChannelType::is_forum_like(current.kind) {
        fetch_channel_forum_tags(&mut *tx, channel_id).await?
    } else {
        Vec::new()
    };

    tx.commit().await?;

    let guild_id = current.guild_id.clone();
    let updated = ChannelResponse::from_row(current, new_overwrites, tags);
    dispatch_channel_update_with_visibility(
        state,
        &guild_id,
        channel_id,
        old_sessions.clone(),
        &updated,
    )
    .await;

    for child in synced_children {
        dispatch_channel_update_with_visibility(
            state,
            &guild_id,
            &child.base.id,
            old_sessions.clone(),
            &child,
        )
        .await;
    }

    crate::gateway::handlers::lazy_request::refresh_guild_member_lists(state, &guild_id).await;

    record_overwrite_diff_audit(
        state,
        &guild_id,
        updated.base.kind,
        channel_id,
        user_id,
        audit_reason,
        &old_overwrites,
        &updated.permission_overwrites,
    )
    .await;

    Ok(())
}

pub async fn delete_permission_overwrite(
    state: &AppState,
    channel_id: &str,
    overwrite_id: &str,
    user_id: &str,
    can_write_thread_perms: bool,
    audit_reason: Option<&str>,
) -> Result<(), AppError> {
    let current = sqlx::query_as::<_, ChannelRow>(&format!(
        "SELECT {} FROM channels WHERE id = ?",
        ChannelRow::SELECT_COLS
    ))
    .bind(channel_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(AppError::unknown_channel)?;

    if !can_write_thread_perms
        && (ChannelType::is_forum_like(current.kind) || ChannelType::is_thread(current.kind))
    {
        return Err(AppError::unknown_channel());
    }

    if ChannelType::is_thread(current.kind) {
        return Err(AppError::invalid_channel_type());
    }

    let (perm_ctx, _, actor_perms) = permission_service::require_channel_permission_with_ctx(
        state,
        &current.guild_id,
        channel_id,
        user_id,
        PermissionFlags::VIEW_CHANNEL | PermissionFlags::MANAGE_ROLES,
    )
    .await?;

    let owner_id: String = sqlx::query_scalar("SELECT owner_id FROM guilds WHERE id = ?")
        .bind(&current.guild_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(AppError::unknown_guild)?;

    let is_owner_or_admin =
        user_id == owner_id || actor_perms.contains(PermissionFlags::ADMINISTRATOR);

    let old_sessions = permission_service::filter_sessions_for_channel_with_ctx(
        state,
        &current.guild_id,
        channel_id,
        perm_ctx.as_ref(),
    )
    .await;

    let mut tx = state.db.begin().await?;
    let _: Option<(String,)> = sqlx::query_as("SELECT id FROM channels WHERE id = ? FOR UPDATE")
        .bind(channel_id)
        .fetch_optional(&mut *tx)
        .await?;
    let old_overwrites = queries::fetch_channel_overwrites(&mut *tx, channel_id).await?;

    let Some(target_ow) = old_overwrites.iter().find(|o| o.id == overwrite_id) else {
        tx.commit().await?;
        return Ok(());
    };

    let thread_mask = PermissionFlags::THREAD_GATED_BITS.bits();
    let (cleared_allow, cleared_deny) = if can_write_thread_perms {
        (target_ow.allow, target_ow.deny)
    } else {
        (
            target_ow.allow & !thread_mask,
            target_ow.deny & !thread_mask,
        )
    };

    if !is_owner_or_admin && ((cleared_allow | cleared_deny) & !actor_perms.bits()) != 0 {
        return Err(AppError::missing_permissions());
    }

    let retained_ow = if !can_write_thread_perms
        && ((target_ow.allow & thread_mask) != 0 || (target_ow.deny & thread_mask) != 0)
    {
        Some(PermissionOverwrite {
            id: target_ow.id.clone(),
            kind: target_ow.kind,
            allow: target_ow.allow & thread_mask,
            deny: target_ow.deny & thread_mask,
        })
    } else {
        None
    };

    let new_overwrites: Vec<PermissionOverwrite> = old_overwrites
        .iter()
        .filter_map(|o| {
            if o.id == overwrite_id {
                retained_ow.clone()
            } else {
                Some(o.clone())
            }
        })
        .collect();

    if let Some(ref kept) = retained_ow {
        sqlx::query(
            "UPDATE channel_permission_overwrites SET allow = ?, deny = ? WHERE channel_id = ? AND target_id = ?",
        )
        .bind(kept.allow)
        .bind(kept.deny)
        .bind(channel_id)
        .bind(overwrite_id)
        .execute(&mut *tx)
        .await?;
    } else {
        sqlx::query(
            "DELETE FROM channel_permission_overwrites WHERE channel_id = ? AND target_id = ?",
        )
        .bind(channel_id)
        .bind(overwrite_id)
        .execute(&mut *tx)
        .await?;
    }

    let synced_children = if current.kind == ChannelType::GuildCategory as u32 {
        propagate_category_overwrites(
            &mut tx,
            &current.guild_id,
            channel_id,
            &old_overwrites,
            &new_overwrites,
        )
        .await?
    } else {
        Vec::new()
    };

    let tags = if ChannelType::is_forum_like(current.kind) {
        fetch_channel_forum_tags(&mut *tx, channel_id).await?
    } else {
        Vec::new()
    };

    tx.commit().await?;

    let guild_id = current.guild_id.clone();
    let updated = ChannelResponse::from_row(current, new_overwrites, tags);
    dispatch_channel_update_with_visibility(
        state,
        &guild_id,
        channel_id,
        old_sessions.clone(),
        &updated,
    )
    .await;

    for child in synced_children {
        dispatch_channel_update_with_visibility(
            state,
            &guild_id,
            &child.base.id,
            old_sessions.clone(),
            &child,
        )
        .await;
    }

    crate::gateway::handlers::lazy_request::refresh_guild_member_lists(state, &guild_id).await;

    record_overwrite_diff_audit(
        state,
        &guild_id,
        updated.base.kind,
        channel_id,
        user_id,
        audit_reason,
        &old_overwrites,
        &updated.permission_overwrites,
    )
    .await;

    Ok(())
}

fn overwrite_audit_snapshot(ow: &PermissionOverwrite) -> [(&'static str, Value); 4] {
    [
        ("id", Value::String(ow.id.clone())),
        ("type", Value::String(ow.kind.to_string())),
        ("allow", Value::String(ow.allow.to_string())),
        ("deny", Value::String(ow.deny.to_string())),
    ]
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn record_overwrite_diff_audit(
    state: &AppState,
    guild_id: &str,
    channel_kind: u32,
    channel_id: &str,
    actor_id: &str,
    reason: Option<&str>,
    old_overwrites: &[PermissionOverwrite],
    new_overwrites: &[PermissionOverwrite],
) {
    let old_by_id: HashMap<&str, &PermissionOverwrite> =
        old_overwrites.iter().map(|o| (o.id.as_str(), o)).collect();
    let new_by_id: HashMap<&str, &PermissionOverwrite> =
        new_overwrites.iter().map(|o| (o.id.as_str(), o)).collect();

    let mut entries: Vec<(
        AuditLogActionType,
        &PermissionOverwrite,
        Vec<crate::models::audit_log::AuditLogChange>,
    )> = Vec::new();

    for old_ow in old_overwrites {
        match new_by_id.get(old_ow.id.as_str()) {
            None => {
                let snap = overwrite_audit_snapshot(old_ow);
                entries.push((
                    AuditLogActionType::ChannelOverwriteDelete,
                    old_ow,
                    audit_log_service::compute_snapshot_changes(Some(&snap), None),
                ));
            }
            Some(&new_ow) if new_ow != old_ow => {
                let prev = overwrite_audit_snapshot(old_ow);
                let next = overwrite_audit_snapshot(new_ow);
                let changes = audit_log_service::compute_snapshot_changes(Some(&prev), Some(&next));
                if !changes.is_empty() {
                    entries.push((AuditLogActionType::ChannelOverwriteUpdate, new_ow, changes));
                }
            }
            Some(_) => {}
        }
    }

    for new_ow in new_overwrites {
        if !old_by_id.contains_key(new_ow.id.as_str()) {
            let snap = overwrite_audit_snapshot(new_ow);
            entries.push((
                AuditLogActionType::ChannelOverwriteCreate,
                new_ow,
                audit_log_service::compute_snapshot_changes(None, Some(&snap)),
            ));
        }
    }

    if entries.is_empty() {
        return;
    }

    let role_ids: Vec<&str> = entries
        .iter()
        .filter_map(|(_, ow, _)| {
            (ow.kind == OverwriteType::Role as u32 && ow.id != guild_id).then_some(ow.id.as_str())
        })
        .collect();

    let role_names: HashMap<String, String> = if role_ids.is_empty() {
        HashMap::new()
    } else {
        let mut qb = QueryBuilder::<MySql>::new("SELECT id, name FROM roles WHERE guild_id = ");
        qb.push_bind(guild_id);
        qb.push(" AND id IN (");
        let mut sep = qb.separated(", ");
        for rid in role_ids {
            sep.push_bind(rid);
        }
        qb.push(")");
        match qb
            .build_query_as::<(String, String)>()
            .fetch_all(&state.db)
            .await
        {
            Ok(rows) => rows.into_iter().collect(),
            Err(_) => HashMap::new(),
        }
    };

    let thread_scoped =
        ChannelType::requires_channel_threads_capability(channel_kind).then_some(true);

    for (action, ow, changes) in entries {
        let role_name = if ow.kind == OverwriteType::Role as u32 && ow.id != guild_id {
            role_names.get(&ow.id).cloned()
        } else {
            None
        };
        audit_log_service::record_best_effort(
            state,
            audit_log_service::RecordAuditLog {
                guild_id,
                actor_id,
                action,
                target_id: Some(channel_id),
                reason,
                options: AuditLogOptions {
                    id: Some(ow.id.clone()),
                    kind: Some(ow.kind),
                    channel_id: Some(channel_id.to_string()),
                    role_name,
                    thread_scoped,
                    ..Default::default()
                },
                changes,
            },
        )
        .await;
    }
}

pub(super) async fn replace_channel_overwrites(
    tx: &mut sqlx::Transaction<'_, MySql>,
    channel_id: &str,
    overwrites: &[PermissionOverwrite],
) -> Result<(), AppError> {
    sqlx::query("DELETE FROM channel_permission_overwrites WHERE channel_id = ?")
        .bind(channel_id)
        .execute(&mut **tx)
        .await?;

    for chunk in overwrites.chunks(500) {
        let mut qb = sqlx::QueryBuilder::<MySql>::new(
            "INSERT INTO channel_permission_overwrites (type, channel_id, target_id, allow, deny) ",
        );
        qb.push_values(chunk, |mut b, ow| {
            b.push_bind(ow.kind)
                .push_bind(channel_id)
                .push_bind(&ow.id)
                .push_bind(ow.allow)
                .push_bind(ow.deny);
        });
        qb.build().execute(&mut **tx).await?;
    }

    Ok(())
}

pub(super) async fn validate_and_normalize_overwrites(
    tx: &mut sqlx::Transaction<'_, MySql>,
    guild_id: &str,
    inputs: &[PermissionOverwriteInput],
    actor_perms: PermissionFlags,
    is_owner_or_admin: bool,
    can_write_thread_perms: bool,
    old_overwrites: Option<&[PermissionOverwrite]>,
) -> Result<Vec<PermissionOverwrite>, AppError> {
    if inputs.len() > MAX_CHANNEL_OVERWRITES {
        return Err(AppError::validation(
            "permission_overwrites",
            ValidationCode::InvalidFormat,
            "Too many permission overwrites.",
        ));
    }

    let old_by_id: HashMap<&str, &PermissionOverwrite> = old_overwrites
        .map(|ows| ows.iter().map(|o| (o.id.as_str(), o)).collect())
        .unwrap_or_default();
    let thread_mask = PermissionFlags::THREAD_GATED_BITS.bits();
    let non_admin_mask = !PermissionFlags::ADMINISTRATOR.bits();

    let mut role_ids: Vec<&str> = Vec::new();
    let mut member_ids: Vec<&str> = Vec::new();
    for input in inputs {
        if input.kind != OverwriteType::Role as u32 && input.kind != OverwriteType::Member as u32 {
            return Err(AppError::validation(
                "permission_overwrites",
                ValidationCode::InvalidFormat,
                "Invalid permission overwrite type.",
            ));
        }
        validate_snowflake("permission_overwrites", &input.id)?;
        if input.kind == OverwriteType::Role as u32 {
            role_ids.push(input.id.as_str());
        } else {
            member_ids.push(input.id.as_str());
        }
    }

    let mut valid_roles: HashSet<String> = HashSet::new();
    if !role_ids.is_empty() {
        role_ids.sort_unstable();
        role_ids.dedup();
        for chunk in role_ids.chunks(500) {
            let mut qb = sqlx::QueryBuilder::<MySql>::new("SELECT id FROM roles WHERE guild_id = ");
            qb.push_bind(guild_id);
            qb.push(" AND id IN (");
            let mut sep = qb.separated(", ");
            for id in chunk {
                sep.push_bind(*id);
            }
            qb.push(")");
            let found: Vec<String> = qb.build_query_scalar().fetch_all(&mut **tx).await?;
            valid_roles.extend(found);
        }
    }

    let mut valid_members: HashSet<String> = HashSet::new();
    if !member_ids.is_empty() {
        member_ids.sort_unstable();
        member_ids.dedup();
        for chunk in member_ids.chunks(500) {
            let mut qb = sqlx::QueryBuilder::<MySql>::new(
                "SELECT user_id FROM guild_members WHERE guild_id = ",
            );
            qb.push_bind(guild_id);
            qb.push(" AND user_id IN (");
            let mut sep = qb.separated(", ");
            for id in chunk {
                sep.push_bind(*id);
            }
            qb.push(")");
            let found: Vec<String> = qb.build_query_scalar().fetch_all(&mut **tx).await?;
            valid_members.extend(found);
        }
    }

    let mut deduped: Vec<PermissionOverwrite> = Vec::with_capacity(inputs.len());
    let mut index_by_id: HashMap<String, usize> = HashMap::with_capacity(inputs.len());

    for input in inputs {
        let target_valid = if input.kind == OverwriteType::Role as u32 {
            valid_roles.contains(input.id.as_str())
        } else {
            valid_members.contains(input.id.as_str())
        };
        if !target_valid {
            return Err(AppError::validation(
                "permission_overwrites",
                ValidationCode::InvalidFormat,
                "Overwrite target does not belong to this community.",
            ));
        }

        let req_allow =
            PermissionFlags::from_bits_truncate(input.allow.unwrap_or(0)).bits() & non_admin_mask;
        let req_deny =
            PermissionFlags::from_bits_truncate(input.deny.unwrap_or(0)).bits() & non_admin_mask;
        let (allow, deny) = if can_write_thread_perms {
            (req_allow, req_deny)
        } else {
            let prev = old_by_id.get(input.id.as_str()).copied();
            let kept_allow = prev.map_or(0, |p| p.allow & thread_mask);
            let kept_deny = prev.map_or(0, |p| p.deny & thread_mask);
            (
                (req_allow & !thread_mask) | kept_allow,
                (req_deny & !thread_mask) | kept_deny,
            )
        };
        let ow = PermissionOverwrite {
            id: input.id.clone(),
            kind: input.kind,
            allow,
            deny,
        };

        if let Some(&idx) = index_by_id.get(&input.id) {
            deduped[idx] = ow;
        } else {
            index_by_id.insert(input.id.clone(), deduped.len());
            deduped.push(ow);
        }
    }

    if !is_owner_or_admin {
        let empty = Vec::new();
        check_overwrite_delta_permissions(actor_perms, old_overwrites.unwrap_or(&empty), &deduped)?;
    }

    Ok(deduped)
}

pub(super) fn check_overwrite_delta_permissions(
    actor_perms: PermissionFlags,
    old_overwrites: &[PermissionOverwrite],
    new_overwrites: &[PermissionOverwrite],
) -> Result<(), AppError> {
    let old_by_id: HashMap<&str, &PermissionOverwrite> =
        old_overwrites.iter().map(|o| (o.id.as_str(), o)).collect();
    let new_by_id: HashMap<&str, &PermissionOverwrite> =
        new_overwrites.iter().map(|o| (o.id.as_str(), o)).collect();
    let forbidden = !actor_perms.bits();

    for ow in new_overwrites {
        let (prev_allow, prev_deny) = old_by_id
            .get(ow.id.as_str())
            .map_or((0, 0), |prev| (prev.allow, prev.deny));
        let changed_bits = (ow.allow ^ prev_allow) | (ow.deny ^ prev_deny);
        if (changed_bits & forbidden) != 0 {
            return Err(AppError::missing_permissions());
        }
    }

    for prev in old_overwrites {
        if !new_by_id.contains_key(prev.id.as_str()) && ((prev.allow | prev.deny) & forbidden) != 0
        {
            return Err(AppError::missing_permissions());
        }
    }

    Ok(())
}

fn sorted_overwrite_key(ows: &[PermissionOverwrite]) -> Vec<(u32, String, u64, u64)> {
    let mut keys: Vec<(u32, String, u64, u64)> = ows
        .iter()
        .map(|o| (o.kind, o.id.clone(), o.allow, o.deny))
        .collect();
    keys.sort();
    keys
}

pub(super) async fn propagate_category_overwrites(
    tx: &mut sqlx::Transaction<'_, MySql>,
    guild_id: &str,
    category_id: &str,
    old_category_overwrites: &[PermissionOverwrite],
    new_category_overwrites: &[PermissionOverwrite],
) -> Result<Vec<ChannelResponse>, AppError> {
    let old_key = sorted_overwrite_key(old_category_overwrites);
    let children = sqlx::query_as::<_, ChannelRow>(&format!(
        "SELECT {} FROM channels WHERE guild_id = ? AND parent_id = ?",
        ChannelRow::SELECT_COLS
    ))
    .bind(guild_id)
    .bind(category_id)
    .fetch_all(&mut **tx)
    .await?;

    if children.is_empty() {
        return Ok(Vec::new());
    }

    let has_forum_child = children.iter().any(|c| ChannelType::is_forum_like(c.kind));
    let mut tags_by_ch = if has_forum_child {
        fetch_guild_forum_tags(&mut **tx, guild_id).await?
    } else {
        HashMap::new()
    };
    let mut synced = Vec::new();
    for child in children {
        let child_ows = queries::fetch_channel_overwrites(&mut **tx, &child.id).await?;
        if sorted_overwrite_key(&child_ows) == old_key {
            replace_channel_overwrites(tx, &child.id, new_category_overwrites).await?;
            let child_tags = tags_by_ch.remove(&child.id).unwrap_or_default();
            synced.push(ChannelResponse::from_row(
                child,
                new_category_overwrites.to_vec(),
                child_tags,
            ));
        }
    }
    Ok(synced)
}

#[derive(serde::Serialize)]
struct MinimalChannelDeletePayload<'a> {
    id: &'a str,
    guild_id: &'a str,
    #[serde(rename = "type")]
    kind: u32,
}

pub(super) async fn dispatch_channel_update_with_visibility(
    state: &AppState,
    guild_id: &str,
    channel_id: &str,
    mut old_sessions: Vec<Arc<GatewaySession>>,
    updated: &ChannelResponse,
) {
    let mut new_sessions =
        permission_service::filter_sessions_for_channel_with_ctx(state, guild_id, channel_id, None)
            .await;

    if ChannelType::requires_channel_threads_capability(updated.base.kind) {
        old_sessions.retain(|s| s.has_channel_threads());
        new_sessions.retain(|s| s.has_channel_threads());
    }

    let old_ids: HashSet<String> = old_sessions.iter().map(|s| s.id.clone()).collect();
    let new_ids: HashSet<String> = new_sessions.iter().map(|s| s.id.clone()).collect();

    let update_targets: Vec<Arc<GatewaySession>> = new_sessions
        .iter()
        .filter(|s| old_ids.contains(&s.id))
        .cloned()
        .collect();
    let create_targets: Vec<Arc<GatewaySession>> = new_sessions
        .into_iter()
        .filter(|s| !old_ids.contains(&s.id))
        .collect();
    let delete_targets: Vec<Arc<GatewaySession>> = old_sessions
        .into_iter()
        .filter(|s| !new_ids.contains(&s.id))
        .collect();

    state.dispatch_to_sessions(&update_targets, events::CHANNEL_UPDATE, updated);
    state.dispatch_to_sessions(&create_targets, events::CHANNEL_CREATE, updated);
    state.dispatch_to_sessions(
        &delete_targets,
        events::CHANNEL_DELETE,
        &MinimalChannelDeletePayload {
            id: &updated.base.id,
            guild_id,
            kind: updated.base.kind,
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overwrite_delta_allows_untouched_existing_allows_and_blocks_escalation() {
        let actor = PermissionFlags::VIEW_CHANNEL | PermissionFlags::MANAGE_ROLES;
        let existing = PermissionOverwrite {
            id: "r_admin".to_string(),
            kind: OverwriteType::Role as u32,
            allow: (PermissionFlags::VIEW_CHANNEL | PermissionFlags::MANAGE_MESSAGES).bits(),
            deny: PermissionFlags::EMBED_LINKS.bits(),
        };
        let added_allowed = PermissionOverwrite {
            id: "r_mod".to_string(),
            kind: OverwriteType::Role as u32,
            allow: PermissionFlags::VIEW_CHANNEL.bits(),
            deny: 0,
        };
        assert!(
            check_overwrite_delta_permissions(
                actor,
                std::slice::from_ref(&existing),
                &[existing.clone(), added_allowed]
            )
            .is_ok()
        );

        let escalated = PermissionOverwrite {
            id: "r_mod".to_string(),
            kind: OverwriteType::Role as u32,
            allow: PermissionFlags::MANAGE_MESSAGES.bits(),
            deny: 0,
        };
        assert!(
            check_overwrite_delta_permissions(
                actor,
                std::slice::from_ref(&existing),
                &[existing.clone(), escalated]
            )
            .is_err()
        );

        let cleared_deny = PermissionOverwrite {
            id: "r_admin".to_string(),
            kind: OverwriteType::Role as u32,
            allow: existing.allow,
            deny: 0,
        };
        assert!(
            check_overwrite_delta_permissions(
                actor,
                std::slice::from_ref(&existing),
                &[cleared_deny]
            )
            .is_err()
        );

        let added_deny = PermissionOverwrite {
            id: "r_mod".to_string(),
            kind: OverwriteType::Role as u32,
            allow: 0,
            deny: PermissionFlags::MANAGE_MESSAGES.bits(),
        };
        assert!(
            check_overwrite_delta_permissions(
                actor,
                std::slice::from_ref(&existing),
                &[existing.clone(), added_deny]
            )
            .is_err()
        );

        let cleared_allow = PermissionOverwrite {
            id: "r_admin".to_string(),
            kind: OverwriteType::Role as u32,
            allow: PermissionFlags::VIEW_CHANNEL.bits(),
            deny: existing.deny,
        };
        assert!(check_overwrite_delta_permissions(actor, &[existing], &[cleared_allow]).is_err());
    }
}
