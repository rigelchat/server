use std::collections::HashMap;

use sqlx::{MySql, QueryBuilder};
use tracing::error;

use crate::AppState;
use crate::constants::flags::PermissionFlags;
use crate::constants::gateway::{
    Opcode, REQUEST_GUILD_MEMBERS_CHUNK_SIZE, REQUEST_GUILD_MEMBERS_DEFAULT_QUERY_LIMIT,
    REQUEST_GUILD_MEMBERS_FULL_LIST_LIMIT, events,
};
use crate::gateway::hub::{GuildMemberRequestLimit, now_millis};
use crate::models::gateway::events::{
    GatewayRateLimitEvent, GatewayRateLimitMeta, GuildMembersChunkEvent,
};
use crate::models::gateway::member_chunks::RequestGuildMembersCommand;
use crate::models::gateway::presence::{GatewayPresence, PresenceUser};
use crate::models::guild_member::{GuildMemberResponse, GuildMemberUserRow};
use crate::models::user::CustomStatus;
use crate::services::{permission_service, queries};
use crate::utils::validation::escape_like;

const FULL_LIST_PERMS: PermissionFlags = PermissionFlags::from_bits_truncate(
    PermissionFlags::MANAGE_ROLES.bits()
        | PermissionFlags::KICK_MEMBERS.bits()
        | PermissionFlags::BAN_MEMBERS.bits(),
);

pub(crate) fn has_full_list_permission(perms: PermissionFlags) -> bool {
    perms.contains(FULL_LIST_PERMS)
}

/// Handles Gateway Opcode 8 (`Request Guild Members`) by validating limits/permissions and
/// dispatching `GUILD_MEMBERS_CHUNK` events back to the requesting session.
pub async fn handle(session_id: &str, state: &AppState, cmd: RequestGuildMembersCommand) {
    let Some(session) = state.hub.get(session_id) else {
        return;
    };
    let Some(user_id) = session.user_id() else {
        return;
    };

    let is_bot = session.is_bot();
    if is_bot && cmd.guild_ids.len() > 1 {
        return;
    }

    let now_ms = now_millis();
    let connected_guilds: Vec<&str> = cmd
        .guild_ids
        .iter()
        .map(String::as_str)
        .filter(|gid| session.has_guild(gid))
        .collect();
    if connected_guilds.is_empty() {
        return;
    }

    let is_full_list = cmd.is_full_list();
    for guild_id in connected_guilds {
        if !state.hub.admit_member_request_account(&user_id, now_ms) {
            break;
        }
        match state
            .hub
            .admit_member_request_guild(&user_id, guild_id, is_bot, is_full_list, now_ms)
        {
            GuildMemberRequestLimit::Allowed => {}
            GuildMemberRequestLimit::GuildWindowExceeded => continue,
            GuildMemberRequestLimit::BotFullListCooldown { retry_after_ms } => {
                session.dispatch(
                    events::RATE_LIMITED,
                    GatewayRateLimitEvent {
                        opcode: Opcode::RequestGuildMembers as u8,
                        retry_after: (retry_after_ms as f64) / 1000.0,
                        meta: GatewayRateLimitMeta {
                            guild_id: guild_id.to_string(),
                            nonce: cmd.nonce.clone(),
                        },
                    },
                );
                continue;
            }
        }

        if !is_bot && is_full_list {
            match permission_service::compute_guild_permissions(state, guild_id, &user_id).await {
                Ok(perms) if has_full_list_permission(perms) => {}
                Ok(_) => continue,
                Err(err) => {
                    error!(
                        error = %err,
                        guild_id = %guild_id,
                        "Failed to compute permissions for REQUEST_GUILD_MEMBERS"
                    );
                    continue;
                }
            }
        }

        let members = match fetch_matching_members(state, guild_id, &cmd).await {
            Ok(rows) => rows,
            Err(err) => {
                error!(
                    error = %err,
                    guild_id = %guild_id,
                    "Failed to fetch members for REQUEST_GUILD_MEMBERS"
                );
                continue;
            }
        };

        let live_presences = cmd
            .presences
            .then(|| state.hub.guild_live_presences(guild_id));
        let chunks = slice_member_chunks(&members);
        let chunk_count = chunks.len();

        for (chunk_index, chunk_members) in chunks.into_iter().enumerate() {
            let chunk_presences = live_presences
                .as_ref()
                .and_then(|live| build_chunk_presences(chunk_members, live));

            session.dispatch(
                events::GUILD_MEMBERS_CHUNK,
                GuildMembersChunkEvent {
                    guild_id,
                    members: chunk_members,
                    chunk_index,
                    chunk_count,
                    presences: chunk_presences,
                    nonce: cmd.nonce.as_deref(),
                },
            );
        }
    }
}

fn slice_member_chunks(members: &[GuildMemberResponse]) -> Vec<&[GuildMemberResponse]> {
    if members.is_empty() {
        vec![&[]]
    } else {
        members.chunks(REQUEST_GUILD_MEMBERS_CHUNK_SIZE).collect()
    }
}

fn build_chunk_presences(
    chunk_members: &[GuildMemberResponse],
    live: &HashMap<String, (&'static str, bool, bool, Option<CustomStatus>)>,
) -> Option<Vec<GatewayPresence>> {
    let visible: Vec<GatewayPresence> = chunk_members
        .iter()
        .filter_map(|m| {
            let (status, afk, mobile, custom_status) = live.get(&m.user.id)?;
            if *status == "offline" {
                return None;
            }
            Some(GatewayPresence {
                user: PresenceUser::Partial(m.user.clone()),
                status: (*status).to_string(),
                mobile: *mobile,
                afk: *afk,
                custom_status: custom_status.clone(),
                guild_id: None,
            })
        })
        .collect();
    (!visible.is_empty()).then_some(visible)
}

async fn fetch_matching_members(
    state: &AppState,
    guild_id: &str,
    cmd: &RequestGuildMembersCommand,
) -> Result<Vec<GuildMemberResponse>, crate::error::AppError> {
    let mut qb = QueryBuilder::<MySql>::new(GuildMemberUserRow::SELECT_FROM);
    qb.push(" WHERE gm.guild_id = ");
    qb.push_bind(guild_id);

    if cmd.has_explicit_user_ids {
        if cmd.user_ids.is_empty() {
            return Ok(Vec::new());
        }
        qb.push(" AND gm.user_id IN (");
        let mut sep = qb.separated(", ");
        for uid in &cmd.user_ids {
            sep.push_bind(uid);
        }
        qb.push(") ORDER BY CAST(gm.user_id AS UNSIGNED) ASC");
    } else if cmd.query.is_empty() {
        let limit = if cmd.limit == 0 {
            REQUEST_GUILD_MEMBERS_FULL_LIST_LIMIT
        } else {
            cmd.limit
        };
        qb.push(" ORDER BY gm.joined_at ASC, CAST(gm.user_id AS UNSIGNED) ASC LIMIT ");
        qb.push_bind(limit as u64);
    } else {
        let limit = if cmd.limit == 0 {
            REQUEST_GUILD_MEMBERS_DEFAULT_QUERY_LIMIT
        } else {
            cmd.limit
        };
        let prefix = format!("{}%", escape_like(&cmd.query.to_lowercase()));
        qb.push(" AND (LOWER(COALESCE(gm.nick, '')) LIKE ");
        qb.push_bind(prefix.clone());
        qb.push(" ESCAPE '!' OR LOWER(COALESCE(u.global_name, '')) LIKE ");
        qb.push_bind(prefix.clone());
        qb.push(" ESCAPE '!' OR LOWER(u.username) LIKE ");
        qb.push_bind(prefix.clone());
        qb.push(" ESCAPE '!') ORDER BY CASE WHEN LOWER(COALESCE(gm.nick, '')) LIKE ");
        qb.push_bind(prefix.clone());
        qb.push(" ESCAPE '!' THEN 0 WHEN LOWER(COALESCE(u.global_name, '')) LIKE ");
        qb.push_bind(prefix);
        qb.push(
            " ESCAPE '!' THEN 1 ELSE 2 END ASC, gm.joined_at ASC, CAST(gm.user_id AS UNSIGNED) ASC LIMIT ",
        );
        qb.push_bind(limit as u64);
    }

    let rows: Vec<GuildMemberUserRow> = qb.build_query_as().fetch_all(&state.db).await?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }

    let user_ids: Vec<String> = rows.iter().map(|r| r.user_id.clone()).collect();
    let mut roles_by_user =
        queries::fetch_member_roles_for_users(&state.db, guild_id, &user_ids).await?;

    let settings = state.settings();
    Ok(rows
        .into_iter()
        .map(|row| {
            let roles = roles_by_user.remove(&row.user_id).unwrap_or_default();
            row.into_member_response_with_settings(&settings, roles)
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::guild_member::GuildMemberFields;
    use crate::models::user::PartialUser;

    fn sample_member(id: &str) -> GuildMemberResponse {
        GuildMemberResponse {
            user: PartialUser {
                id: id.to_string(),
                username: format!("user_{id}"),
                discriminator: "0000".to_string(),
                global_name: None,
                avatar: None,
                avatar_color: None,
                bot: false,
                flags: 0,
            },
            member: GuildMemberFields::new(None, vec![], 1_700_000_000_000, None),
        }
    }

    #[test]
    fn full_list_permission_requires_all_three_moderation_bits_or_admin() {
        assert!(!has_full_list_permission(
            PermissionFlags::MANAGE_ROLES | PermissionFlags::KICK_MEMBERS
        ));
        assert!(has_full_list_permission(
            PermissionFlags::MANAGE_ROLES
                | PermissionFlags::KICK_MEMBERS
                | PermissionFlags::BAN_MEMBERS
        ));
        assert!(has_full_list_permission(PermissionFlags::all()));
    }

    #[test]
    fn slices_empty_and_multi_chunk_results_per_fluxer_spec() {
        let empty: Vec<GuildMemberResponse> = Vec::new();
        let empty_chunks = slice_member_chunks(&empty);
        assert_eq!(empty_chunks.len(), 1);
        assert!(empty_chunks[0].is_empty());

        let many: Vec<GuildMemberResponse> = (0..(REQUEST_GUILD_MEMBERS_CHUNK_SIZE + 5))
            .map(|i| sample_member(&i.to_string()))
            .collect();
        let many_chunks = slice_member_chunks(&many);
        assert_eq!(many_chunks.len(), 2);
        assert_eq!(many_chunks[0].len(), REQUEST_GUILD_MEMBERS_CHUNK_SIZE);
        assert_eq!(many_chunks[1].len(), 5);
    }

    #[test]
    fn chunk_presences_omits_offline_and_returns_none_when_empty() {
        let m1 = sample_member("1");
        let m2 = sample_member("2");
        let mut live = HashMap::new();
        live.insert("1".to_string(), ("offline", false, false, None));
        live.insert("2".to_string(), ("online", false, true, None));

        let only_offline = build_chunk_presences(std::slice::from_ref(&m1), &live);
        assert!(only_offline.is_none());

        let mixed = build_chunk_presences(&[m1, m2], &live).unwrap();
        assert_eq!(mixed.len(), 1);
        assert_eq!(mixed[0].status, "online");
        assert!(mixed[0].mobile);
    }
}
