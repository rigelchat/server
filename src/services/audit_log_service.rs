use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::Utc;
use serde::Serialize;
use serde_json::Value;
use sqlx::{MySql, MySqlPool, QueryBuilder};
use tracing::error;

use crate::AppState;
use crate::constants::audit_log::AuditLogActionType;
use crate::constants::channel::ChannelType;
use crate::constants::flags::PermissionFlags;
use crate::constants::gateway::events;
use crate::constants::limits::{
    AUDIT_LOG_RETENTION_DAYS, DEFAULT_AUDIT_LOG_LIMIT, MAX_AUDIT_LOG_LIMIT,
    MAX_AUDIT_LOG_REASON_LENGTH,
};
use crate::error::{AppError, ValidationCode};
use crate::models::audit_log::{
    AuditLogChange, AuditLogEntry, AuditLogOptions, GuildAuditLogResponse, GuildAuditLogRow,
};
use crate::models::gateway::events::GuildAuditLogEntryCreateEvent;
use crate::models::rest::audit_logs::ListAuditLogsQuery;
use crate::models::user::{PartialUser, UserRow};
use crate::services::{permission_service, thread};
use crate::utils::snowflake::{DISCORD_SNOWFLAKE, validate_snowflake_opt};

const RETENTION_SWEEP_INTERVAL_MS: u64 = 60_000;
const AUDIT_LOG_SCAN_PAGE_SIZE: u64 = 100;
static LAST_RETENTION_PURGE_MS: AtomicU64 = AtomicU64::new(0);

pub struct RecordAuditLog<'a> {
    pub guild_id: &'a str,
    pub actor_id: &'a str,
    pub action: AuditLogActionType,
    pub target_id: Option<&'a str>,
    pub reason: Option<&'a str>,
    pub options: AuditLogOptions,
    pub changes: Vec<AuditLogChange>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedAuditLogQuery {
    pub limit: u32,
    pub before: Option<u64>,
    pub after: Option<u64>,
    pub user_id: Option<String>,
    pub action_type: Option<AuditLogActionType>,
}

#[derive(Serialize)]
struct PermissionsDiff<'a> {
    added: Vec<&'a str>,
    removed: Vec<&'a str>,
}

fn is_noop_skippable(action: AuditLogActionType) -> bool {
    matches!(
        action,
        AuditLogActionType::GuildUpdate
            | AuditLogActionType::ChannelUpdate
            | AuditLogActionType::ChannelOverwriteUpdate
            | AuditLogActionType::MemberUpdate
            | AuditLogActionType::MemberRoleUpdate
            | AuditLogActionType::MemberMove
            | AuditLogActionType::RoleUpdate
            | AuditLogActionType::WebhookUpdate
            | AuditLogActionType::EmojiUpdate
            | AuditLogActionType::StickerUpdate
    )
}

fn is_guild_internal_change_key(key: &str) -> bool {
    matches!(
        key,
        "guild_id"
            | "member_count"
            | "banner_width"
            | "banner_height"
            | "splash_width"
            | "splash_height"
            | "embed_splash_width"
            | "embed_splash_height"
    )
}

fn filter_changes(action: AuditLogActionType, changes: Vec<AuditLogChange>) -> Vec<AuditLogChange> {
    changes
        .into_iter()
        .filter(|c| {
            c.key != "ip"
                && !(action == AuditLogActionType::GuildUpdate
                    && is_guild_internal_change_key(&c.key))
        })
        .collect()
}

/// Computes field-by-field audit changes preserving insertion order from snapshot pairs.
pub fn compute_snapshot_changes(
    previous: Option<&[(&str, Value)]>,
    next: Option<&[(&str, Value)]>,
) -> Vec<AuditLogChange> {
    match (previous, next) {
        (None, Some(after)) => after
            .iter()
            .map(|(key, val)| AuditLogChange {
                key: (*key).to_string(),
                old_value: None,
                new_value: Some(val.clone()),
            })
            .collect(),
        (Some(before), None) => before
            .iter()
            .map(|(key, val)| AuditLogChange {
                key: (*key).to_string(),
                old_value: Some(val.clone()),
                new_value: None,
            })
            .collect(),
        (Some(before), Some(after)) => {
            let mut changes = Vec::new();
            let mut seen = HashSet::with_capacity(before.len() + after.len());
            let before_map: HashMap<&str, &Value> = before.iter().map(|(k, v)| (*k, v)).collect();
            let after_map: HashMap<&str, &Value> = after.iter().map(|(k, v)| (*k, v)).collect();

            for &(key, ref old_val) in before {
                seen.insert(key);
                match after_map.get(key) {
                    Some(new_val) if *new_val != old_val => changes.push(AuditLogChange {
                        key: key.to_string(),
                        old_value: Some(old_val.clone()),
                        new_value: Some((*new_val).clone()),
                    }),
                    Some(_) => {}
                    None => changes.push(AuditLogChange {
                        key: key.to_string(),
                        old_value: Some(old_val.clone()),
                        new_value: None,
                    }),
                }
            }
            for &(key, ref new_val) in after {
                if seen.insert(key) && !before_map.contains_key(key) {
                    changes.push(AuditLogChange {
                        key: key.to_string(),
                        old_value: None,
                        new_value: Some(new_val.clone()),
                    });
                }
            }
            changes
        }
        (None, None) => Vec::new(),
    }
}

/// Computes `added` and `removed` permission flag names for role updates.
pub fn compute_permissions_diff(old_bits: u64, new_bits: u64) -> Value {
    let old_flags = PermissionFlags::from_bits_truncate(old_bits);
    let new_flags = PermissionFlags::from_bits_truncate(new_bits);
    let added: Vec<&str> = new_flags
        .difference(old_flags)
        .iter_names()
        .map(|(name, _)| name)
        .collect();
    let removed: Vec<&str> = old_flags
        .difference(new_flags)
        .iter_names()
        .map(|(name, _)| name)
        .collect();
    serde_json::to_value(PermissionsDiff { added, removed }).unwrap_or(Value::Null)
}

fn normalize_reason_opt(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > MAX_AUDIT_LOG_REASON_LENGTH
        || trimmed.chars().any(char::is_control)
    {
        return None;
    }
    Some(trimmed.to_string())
}

fn parse_stored_options(options_json: Option<&str>) -> Option<AuditLogOptions> {
    options_json.and_then(|s| serde_json::from_str::<AuditLogOptions>(s).ok())
}

fn parse_stored_changes(action: u32, changes_json: Option<&str>) -> Option<Vec<AuditLogChange>> {
    let parsed: Vec<AuditLogChange> = changes_json.and_then(|s| serde_json::from_str(s).ok())?;
    let parsed_action = AuditLogActionType::try_from_u32(action);
    let scrubbed: Vec<AuditLogChange> = parsed
        .into_iter()
        .filter(|c| {
            c.key != "ip"
                && !matches!(
                    parsed_action,
                    Some(AuditLogActionType::GuildUpdate) if is_guild_internal_change_key(&c.key)
                )
        })
        .collect();
    (!scrubbed.is_empty()).then_some(scrubbed)
}

fn row_to_entry(row: &GuildAuditLogRow, opts: Option<AuditLogOptions>) -> AuditLogEntry {
    let reason = normalize_reason_opt(row.reason.as_deref());
    let changes = parse_stored_changes(row.action_type, row.changes_json.as_deref());
    let options = opts.and_then(AuditLogOptions::into_public);
    AuditLogEntry {
        id: row.id.clone(),
        action_type: row.action_type,
        user_id: row.user_id.clone(),
        target_id: row.target_id.clone(),
        reason,
        options,
        changes,
    }
}

/// Records an audit log entry and dispatches `GUILD_AUDIT_LOG_ENTRY_CREATE` to authorized sessions.
/// Errors are logged and suppressed so completed guild actions are never rolled back.
pub async fn record_best_effort(state: &AppState, params: RecordAuditLog<'_>) {
    let guild_id = params.guild_id.to_string();
    let action = params.action;
    match insert_audit_log_row(&state.db, params).await {
        Ok(Some((entry, is_thread_scoped, now_ms))) => {
            permission_service::dispatch_guild_with_permission(
                state,
                &guild_id,
                PermissionFlags::VIEW_AUDIT_LOG,
                is_thread_scoped,
                events::GUILD_AUDIT_LOG_ENTRY_CREATE,
                &GuildAuditLogEntryCreateEvent {
                    guild_id: guild_id.clone(),
                    entry,
                },
            )
            .await;
            maybe_spawn_retention_sweep(state, now_ms);
        }
        Ok(None) => {}
        Err(err) => {
            error!(
                error = %err,
                guild_id = %guild_id,
                action_type = action as u32,
                "Failed to persist guild audit log entry"
            );
        }
    }
}

/// Records an audit log entry straight to MySQL for offline admin CLI/TUI actions.
pub async fn record_admin_best_effort(db: &MySqlPool, params: RecordAuditLog<'_>) {
    let guild_id = params.guild_id.to_string();
    let action = params.action;
    if let Err(err) = insert_audit_log_row(db, params).await {
        error!(
            error = %err,
            guild_id = %guild_id,
            action_type = action as u32,
            "Failed to persist admin guild audit log entry"
        );
    }
}

async fn insert_audit_log_row(
    db: &MySqlPool,
    params: RecordAuditLog<'_>,
) -> Result<Option<(AuditLogEntry, bool, u64)>, AppError> {
    let changes = filter_changes(params.action, params.changes);
    if is_noop_skippable(params.action) && changes.is_empty() {
        return Ok(None);
    }

    let now_ms = Utc::now().timestamp_millis().max(0) as u64;
    let id = DISCORD_SNOWFLAKE.generate(None).to_string();
    let reason = normalize_reason_opt(params.reason);
    let is_thread_scoped =
        params.action.is_thread_action() || params.options.thread_scoped == Some(true);

    let options_json =
        if params.options.is_empty_public() && params.options.thread_scoped != Some(true) {
            None
        } else {
            Some(
                serde_json::to_string(&params.options)
                    .map_err(|e| AppError::internal(e.to_string()))?,
            )
        };
    let changes_json = if changes.is_empty() {
        None
    } else {
        Some(serde_json::to_string(&changes).map_err(|e| AppError::internal(e.to_string()))?)
    };

    sqlx::query(
        r#"
        INSERT INTO guild_audit_logs
            (id, guild_id, user_id, target_id, action_type, reason, options_json, changes_json, created_at)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
        "#,
    )
    .bind(&id)
    .bind(params.guild_id)
    .bind(params.actor_id)
    .bind(params.target_id)
    .bind(params.action as u32)
    .bind(&reason)
    .bind(&options_json)
    .bind(&changes_json)
    .bind(now_ms)
    .execute(db)
    .await?;

    let entry = AuditLogEntry {
        id,
        action_type: params.action as u32,
        user_id: params.actor_id.to_string(),
        target_id: params.target_id.map(str::to_string),
        reason,
        options: params.options.into_public(),
        changes: (!changes.is_empty()).then_some(changes),
    };

    Ok(Some((entry, is_thread_scoped, now_ms)))
}

fn maybe_spawn_retention_sweep(state: &AppState, now_ms: u64) {
    let prev = LAST_RETENTION_PURGE_MS.load(Ordering::Relaxed);
    if now_ms.saturating_sub(prev) < RETENTION_SWEEP_INTERVAL_MS {
        return;
    }
    if LAST_RETENTION_PURGE_MS
        .compare_exchange(prev, now_ms, Ordering::Relaxed, Ordering::Relaxed)
        .is_err()
    {
        return;
    }

    let cutoff_ms = now_ms.saturating_sub(AUDIT_LOG_RETENTION_DAYS * 86_400_000);
    let db = state.db.clone();
    tokio::spawn(async move {
        if let Err(err) =
            sqlx::query("DELETE FROM guild_audit_logs WHERE created_at < ? LIMIT 1000")
                .bind(cutoff_ms)
                .execute(&db)
                .await
        {
            error!(error = %err, "Failed to sweep expired guild audit logs");
        }
    });
}

/// Validates `GET /guilds/{guild_id}/audit-logs` query filters and cursors.
pub fn validate_list_query(
    query: ListAuditLogsQuery,
    can_use_threads: bool,
) -> Result<ValidatedAuditLogQuery, AppError> {
    if query.before.is_some() && query.after.is_some() {
        return Err(AppError::validation(
            "before",
            ValidationCode::CannotSpecifyBothBeforeAndAfter,
            "Cannot specify both 'before' and 'after'.",
        ));
    }

    validate_snowflake_opt("before", query.before.as_deref())?;
    validate_snowflake_opt("after", query.after.as_deref())?;
    validate_snowflake_opt("user_id", query.user_id.as_deref())?;

    let raw_limit = query.limit.unwrap_or(DEFAULT_AUDIT_LOG_LIMIT);
    if raw_limit > MAX_AUDIT_LOG_LIMIT {
        return Err(AppError::validation(
            "limit",
            ValidationCode::ValueMustBeIntegerInRange,
            format!("Limit must be between 0 and {MAX_AUDIT_LOG_LIMIT}."),
        ));
    }

    let action_type = match query.action_type {
        Some(raw) => {
            let parsed = AuditLogActionType::try_from_u32(raw).ok_or_else(|| {
                AppError::validation(
                    "action_type",
                    ValidationCode::InvalidFormat,
                    "Invalid audit log action type.",
                )
            })?;
            if !can_use_threads && parsed.is_thread_action() {
                return Err(AppError::validation(
                    "action_type",
                    ValidationCode::InvalidFormat,
                    "Thread audit log actions are unavailable without the channel_threads capability.",
                ));
            }
            Some(parsed)
        }
        None => None,
    };

    Ok(ValidatedAuditLogQuery {
        limit: raw_limit.max(1),
        before: query.before.as_deref().and_then(|s| s.parse::<u64>().ok()),
        after: query.after.as_deref().and_then(|s| s.parse::<u64>().ok()),
        user_id: query.user_id,
        action_type,
    })
}

struct ParsedRow {
    row: GuildAuditLogRow,
    opts: Option<AuditLogOptions>,
}

async fn flush_message_delete_group(
    state: &AppState,
    guild_id: &str,
    group: Vec<ParsedRow>,
    out: &mut Vec<ParsedRow>,
) -> Result<(), AppError> {
    if group.is_empty() {
        return Ok(());
    }
    if group.len() == 1 {
        out.extend(group);
        return Ok(());
    }

    let first_user = group[0].row.user_id.clone();
    let channel_id = group[0]
        .opts
        .as_ref()
        .and_then(|o| o.channel_id.clone())
        .unwrap_or_default();
    let thread_scoped = group
        .iter()
        .any(|item| item.opts.as_ref().and_then(|o| o.thread_scoped) == Some(true));
    let created_at = group[0].row.created_at;
    let count = group.len() as u64;
    let new_opts = AuditLogOptions {
        channel_id: Some(channel_id),
        count: Some(count),
        thread_scoped: thread_scoped.then_some(true),
        ..Default::default()
    };
    let options_json =
        serde_json::to_string(&new_opts).map_err(|e| AppError::internal(e.to_string()))?;
    // Reuse the newest original snowflake ID in the DESC-ordered group so consolidation
    // preserves chronological ordering instead of jumping historical entries to the top.
    let consolidated_id = group[0].row.id.clone();

    let mut tx = state.db.begin().await?;
    let mut del_qb = QueryBuilder::<MySql>::new("DELETE FROM guild_audit_logs WHERE guild_id = ");
    del_qb.push_bind(guild_id);
    del_qb.push(" AND id IN (");
    let mut sep = del_qb.separated(", ");
    for item in &group {
        sep.push_bind(&item.row.id);
    }
    del_qb.push(")");
    let deleted = del_qb.build().execute(&mut *tx).await?;

    if deleted.rows_affected() < 2 {
        let _ = tx.rollback().await;
        out.extend(group);
        return Ok(());
    }

    sqlx::query(
        r#"
        INSERT INTO guild_audit_logs
            (id, guild_id, user_id, target_id, action_type, reason, options_json, changes_json, created_at)
        VALUES (?, ?, ?, NULL, ?, NULL, ?, NULL, ?)
        "#,
    )
    .bind(&consolidated_id)
    .bind(guild_id)
    .bind(&first_user)
    .bind(AuditLogActionType::MessageBulkDelete as u32)
    .bind(&options_json)
    .bind(created_at)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    out.push(ParsedRow {
        row: GuildAuditLogRow {
            id: consolidated_id,
            guild_id: guild_id.to_string(),
            user_id: first_user,
            target_id: None,
            action_type: AuditLogActionType::MessageBulkDelete as u32,
            reason: None,
            options_json: Some(options_json),
            changes_json: None,
            created_at,
        },
        opts: Some(new_opts),
    });

    Ok(())
}

async fn resolve_thread_gated_channels(
    state: &AppState,
    rows: &[ParsedRow],
    checked: &mut HashSet<String>,
    gated: &mut HashSet<String>,
) -> Result<(), AppError> {
    let mut candidates = Vec::new();
    for item in rows {
        let action = AuditLogActionType::try_from_u32(item.row.action_type);
        if matches!(
            action,
            Some(
                AuditLogActionType::ChannelCreate
                    | AuditLogActionType::ChannelUpdate
                    | AuditLogActionType::ChannelDelete
                    | AuditLogActionType::ChannelOverwriteCreate
                    | AuditLogActionType::ChannelOverwriteUpdate
                    | AuditLogActionType::ChannelOverwriteDelete
            )
        ) && let Some(tid) = item.row.target_id.as_deref()
            && !tid.is_empty()
            && checked.insert(tid.to_string())
        {
            candidates.push(tid.to_string());
        }
        if let Some(cid) = item.opts.as_ref().and_then(|o| o.channel_id.as_deref())
            && !cid.is_empty()
            && checked.insert(cid.to_string())
        {
            candidates.push(cid.to_string());
        }
    }

    if candidates.is_empty() {
        return Ok(());
    }

    for chunk in candidates.chunks(500) {
        let mut qb = QueryBuilder::<MySql>::new("SELECT id, type FROM channels WHERE id IN (");
        let mut sep = qb.separated(", ");
        for cid in chunk {
            sep.push_bind(cid);
        }
        qb.push(")");
        let channel_rows: Vec<(String, u32)> = qb.build_query_as().fetch_all(&state.db).await?;
        for (cid, kind) in channel_rows {
            if ChannelType::requires_channel_threads_capability(kind) {
                gated.insert(cid);
            }
        }
    }
    Ok(())
}

fn is_hidden_for_non_thread_viewer(item: &ParsedRow, gated_channels: &HashSet<String>) -> bool {
    let action = AuditLogActionType::try_from_u32(item.row.action_type);
    if action.is_some_and(AuditLogActionType::is_thread_action) {
        return true;
    }
    if item.opts.as_ref().and_then(|o| o.thread_scoped) == Some(true) {
        return true;
    }
    if let Some(kind) = item.opts.as_ref().and_then(|o| o.kind)
        && matches!(
            action,
            Some(
                AuditLogActionType::ChannelCreate
                    | AuditLogActionType::ChannelUpdate
                    | AuditLogActionType::ChannelDelete
            )
        )
        && ChannelType::requires_channel_threads_capability(kind)
    {
        return true;
    }
    if let Some(tid) = item.row.target_id.as_deref()
        && gated_channels.contains(tid)
    {
        return true;
    }
    if let Some(cid) = item.opts.as_ref().and_then(|o| o.channel_id.as_deref())
        && gated_channels.contains(cid)
    {
        return true;
    }
    false
}

fn collect_referenced_user_ids(entries: &[AuditLogEntry]) -> Vec<String> {
    let mut ids = HashSet::new();
    for entry in entries {
        ids.insert(entry.user_id.clone());
        let action = AuditLogActionType::try_from_u32(entry.action_type);
        let is_user_target = matches!(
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
        );
        if is_user_target && let Some(tid) = entry.target_id.as_deref() {
            ids.insert(tid.to_string());
        }
        if action == Some(AuditLogActionType::GuildUpdate)
            && let Some(changes) = entry.changes.as_deref()
            && let Some(owner_change) = changes.iter().find(|c| c.key == "owner_id")
            && let Some(new_owner) = owner_change.new_value.as_ref().and_then(Value::as_str)
        {
            ids.insert(new_owner.to_string());
        }
        if action == Some(AuditLogActionType::MemberBanRemove)
            && let Some(changes) = entry.changes.as_deref()
            && let Some(mod_change) = changes.iter().find(|c| c.key == "moderator_id")
            && let Some(mod_id) = mod_change.old_value.as_ref().and_then(Value::as_str)
        {
            ids.insert(mod_id.to_string());
        }
        if let Some(inviter_id) = entry.options.as_ref().and_then(|o| o.inviter_id.as_deref()) {
            ids.insert(inviter_id.to_string());
        }
        if matches!(
            action,
            Some(
                AuditLogActionType::ChannelOverwriteCreate
                    | AuditLogActionType::ChannelOverwriteUpdate
                    | AuditLogActionType::ChannelOverwriteDelete
            )
        ) && entry.options.as_ref().and_then(|o| o.kind) == Some(1)
            && let Some(uid) = entry.options.as_ref().and_then(|o| o.id.as_deref())
        {
            ids.insert(uid.to_string());
        }
    }
    let mut out: Vec<String> = ids.into_iter().collect();
    out.sort();
    out
}

async fn fetch_audit_users(
    state: &AppState,
    user_ids: &[String],
) -> Result<Vec<PartialUser>, AppError> {
    if user_ids.is_empty() {
        return Ok(Vec::new());
    }

    let non_system: Vec<&str> = user_ids
        .iter()
        .map(String::as_str)
        .filter(|id| *id != "0")
        .collect();
    let settings = state.settings();
    let mut users_by_id: HashMap<String, PartialUser> = HashMap::new();
    for chunk in non_system.chunks(500) {
        let mut qb = QueryBuilder::<MySql>::new(format!(
            "SELECT {} FROM users WHERE id IN (",
            UserRow::SELECT_COLS
        ));
        let mut sep = qb.separated(", ");
        for uid in chunk {
            sep.push_bind(*uid);
        }
        qb.push(")");
        let rows: Vec<UserRow> = qb.build_query_as().fetch_all(&state.db).await?;
        for row in rows {
            users_by_id.insert(
                row.id.clone(),
                PartialUser::from_row_with_settings(&settings, &row),
            );
        }
    }

    Ok(user_ids
        .iter()
        .map(|uid| {
            if uid == "0" {
                PartialUser::system()
            } else {
                users_by_id
                    .remove(uid)
                    .unwrap_or_else(|| PartialUser::deleted(uid.clone()))
            }
        })
        .collect())
}

/// Lists guild audit logs with 45-day retention, `MESSAGE_DELETE` consolidation, and thread gating.
pub async fn list_guild_audit_logs(
    state: &AppState,
    guild_id: &str,
    actor_id: &str,
    can_use_threads: bool,
    query: ListAuditLogsQuery,
) -> Result<GuildAuditLogResponse, AppError> {
    let params = validate_list_query(query, can_use_threads)?;
    let perms = permission_service::compute_guild_permissions(state, guild_id, actor_id).await?;
    if !perms.contains(PermissionFlags::VIEW_AUDIT_LOG) {
        return Err(AppError::missing_permissions());
    }

    let now_ms = Utc::now().timestamp_millis().max(0) as u64;
    let cutoff_ms = now_ms.saturating_sub(AUDIT_LOG_RETENTION_DAYS * 86_400_000);
    let should_batch = params.user_id.is_none() && params.action_type.is_none();
    let effective_limit = params.limit as usize;
    let scan_page_size = if should_batch || !can_use_threads {
        AUDIT_LOG_SCAN_PAGE_SIZE
    } else {
        (effective_limit as u64).min(AUDIT_LOG_SCAN_PAGE_SIZE)
    };

    const MAX_SCAN_PAGES: usize = 10;
    const MAX_PENDING_MSG_GROUP: usize = 500;

    let mut current_before = params.before;
    let mut visible_rows: Vec<ParsedRow> = Vec::with_capacity(effective_limit);
    let mut pending_msg_group: Vec<ParsedRow> = Vec::new();
    let mut checked_channels = HashSet::new();
    let mut gated_channels = HashSet::new();

    for page_idx in 0..MAX_SCAN_PAGES {
        let mut qb = QueryBuilder::<MySql>::new(format!(
            "SELECT {} FROM guild_audit_logs WHERE guild_id = ",
            GuildAuditLogRow::SELECT_COLS
        ));
        qb.push_bind(guild_id);
        qb.push(" AND created_at >= ");
        qb.push_bind(cutoff_ms);

        if let Some(ref uid) = params.user_id {
            qb.push(" AND user_id = ");
            qb.push_bind(uid);
        }
        if let Some(action) = params.action_type {
            qb.push(" AND action_type = ");
            qb.push_bind(action as u32);
        }
        if let Some(b) = current_before {
            qb.push(" AND id_num < ");
            qb.push_bind(b);
        }
        if let Some(a) = params.after {
            qb.push(" AND id_num > ");
            qb.push_bind(a);
        }
        qb.push(" ORDER BY id_num DESC LIMIT ");
        qb.push_bind(scan_page_size);

        let raw_rows: Vec<GuildAuditLogRow> = qb.build_query_as().fetch_all(&state.db).await?;
        let exhausted = (raw_rows.len() as u64) < scan_page_size || page_idx + 1 >= MAX_SCAN_PAGES;
        if let Some(last) = raw_rows.last() {
            current_before = last.id.parse::<u64>().ok();
        }

        let mut parsed: Vec<ParsedRow> = raw_rows
            .into_iter()
            .map(|row| {
                let opts = parse_stored_options(row.options_json.as_deref());
                ParsedRow { row, opts }
            })
            .collect();

        if !can_use_threads && !parsed.is_empty() {
            resolve_thread_gated_channels(
                state,
                &parsed,
                &mut checked_channels,
                &mut gated_channels,
            )
            .await?;
        }

        let mut processed_chunk = Vec::new();
        if should_batch {
            for item in parsed {
                let is_msg_delete =
                    item.row.action_type == AuditLogActionType::MessageDelete as u32;
                let chan_id = item.opts.as_ref().and_then(|o| o.channel_id.as_deref());
                if is_msg_delete && chan_id.is_some() {
                    let matches_group = pending_msg_group.first().is_some_and(|head| {
                        head.row.user_id == item.row.user_id
                            && head.opts.as_ref().and_then(|o| o.channel_id.as_deref()) == chan_id
                    });
                    if !matches_group || pending_msg_group.len() >= MAX_PENDING_MSG_GROUP {
                        let flushed = std::mem::take(&mut pending_msg_group);
                        flush_message_delete_group(state, guild_id, flushed, &mut processed_chunk)
                            .await?;
                    }
                    pending_msg_group.push(item);
                } else {
                    let flushed = std::mem::take(&mut pending_msg_group);
                    flush_message_delete_group(state, guild_id, flushed, &mut processed_chunk)
                        .await?;
                    processed_chunk.push(item);
                }
            }
            if exhausted && !pending_msg_group.is_empty() {
                let flushed = std::mem::take(&mut pending_msg_group);
                flush_message_delete_group(state, guild_id, flushed, &mut processed_chunk).await?;
            }
        } else {
            processed_chunk.append(&mut parsed);
        }

        for item in processed_chunk {
            if !can_use_threads && is_hidden_for_non_thread_viewer(&item, &gated_channels) {
                continue;
            }
            visible_rows.push(item);
            if visible_rows.len() >= effective_limit {
                break;
            }
        }

        if visible_rows.len() >= effective_limit || exhausted {
            break;
        }
    }

    let entries: Vec<AuditLogEntry> = visible_rows
        .iter()
        .map(|item| row_to_entry(&item.row, item.opts.clone()))
        .collect();
    let user_ids = collect_referenced_user_ids(&entries);
    let users = fetch_audit_users(state, &user_ids).await?;

    let threads = if can_use_threads {
        let mut thread_ids = Vec::new();
        let mut seen = HashSet::new();
        for entry in &entries {
            if AuditLogActionType::try_from_u32(entry.action_type)
                .is_some_and(AuditLogActionType::is_thread_action)
                && let Some(tid) = entry.target_id.as_deref()
                && seen.insert(tid.to_string())
            {
                thread_ids.push(tid.to_string());
            }
        }
        let mut map = thread::fetch_threads_for_messages(state, &thread_ids, actor_id).await?;
        let ordered: Vec<_> = thread_ids
            .into_iter()
            .filter_map(|tid| map.remove(&tid))
            .collect();
        Some(ordered)
    } else {
        None
    };

    Ok(GuildAuditLogResponse {
        audit_log_entries: entries,
        users,
        webhooks: Vec::new(),
        threads,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_audit_log_query_cursors_and_limits() {
        let defaults = validate_list_query(ListAuditLogsQuery::default(), true).unwrap();
        assert_eq!(defaults.limit, DEFAULT_AUDIT_LOG_LIMIT);

        let zero_clamps_to_one = validate_list_query(
            ListAuditLogsQuery {
                limit: Some(0),
                ..Default::default()
            },
            true,
        )
        .unwrap();
        assert_eq!(zero_clamps_to_one.limit, 1);

        assert!(
            validate_list_query(
                ListAuditLogsQuery {
                    before: Some("100".to_string()),
                    after: Some("90".to_string()),
                    ..Default::default()
                },
                true,
            )
            .is_err()
        );

        assert!(
            validate_list_query(
                ListAuditLogsQuery {
                    limit: Some(MAX_AUDIT_LOG_LIMIT + 1),
                    ..Default::default()
                },
                true,
            )
            .is_err()
        );

        // Action 21 (MEMBER_PRUNE) is accepted even though never recorded.
        let prune = validate_list_query(
            ListAuditLogsQuery {
                action_type: Some(21),
                ..Default::default()
            },
            false,
        )
        .unwrap();
        assert_eq!(prune.action_type, Some(AuditLogActionType::MemberPrune));

        // Thread actions require channel_threads capability.
        assert!(
            validate_list_query(
                ListAuditLogsQuery {
                    action_type: Some(AuditLogActionType::ThreadCreate as u32),
                    ..Default::default()
                },
                false,
            )
            .is_err()
        );
        assert!(
            validate_list_query(
                ListAuditLogsQuery {
                    action_type: Some(AuditLogActionType::ThreadCreate as u32),
                    ..Default::default()
                },
                true,
            )
            .is_ok()
        );
    }

    #[test]
    fn computes_snapshot_changes_and_permissions_diff_cleanly() {
        let before = vec![
            ("name", Value::String("Old".to_string())),
            ("color", Value::from(0)),
            ("hoist", Value::Bool(false)),
        ];
        let after = vec![
            ("name", Value::String("New".to_string())),
            ("color", Value::from(0)),
            ("hoist", Value::Bool(true)),
        ];
        let changes = compute_snapshot_changes(Some(&before), Some(&after));
        assert_eq!(
            changes,
            vec![
                AuditLogChange {
                    key: "name".to_string(),
                    old_value: Some(Value::String("Old".to_string())),
                    new_value: Some(Value::String("New".to_string())),
                },
                AuditLogChange {
                    key: "hoist".to_string(),
                    old_value: Some(Value::Bool(false)),
                    new_value: Some(Value::Bool(true)),
                },
            ]
        );

        let diff = compute_permissions_diff(
            PermissionFlags::SEND_MESSAGES.bits(),
            PermissionFlags::MANAGE_MESSAGES.bits(),
        );
        assert_eq!(diff["added"], serde_json::json!(["MANAGE_MESSAGES"]));
        assert_eq!(diff["removed"], serde_json::json!(["SEND_MESSAGES"]));

        let created = compute_snapshot_changes(None, Some(&after));
        assert_eq!(created.len(), 3);
        assert!(
            created
                .iter()
                .all(|c| c.old_value.is_none() && c.new_value.is_some())
        );

        let deleted = compute_snapshot_changes(Some(&before), None);
        assert_eq!(deleted.len(), 3);
        assert!(
            deleted
                .iter()
                .all(|c| c.old_value.is_some() && c.new_value.is_none())
        );

        let with_null_prev = vec![("topic", Value::Null)];
        let with_null_next = vec![("topic", Value::String("Welcome".to_string()))];
        let null_diff = compute_snapshot_changes(Some(&with_null_prev), Some(&with_null_next));
        assert_eq!(
            null_diff,
            vec![AuditLogChange {
                key: "topic".to_string(),
                old_value: Some(Value::Null),
                new_value: Some(Value::String("Welcome".to_string())),
            }]
        );
    }

    #[test]
    fn noop_check_skips_internal_only_guild_updates() {
        let raw = vec![AuditLogChange {
            key: "member_count".to_string(),
            old_value: Some(Value::from(1)),
            new_value: Some(Value::from(2)),
        }];
        assert!(filter_changes(AuditLogActionType::GuildUpdate, raw).is_empty());
        assert!(is_noop_skippable(AuditLogActionType::GuildUpdate));
        assert!(!is_noop_skippable(AuditLogActionType::MemberKick));
    }
}
