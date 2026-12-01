use std::collections::HashSet;
use std::sync::Arc;

use chrono::Utc;
use sqlx::{FromRow, MySql, QueryBuilder};

use crate::AppState;
use crate::constants::channel::ChannelType;
use crate::constants::flags::PermissionFlags;
use crate::constants::gateway::{LARGE_GUILD_THRESHOLD, events};
use crate::error::AppError;
use crate::gateway::session::GatewaySession;
use crate::models::gateway::events::TypingStartEvent;
use crate::models::rest::messages::TypingResponse;
use crate::services::permission_service::ChannelPermissionContext;
use crate::services::thread::ThreadMessageContext;
use crate::services::{member_service, permission_service, thread};
use crate::utils::snowflake::validate_snowflake;

#[derive(FromRow)]
struct TypingChannelRow {
    guild_id: String,
    #[sqlx(rename = "type")]
    channel_type: u32,
    rate_limit_per_user: u32,
}

pub(crate) fn compute_remaining_cooldown_ms(
    last_ts_ms: Option<u64>,
    rate_limit_secs: u32,
    now_ms: u64,
) -> Option<u64> {
    if rate_limit_secs == 0 {
        return None;
    }
    let last_ts = last_ts_ms?;
    let window_ms = (rate_limit_secs as u64).saturating_mul(1000);
    let elapsed = now_ms.saturating_sub(last_ts);
    (elapsed < window_ms).then(|| window_ms - elapsed)
}

pub(crate) async fn compute_message_send_cooldown_ms(
    state: &AppState,
    channel_id: &str,
    user_id: &str,
    rate_limit_per_user: u32,
    now_ms: u64,
) -> Result<Option<u64>, AppError> {
    if rate_limit_per_user == 0 {
        return Ok(None);
    }

    let window_ms = (rate_limit_per_user as u64).saturating_mul(1000);
    let cutoff_ms = now_ms.saturating_sub(window_ms);
    let last_ts: Option<u64> = sqlx::query_scalar(
        "SELECT MAX(timestamp) FROM messages WHERE channel_id = ? AND author_id = ? AND timestamp > ?",
    )
    .bind(channel_id)
    .bind(user_id)
    .bind(cutoff_ms)
    .fetch_one(&state.db)
    .await?;

    Ok(compute_remaining_cooldown_ms(
        last_ts,
        rate_limit_per_user,
        now_ms,
    ))
}

async fn fetch_thread_member_ids(
    state: &AppState,
    thread_id: &str,
    user_ids: &[String],
) -> Result<HashSet<String>, AppError> {
    let mut members = HashSet::new();
    for chunk in user_ids.chunks(500) {
        let mut qb =
            QueryBuilder::<MySql>::new("SELECT user_id FROM thread_members WHERE thread_id = ");
        qb.push_bind(thread_id);
        qb.push(" AND user_id IN (");
        let mut sep = qb.separated(", ");
        for uid in chunk {
            sep.push_bind(uid);
        }
        qb.push(")");

        let rows: Vec<String> = qb.build_query_scalar().fetch_all(&state.db).await?;
        members.extend(rows);
    }
    Ok(members)
}

async fn is_large_guild_for_typing(
    state: &AppState,
    guild_id: &str,
    sessions: &[Arc<GatewaySession>],
) -> bool {
    let needs_size_check = sessions
        .iter()
        .any(|s| s.needs_guild_size_for_typing(guild_id));
    if !needs_size_check {
        return false;
    }

    if let Some(cached) = state.caches.guild_sizes.get(guild_id) {
        return cached > LARGE_GUILD_THRESHOLD;
    }

    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM guild_members WHERE guild_id = ?")
        .bind(guild_id)
        .fetch_one(&state.db)
        .await
        .unwrap_or(0);
    let count_usize = count.max(0) as usize;
    state
        .caches
        .guild_sizes
        .insert(guild_id.to_string(), count_usize);
    count_usize > LARGE_GUILD_THRESHOLD
}

async fn resolve_thread_typing_sessions(
    state: &AppState,
    guild_id: &str,
    thread_id: &str,
    thread_ctx: &ThreadMessageContext,
    sessions: Vec<Arc<GatewaySession>>,
) -> Vec<Arc<GatewaySession>> {
    let pre_filtered: Vec<Arc<GatewaySession>> = sessions
        .into_iter()
        .filter(|s| {
            !s.ignores_event(events::TYPING_START)
                && s.has_channel_threads()
                && (s.is_bot() || s.typing_override(guild_id) != Some(false))
        })
        .collect();
    if pre_filtered.is_empty() {
        return Vec::new();
    }

    let unique_user_ids: Vec<String> = pre_filtered
        .iter()
        .filter_map(|s| s.user_id())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let thread_member_ids = match fetch_thread_member_ids(state, thread_id, &unique_user_ids).await
    {
        Ok(ids) => ids,
        Err(err) => {
            tracing::error!(error = %err, thread_id = %thread_id, "Failed to load thread members for typing dispatch");
            return Vec::new();
        }
    };

    let subscribed: Vec<Arc<GatewaySession>> = pre_filtered
        .into_iter()
        .filter(|s| {
            let is_member = s
                .user_id()
                .is_some_and(|uid| thread_member_ids.contains(&uid));
            s.receives_thread_typing(guild_id, thread_id, is_member)
        })
        .collect();
    if subscribed.is_empty() {
        return Vec::new();
    }

    let perms_by_user = permission_service::compute_sessions_channel_permissions_with_ctx(
        state,
        guild_id,
        &thread_ctx.row.parent_id,
        None,
        &subscribed,
    )
    .await;
    let is_private = thread_ctx.row.kind == ChannelType::PrivateThread as u32;

    subscribed
        .into_iter()
        .filter(|s| {
            s.user_id().is_some_and(|uid| {
                let perms = perms_by_user
                    .get(&uid)
                    .copied()
                    .unwrap_or_else(PermissionFlags::empty);
                perms.contains(PermissionFlags::VIEW_CHANNEL)
                    && (!is_private
                        || thread_member_ids.contains(&uid)
                        || perms.contains(PermissionFlags::MANAGE_THREADS))
            })
        })
        .collect()
}

async fn resolve_channel_typing_sessions(
    state: &AppState,
    guild_id: &str,
    channel_id: &str,
    perm_ctx: Option<&ChannelPermissionContext>,
    sessions: Vec<Arc<GatewaySession>>,
) -> Vec<Arc<GatewaySession>> {
    let is_large = is_large_guild_for_typing(state, guild_id, &sessions).await;
    let subscribed: Vec<Arc<GatewaySession>> = sessions
        .into_iter()
        .filter(|s| s.receives_guild_typing(guild_id, is_large))
        .collect();
    if subscribed.is_empty() {
        return Vec::new();
    }

    let perms_by_user = permission_service::compute_sessions_channel_permissions_with_ctx(
        state,
        guild_id,
        channel_id,
        perm_ctx,
        &subscribed,
    )
    .await;

    subscribed
        .into_iter()
        .filter(|s| {
            s.user_id().is_some_and(|uid| {
                perms_by_user
                    .get(&uid)
                    .is_some_and(|p| p.contains(PermissionFlags::VIEW_CHANNEL))
            })
        })
        .collect()
}

/// Broadcasts a `TYPING_START` event to eligible channel sessions and returns
/// any active slowmode cooldown for capable user sessions.
pub async fn indicate_typing(
    state: &AppState,
    channel_id: &str,
    user_id: &str,
    can_use_threads: bool,
    is_bot: bool,
) -> Result<Option<TypingResponse>, AppError> {
    if validate_snowflake("channel_id", channel_id).is_err() {
        return Err(AppError::unknown_channel());
    }

    let meta = sqlx::query_as::<_, TypingChannelRow>(
        "SELECT guild_id, type, rate_limit_per_user FROM channels WHERE id = ?",
    )
    .bind(channel_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(AppError::unknown_channel)?;

    if !can_use_threads && ChannelType::requires_channel_threads_capability(meta.channel_type) {
        return Err(AppError::unknown_channel());
    }

    let is_thread = ChannelType::is_thread(meta.channel_type);
    let (perm_ctx, member_roles, perms, thread_ctx) = if is_thread {
        let ctx = thread::require_thread_message_access(state, channel_id, user_id).await?;
        if !ctx
            .thread_perms
            .contains(PermissionFlags::SEND_MESSAGES_IN_THREADS)
        {
            return Err(AppError::missing_permissions());
        }
        if ctx.row.locked && !ctx.is_moderator {
            return Err(AppError::thread_locked());
        }
        let perms = ctx.thread_perms;
        (None, None, perms, Some(ctx))
    } else {
        // Verify channel visibility before channel type so outsiders cannot probe channel kinds.
        let (ctx, roles, perms) = permission_service::require_channel_permission_with_ctx(
            state,
            &meta.guild_id,
            channel_id,
            user_id,
            PermissionFlags::VIEW_CHANNEL,
        )
        .await?;
        if !ChannelType::supports_messages(meta.channel_type) {
            return Err(AppError::invalid_channel_type());
        }
        if !perms.contains(PermissionFlags::SEND_MESSAGES) {
            return Err(AppError::missing_permissions());
        }
        (ctx, roles, perms, None)
    };

    crate::services::member_service::ensure_not_timed_out(state, &meta.guild_id, user_id, perms)
        .await?;

    let now = Utc::now();
    let now_ms = now.timestamp_millis().max(0) as u64;
    let cooldown_response = if can_use_threads
        && !is_bot
        && meta.rate_limit_per_user > 0
        && !perms.contains(PermissionFlags::BYPASS_SLOWMODE)
    {
        compute_message_send_cooldown_ms(
            state,
            channel_id,
            user_id,
            meta.rate_limit_per_user,
            now_ms,
        )
        .await?
        .map(|ms| TypingResponse {
            message_send_cooldown_ms: Some(ms),
            thread_create_cooldown_ms: None,
        })
    } else {
        None
    };

    if !state.caches.typing.should_broadcast(channel_id, user_id) {
        return Ok(cooldown_response);
    }

    let guild_sessions = state.hub.sessions_for_guild(&meta.guild_id);
    if !guild_sessions.is_empty() {
        let target_sessions = match thread_ctx.as_ref() {
            Some(tctx) => {
                resolve_thread_typing_sessions(
                    state,
                    &meta.guild_id,
                    channel_id,
                    tctx,
                    guild_sessions,
                )
                .await
            }
            None => {
                resolve_channel_typing_sessions(
                    state,
                    &meta.guild_id,
                    channel_id,
                    perm_ctx.as_ref(),
                    guild_sessions,
                )
                .await
            }
        };

        if !target_sessions.is_empty() {
            let member = member_service::fetch_member_response_with_roles(
                state,
                &meta.guild_id,
                user_id,
                member_roles,
            )
            .await
            .ok();
            let event = TypingStartEvent {
                channel_id: channel_id.to_string(),
                user_id: user_id.to_string(),
                timestamp: now.timestamp().max(0) as u64,
                guild_id: Some(meta.guild_id),
                member,
            };
            state.dispatch_to_sessions(&target_sessions, events::TYPING_START, &event);
        }
    }

    Ok(cooldown_response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::guild_member::{GuildMemberFields, GuildMemberResponse};
    use crate::models::user::PartialUser;

    #[test]
    fn slowmode_cooldown_computation_handles_boundaries() {
        assert_eq!(compute_remaining_cooldown_ms(Some(1_000), 0, 1_500), None);
        assert_eq!(compute_remaining_cooldown_ms(None, 10, 1_500), None);
        assert_eq!(
            compute_remaining_cooldown_ms(Some(1_000), 10, 3_500),
            Some(7_500)
        );
        assert_eq!(compute_remaining_cooldown_ms(Some(1_000), 10, 11_000), None);
        assert_eq!(compute_remaining_cooldown_ms(Some(1_000), 10, 20_000), None);
        assert_eq!(
            compute_remaining_cooldown_ms(Some(5_000), 10, 4_000),
            Some(10_000)
        );
    }

    #[test]
    fn typing_response_and_event_serialize_per_fluxer_spec() {
        let resp = serde_json::to_value(TypingResponse {
            message_send_cooldown_ms: Some(4200),
            thread_create_cooldown_ms: None,
        })
        .unwrap();
        assert_eq!(resp, serde_json::json!({"message_send_cooldown_ms": 4200}));

        let member = GuildMemberResponse {
            user: PartialUser {
                id: "10".into(),
                username: "ada".into(),
                discriminator: "0001".into(),
                global_name: Some("Ada".into()),
                avatar: None,
                avatar_color: None,
                bot: false,
                flags: 0,
            },
            member: GuildMemberFields::new(
                Some("Ada L.".into()),
                vec!["55".into()],
                1_700_000_000_000,
                None,
            ),
        };
        let evt = serde_json::to_value(TypingStartEvent {
            channel_id: "20".into(),
            user_id: "10".into(),
            timestamp: 1_700_000_123,
            guild_id: Some("30".into()),
            member: Some(member),
        })
        .unwrap();
        assert_eq!(evt["channel_id"], "20");
        assert_eq!(evt["user_id"], "10");
        assert_eq!(evt["timestamp"], 1_700_000_123);
        assert_eq!(evt["guild_id"], "30");
        assert_eq!(evt["member"]["user"]["id"], "10");
        assert_eq!(evt["member"]["nick"], "Ada L.");
        assert_eq!(evt["member"]["roles"], serde_json::json!(["55"]));
    }
}
