use std::collections::{HashMap, HashSet, hash_map::Entry};

use sqlx::{MySql, QueryBuilder};
use tracing::debug;

use crate::AppState;
use crate::constants::gateway::{close_codes, events};
use crate::constants::user::PresenceStatus;
use crate::gateway::hub::LivePresenceSnapshot;
use crate::models::gateway::presence::{GatewayPresence, PresenceUpdatePayload, PresenceUser};
use crate::models::gateway::ready::ClientSessionInfo;
use crate::models::user::{CustomStatus, CustomStatusInput, PartialUser, UserRow};
use crate::services::user;

pub fn combined_status<'a>(statuses: impl IntoIterator<Item = &'a str>) -> &'static str {
    let mut has_online = false;
    let mut has_idle = false;
    let mut has_invisible = false;

    for s in statuses {
        match s {
            "dnd" => return "dnd",
            "online" => has_online = true,
            "idle" => has_idle = true,
            "invisible" => has_invisible = true,
            _ => {}
        }
    }

    if has_online {
        "online"
    } else if has_idle {
        "idle"
    } else if has_invisible {
        "invisible"
    } else {
        "offline"
    }
}

pub async fn build_user_sessions(state: &AppState, user_id: &str) -> Vec<ClientSessionInfo> {
    let live: Vec<ClientSessionInfo> = state
        .hub
        .sessions_for_user(user_id)
        .into_iter()
        .map(|s| s.client_session_info())
        .collect();

    let combined = combined_status(live.iter().map(|s| s.status.as_str()));
    let all_afk = !live.is_empty() && live.iter().all(|s| s.afk);
    let any_mobile = live.iter().any(|s| s.mobile);

    let mut out = Vec::with_capacity(live.len() + 1);
    out.push(ClientSessionInfo {
        session_id: "all".to_string(),
        status: combined.to_string(),
        afk: all_afk,
        mobile: any_mobile,
    });
    out.extend(live);
    out
}

pub async fn dispatch_sessions_replace(state: &AppState, user_id: &str) {
    let list = build_user_sessions(state, user_id).await;
    state
        .dispatch_user(events::SESSIONS_REPLACE, &list, user_id)
        .await;
}

pub async fn collect_user_live_state(
    state: &AppState,
    user_id: &str,
) -> (&'static str, bool, bool) {
    state.hub.collect_user_live_state(user_id)
}

pub async fn user_public_status(state: &AppState, user_id: &str) -> &'static str {
    state.hub.collect_user_live_state(user_id).0
}

async fn fetch_partial_users_batched(
    state: &AppState,
    user_ids: &[String],
) -> HashMap<String, PartialUser> {
    if user_ids.is_empty() {
        return HashMap::new();
    }

    let settings = state.settings();
    let mut out = HashMap::with_capacity(user_ids.len());
    for chunk in user_ids.chunks(500) {
        let mut qb = QueryBuilder::<MySql>::new(format!(
            "SELECT {} FROM users WHERE id IN (",
            UserRow::SELECT_COLS
        ));
        let mut sep = qb.separated(", ");
        for uid in chunk {
            sep.push_bind(uid);
        }
        qb.push(")");

        if let Ok(rows) = qb.build_query_as::<UserRow>().fetch_all(&state.db).await {
            for row in &rows {
                out.insert(
                    row.id.clone(),
                    PartialUser::from_row_with_settings(&settings, row),
                );
            }
        }
    }
    out
}

fn build_gateway_presence(
    snap: &LivePresenceSnapshot,
    fetched_users: &HashMap<String, PartialUser>,
    guild_id: Option<&str>,
) -> GatewayPresence {
    let user = match snap
        .partial_user
        .as_ref()
        .or_else(|| fetched_users.get(&snap.user_id))
    {
        Some(u) => PresenceUser::Partial(u.clone()),
        None => PresenceUser::IdOnly {
            id: snap.user_id.clone(),
        },
    };
    GatewayPresence {
        user,
        status: snap.status.to_string(),
        mobile: snap.mobile,
        afk: snap.afk,
        custom_status: snap.custom_status.clone(),
        guild_id: guild_id.map(str::to_string),
    }
}

pub async fn build_ready_presences(
    state: &AppState,
    viewer_id: &str,
    guild_ids: &[String],
) -> Vec<GatewayPresence> {
    let snapshots = state.hub.ready_presences_for_guilds(viewer_id, guild_ids);
    if snapshots.is_empty() {
        return vec![];
    }

    let missing_ids: Vec<String> = snapshots
        .iter()
        .filter(|s| s.partial_user.is_none())
        .map(|s| s.user_id.clone())
        .collect();
    let fetched = fetch_partial_users_batched(state, &missing_ids).await;

    snapshots
        .iter()
        .map(|snap| build_gateway_presence(snap, &fetched, None))
        .collect()
}

pub async fn build_presence_payloads(
    state: &AppState,
    user_ids: &[String],
    guild_id: Option<&str>,
) -> Vec<GatewayPresence> {
    if user_ids.is_empty() {
        return vec![];
    }

    let snapshots = state.hub.presence_snapshots(user_ids);
    let missing_ids: Vec<String> = snapshots
        .iter()
        .filter(|s| s.partial_user.is_none())
        .map(|s| s.user_id.clone())
        .collect();
    let fetched = fetch_partial_users_batched(state, &missing_ids).await;

    snapshots
        .iter()
        .map(|snap| build_gateway_presence(snap, &fetched, guild_id))
        .collect()
}

pub async fn handle(session_id: &str, state: &AppState, payload: PresenceUpdatePayload) {
    let Some(session_status) = PresenceStatus::parse(&payload.status) else {
        state
            .hub
            .close_session(session_id, close_codes::DECODE_ERROR);
        return;
    };

    let parsed_custom_update: Option<Option<CustomStatus>> = match payload.custom_status {
        Some(cs_opt) => match cs_opt
            .map(CustomStatusInput::try_into_custom_status)
            .transpose()
        {
            Ok(cs) => Some(cs),
            Err(_) => return,
        },
        None => None,
    };

    let Some(session) = state.hub.get(session_id) else {
        return;
    };

    let prev_live_state = session
        .user_id()
        .map(|uid| state.hub.collect_user_live_state(&uid));
    let prev_custom_status = session
        .user_id()
        .and_then(|uid| state.hub.get_custom_status(&uid));

    let Some((user_id, guild_ids, session_changed)) =
        session.update_presence(session_status, payload.afk, payload.mobile)
    else {
        return;
    };

    debug!(
        user_id = %user_id,
        status = %payload.status,
        afk = ?payload.afk,
        "Received OP 3 PRESENCE_UPDATE"
    );

    // OP 3 only updates ephemeral session presence; persisted user_settings are
    // owned exclusively by PATCH /users/@me/settings so background handoff sessions
    // (which send status="invisible") never clobber the user's saved status.
    let custom_status = if let Some(parsed_custom) = parsed_custom_update {
        if !matches!(
            session_status,
            PresenceStatus::Invisible | PresenceStatus::Offline
        ) {
            state.hub.set_custom_status(&user_id, parsed_custom.clone());
            parsed_custom
        } else {
            prev_custom_status.clone()
        }
    } else {
        prev_custom_status.clone()
    };

    let custom_changed = custom_status != prev_custom_status;
    if !session_changed && !custom_changed {
        return;
    }

    if session_changed {
        dispatch_sessions_replace(state, &user_id).await;
    }

    let next_live_state = collect_user_live_state(state, &user_id).await;
    if prev_live_state == Some(next_live_state) && !custom_changed {
        return;
    }
    let pub_status = next_live_state.0;
    if prev_live_state.map(|s| s.0) == Some("offline") && pub_status == "offline" {
        return;
    }

    broadcast_presence(
        state,
        &user_id,
        &guild_ids,
        pub_status,
        custom_status.as_ref(),
    )
    .await;

    for gid in &guild_ids {
        if state.hub.has_member_list_subscribers(gid) {
            super::lazy_request::refresh_guild_member_lists(state, gid).await;
        }
    }
}

pub async fn broadcast_presence(
    state: &AppState,
    user_id: &str,
    guild_ids: &HashSet<String>,
    public_status: &str,
    custom_status: Option<&CustomStatus>,
) {
    if guild_ids.is_empty() {
        return;
    }

    let cached_user = match state.hub.get_cached_partial_user(user_id) {
        Some(u) => Some(u),
        None => user::get_partial_user(state, user_id).await.ok(),
    };

    broadcast_presence_with_user(
        state,
        user_id,
        guild_ids,
        public_status,
        custom_status,
        cached_user.as_ref(),
    )
    .await;
}

pub async fn broadcast_presence_with_user(
    state: &AppState,
    user_id: &str,
    guild_ids: &HashSet<String>,
    public_status: &str,
    custom_status: Option<&CustomStatus>,
    partial_user: Option<&PartialUser>,
) {
    if guild_ids.is_empty() {
        return;
    }

    let peers = state.hub.sessions_for_guilds_except(guild_ids, user_id);
    if peers.is_empty() {
        return;
    }

    let (_, afk, mobile) = collect_user_live_state(state, user_id).await;
    let custom_status = if public_status == "offline" {
        None
    } else {
        custom_status
    };

    let user = match partial_user {
        Some(u) => PresenceUser::Partial(u.clone()),
        None => PresenceUser::IdOnly {
            id: user_id.to_string(),
        },
    };
    let Ok(event_json) = serde_json::to_string(events::PRESENCE_UPDATE) else {
        return;
    };
    let mut serialized_by_guild: HashMap<String, String> = HashMap::with_capacity(guild_ids.len());

    for (peer, shared_guilds) in peers {
        if peer.ignores_event(events::PRESENCE_UPDATE) {
            continue;
        }
        for guild_id in shared_guilds {
            let data_json = match serialized_by_guild.entry(guild_id) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => {
                    let payload = GatewayPresence {
                        user: user.clone(),
                        status: public_status.to_string(),
                        mobile,
                        afk,
                        custom_status: custom_status.cloned(),
                        guild_id: Some(entry.key().clone()),
                    };
                    let Ok(s) = serde_json::to_string(&payload) else {
                        continue;
                    };
                    entry.insert(s)
                }
            };
            peer.dispatch_pre_serialized(&event_json, data_json);
        }
    }
}
