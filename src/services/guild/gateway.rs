use std::collections::{HashMap, HashSet};

use sqlx::{FromRow, MySql, QueryBuilder};

use crate::AppState;
use crate::constants::channel::ChannelType;
use crate::constants::flags::PermissionFlags;
use crate::constants::gateway::{LARGE_GUILD_THRESHOLD, READY_MAX_PRESENCES, events};
use crate::error::AppError;
use crate::models::channel::{
    ChannelOverwriteRow, ChannelResponse, ChannelRow, ForumTag, ForumTagRow, PermissionOverwrite,
};
use crate::models::emoji::GuildEmoji;
use crate::models::gateway::presence::{GatewayPresence, PresenceUser};
use crate::models::guild::{GatewayGuild, Guild, GuildRow};
use crate::models::guild_member::{
    GatewayGuildMember, GuildMemberFields, GuildMemberResponse, GuildMemberRow, GuildMemberUserRef,
    GuildMemberUserRow,
};
use crate::models::role::{Role, RolePerm, RoleRow};
use crate::models::sticker::GuildSticker;
use crate::services::{emoji_service, entitlement_service, permission_service, sticker_service};

#[derive(FromRow)]
struct GuildRoleBatchRow {
    guild_id: String,
    id: String,
    position: u32,
    name: String,
    color: u32,
    hoist_position: Option<i32>,
    icon: Option<String>,
    unicode_emoji: Option<String>,
    hoist: bool,
    mentionable: bool,
    permissions: u64,
}

#[derive(FromRow)]
struct SelfMemberBatchRow {
    guild_id: String,
    joined_at: u64,
    nick: Option<String>,
    avatar: Option<String>,
    banner: Option<String>,
    accent_color: Option<u32>,
    communication_disabled_until: Option<u64>,
}

struct GuildsBaseData {
    guilds: Vec<GuildRow>,
    channels_by_guild: HashMap<String, Vec<ChannelResponse>>,
    roles_by_guild: HashMap<String, Vec<Role>>,
    role_perms_by_guild: HashMap<String, Vec<RolePerm>>,
    emojis_by_guild: HashMap<String, Vec<GuildEmoji>>,
    stickers_by_guild: HashMap<String, Vec<GuildSticker>>,
    online_counts: HashMap<String, u64>,
}

async fn load_guilds_base_data(
    state: &AppState,
    guild_ids: &[String],
) -> Result<GuildsBaseData, AppError> {
    if guild_ids.is_empty() {
        return Ok(GuildsBaseData {
            guilds: vec![],
            channels_by_guild: HashMap::new(),
            roles_by_guild: HashMap::new(),
            role_perms_by_guild: HashMap::new(),
            emojis_by_guild: HashMap::new(),
            stickers_by_guild: HashMap::new(),
            online_counts: HashMap::new(),
        });
    }

    let mut gqb = QueryBuilder::<MySql>::new("SELECT * FROM guilds WHERE id IN (");
    let mut sep = gqb.separated(", ");
    for gid in guild_ids {
        sep.push_bind(gid);
    }
    gqb.push(") ORDER BY CAST(id AS UNSIGNED) ASC");
    let guilds = gqb
        .build_query_as::<GuildRow>()
        .fetch_all(&state.db)
        .await?;

    if guilds.is_empty() {
        return Ok(GuildsBaseData {
            guilds: vec![],
            channels_by_guild: HashMap::new(),
            roles_by_guild: HashMap::new(),
            role_perms_by_guild: HashMap::new(),
            emojis_by_guild: HashMap::new(),
            stickers_by_guild: HashMap::new(),
            online_counts: HashMap::new(),
        });
    }

    let mut cqb = QueryBuilder::<MySql>::new(format!(
        "SELECT {} FROM channels WHERE guild_id IN (",
        ChannelRow::SELECT_COLS
    ));
    let mut sep = cqb.separated(", ");
    for g in &guilds {
        sep.push_bind(&g.id);
    }
    cqb.push(") AND type NOT IN (10, 11, 12) ORDER BY position ASC");
    let channel_rows = cqb
        .build_query_as::<ChannelRow>()
        .fetch_all(&state.db)
        .await?;

    let mut overwrites_by_channel: HashMap<String, Vec<PermissionOverwrite>> = HashMap::new();
    if !channel_rows.is_empty() {
        let mut oqb = QueryBuilder::<MySql>::new(
            "SELECT o.channel_id, o.type, o.target_id, o.allow, o.deny FROM channel_permission_overwrites o INNER JOIN channels c ON c.id = o.channel_id WHERE c.guild_id IN (",
        );
        let mut sep = oqb.separated(", ");
        for g in &guilds {
            sep.push_bind(&g.id);
        }
        oqb.push(")");
        let overwrite_rows = oqb
            .build_query_as::<ChannelOverwriteRow>()
            .fetch_all(&state.db)
            .await?;

        for ow in overwrite_rows {
            overwrites_by_channel
                .entry(ow.channel_id.clone())
                .or_default()
                .push(PermissionOverwrite::from(ow));
        }
    }

    let mut tags_by_channel: HashMap<String, Vec<ForumTag>> = HashMap::new();
    if !channel_rows.is_empty() {
        let mut tqb = QueryBuilder::<MySql>::new(
            "SELECT t.id, t.channel_id, t.name, t.moderated, t.emoji_id, t.emoji_name FROM forum_tags t INNER JOIN channels c ON c.id = t.channel_id WHERE c.guild_id IN (",
        );
        let mut sep = tqb.separated(", ");
        for g in &guilds {
            sep.push_bind(&g.id);
        }
        tqb.push(") ORDER BY t.position ASC, CAST(t.id AS UNSIGNED) ASC");
        let tag_rows = tqb
            .build_query_as::<ForumTagRow>()
            .fetch_all(&state.db)
            .await?;
        for t in tag_rows {
            tags_by_channel
                .entry(t.channel_id.clone())
                .or_default()
                .push(ForumTag::from(t));
        }
    }

    let mut channels_by_guild: HashMap<String, Vec<ChannelResponse>> = HashMap::new();
    for ch in channel_rows {
        let gid = ch.guild_id.clone();
        let ows = overwrites_by_channel.remove(&ch.id).unwrap_or_default();
        let tags = tags_by_channel.remove(&ch.id).unwrap_or_default();
        channels_by_guild
            .entry(gid)
            .or_default()
            .push(ChannelResponse::from_row(ch, ows, tags));
    }

    let mut rqb = QueryBuilder::<MySql>::new(
        "SELECT guild_id, id, position, name, color, hoist_position, icon, unicode_emoji, hoist, mentionable, permissions FROM roles WHERE guild_id IN (",
    );
    let mut sep = rqb.separated(", ");
    for g in &guilds {
        sep.push_bind(&g.id);
    }
    rqb.push(") ORDER BY position DESC, CAST(id AS UNSIGNED) DESC");
    let role_rows = rqb
        .build_query_as::<GuildRoleBatchRow>()
        .fetch_all(&state.db)
        .await?;

    let mut roles_by_guild: HashMap<String, Vec<Role>> = HashMap::new();
    let mut role_perms_by_guild: HashMap<String, Vec<RolePerm>> = HashMap::new();
    for r in role_rows {
        role_perms_by_guild
            .entry(r.guild_id.clone())
            .or_default()
            .push(RolePerm {
                id: r.id.clone(),
                permissions: r.permissions,
            });
        roles_by_guild
            .entry(r.guild_id)
            .or_default()
            .push(Role::from(RoleRow {
                id: r.id,
                position: r.position,
                name: r.name,
                color: r.color,
                hoist_position: r.hoist_position,
                icon: r.icon,
                unicode_emoji: r.unicode_emoji,
                hoist: r.hoist,
                mentionable: r.mentionable,
                permissions: r.permissions,
            }));
    }

    let loaded_guild_ids: Vec<String> = guilds.iter().map(|g| g.id.clone()).collect();
    let emojis_by_guild = emoji_service::fetch_guild_emojis_batch(state, &loaded_guild_ids).await?;
    let stickers_by_guild =
        sticker_service::fetch_guild_stickers_batch(state, &loaded_guild_ids).await?;
    let online_counts = state.hub.count_guilds_online(guild_ids);

    Ok(GuildsBaseData {
        guilds,
        channels_by_guild,
        roles_by_guild,
        role_perms_by_guild,
        emojis_by_guild,
        stickers_by_guild,
        online_counts,
    })
}

pub async fn build_gateway_guilds_batch(
    state: &AppState,
    guild_ids: &[String],
    user_id: &str,
    can_use_threads: bool,
    is_bot: bool,
) -> Result<Vec<GatewayGuild>, AppError> {
    let mut base = load_guilds_base_data(state, guild_ids).await?;
    if base.guilds.is_empty() {
        return Ok(vec![]);
    }

    let settings = state.settings();
    let self_entitlement =
        entitlement_service::fetch_user_entitlement(&state.db, &settings, user_id).await?;

    let mut mqb = QueryBuilder::<MySql>::new(
        "SELECT guild_id, joined_at, nick, avatar, banner, accent_color, communication_disabled_until FROM guild_members WHERE user_id = ",
    );
    mqb.push_bind(user_id);
    mqb.push(" AND guild_id IN (");
    let mut sep = mqb.separated(", ");
    for g in &base.guilds {
        sep.push_bind(&g.id);
    }
    mqb.push(")");
    let self_rows = mqb
        .build_query_as::<SelfMemberBatchRow>()
        .fetch_all(&state.db)
        .await?;

    let mut self_members: HashMap<String, GuildMemberRow> = HashMap::with_capacity(self_rows.len());
    for r in self_rows {
        self_members.insert(
            r.guild_id,
            GuildMemberRow {
                joined_at: r.joined_at,
                nick: r.nick,
                avatar: r.avatar,
                banner: r.banner,
                accent_color: r.accent_color,
                communication_disabled_until: r.communication_disabled_until,
            },
        );
    }

    let mut mrqb = QueryBuilder::<MySql>::new(
        "SELECT guild_id, role_id FROM guild_member_roles WHERE user_id = ",
    );
    mrqb.push_bind(user_id);
    mrqb.push(" AND role_id != guild_id AND guild_id IN (");
    let mut sep = mrqb.separated(", ");
    for g in &base.guilds {
        sep.push_bind(&g.id);
    }
    mrqb.push(")");
    let role_rows: Vec<(String, String)> = mrqb.build_query_as().fetch_all(&state.db).await?;

    let mut self_roles: HashMap<String, Vec<String>> = HashMap::new();
    for (gid, rid) in role_rows {
        self_roles.entry(gid).or_default().push(rid);
    }

    let mut cqb = QueryBuilder::<MySql>::new(
        "SELECT guild_id, COUNT(*) AS cnt FROM guild_members WHERE guild_id IN (",
    );
    let mut sep = cqb.separated(", ");
    for g in &base.guilds {
        sep.push_bind(&g.id);
    }
    cqb.push(") GROUP BY guild_id");
    let count_rows: Vec<(String, i64)> = cqb.build_query_as().fetch_all(&state.db).await?;
    let member_counts: HashMap<String, i64> = count_rows.into_iter().collect();

    let mut out = Vec::with_capacity(base.guilds.len());
    for guild in base.guilds {
        let Some(member) = self_members.remove(&guild.id) else {
            continue;
        };
        let mut roles = base.roles_by_guild.remove(&guild.id).unwrap_or_default();
        let role_perms = base
            .role_perms_by_guild
            .remove(&guild.id)
            .unwrap_or_default();
        if !can_use_threads {
            let mask = !PermissionFlags::THREAD_GATED_BITS.bits();
            for r in &mut roles {
                r.permissions &= mask;
            }
        }
        let member_roles = self_roles.remove(&guild.id).unwrap_or_default();
        let all_channels = base.channels_by_guild.remove(&guild.id).unwrap_or_default();
        let mut channels = permission_service::filter_visible_channels_with_context(
            &guild.owner_id,
            &guild.id,
            user_id,
            &role_perms,
            &member_roles,
            all_channels,
        );
        if !can_use_threads {
            channels.retain(|c| !ChannelType::is_forum_like(c.base.kind));
            for c in &mut channels {
                c.strip_thread_fields();
            }
        }
        let threads = if can_use_threads {
            Some(
                crate::services::thread::fetch_guild_ready_threads(
                    state, &guild.id, user_id, is_bot,
                )
                .await?,
            )
        } else {
            None
        };
        let member_count = member_counts.get(&guild.id).copied().unwrap_or(1).max(1) as u64;
        let online_count = base.online_counts.get(&guild.id).copied().unwrap_or(0);
        let emojis = base.emojis_by_guild.remove(&guild.id).unwrap_or_default();
        let stickers = base.stickers_by_guild.remove(&guild.id).unwrap_or_default();

        let (member_avatar, member_banner, member_accent_color) = self_entitlement
            .map(|ent| {
                ent.visible_guild_profile(
                    member.avatar.as_deref(),
                    member.banner.as_deref(),
                    member.accent_color,
                )
            })
            .unwrap_or((None, None, None));

        out.push(GatewayGuild {
            id: guild.id.clone(),
            joined_at: member.joined_at,
            member_count,
            online_count,
            channels,
            roles,
            members: vec![GatewayGuildMember {
                user: GuildMemberUserRef {
                    id: user_id.to_string(),
                },
                member: GuildMemberFields::new(
                    member.nick,
                    member_roles,
                    member.joined_at,
                    member.communication_disabled_until,
                )
                .with_guild_profile(
                    member_avatar,
                    member_banner,
                    member_accent_color,
                ),
            }],
            emojis,
            stickers,
            presences: vec![],
            voice_states: vec![],
            threads,
            properties: Guild::from_row_with_settings(&settings, guild),
        });
    }

    Ok(out)
}

async fn build_full_gateway_guilds_batch(
    state: &AppState,
    guild_ids: &[String],
    user_id: &str,
    can_use_threads: bool,
) -> Result<Vec<GatewayGuild<GuildMemberResponse>>, AppError> {
    let mut base = load_guilds_base_data(state, guild_ids).await?;
    if base.guilds.is_empty() {
        return Ok(vec![]);
    }

    let mut cqb = QueryBuilder::<MySql>::new(
        "SELECT guild_id, COUNT(*) AS cnt FROM guild_members WHERE guild_id IN (",
    );
    let mut sep = cqb.separated(", ");
    for g in &base.guilds {
        sep.push_bind(&g.id);
    }
    cqb.push(") GROUP BY guild_id");
    let count_rows: Vec<(String, i64)> = cqb.build_query_as().fetch_all(&state.db).await?;
    let member_counts: HashMap<String, usize> = count_rows
        .into_iter()
        .map(|(gid, c)| (gid, c.max(0) as usize))
        .collect();

    let mut out = Vec::with_capacity(base.guilds.len());
    for guild in base.guilds {
        let total_members = member_counts.get(&guild.id).copied().unwrap_or(1).max(1);
        let live_presences = state.hub.guild_live_presences(&guild.id);

        let raw_members: Vec<GuildMemberUserRow> = if total_members <= LARGE_GUILD_THRESHOLD {
            sqlx::query_as::<_, GuildMemberUserRow>(&format!(
                "{} WHERE gm.guild_id = ? ORDER BY gm.joined_at ASC",
                GuildMemberUserRow::SELECT_FROM
            ))
            .bind(&guild.id)
            .fetch_all(&state.db)
            .await?
        } else {
            let mut selected_ids: Vec<&str> = Vec::with_capacity(LARGE_GUILD_THRESHOLD);
            let mut seen: HashSet<&str> = HashSet::with_capacity(LARGE_GUILD_THRESHOLD);
            selected_ids.push(user_id);
            seen.insert(user_id);
            for uid in live_presences.keys() {
                if selected_ids.len() >= LARGE_GUILD_THRESHOLD {
                    break;
                }
                if seen.insert(uid.as_str()) {
                    selected_ids.push(uid.as_str());
                }
            }
            let mut mqb = QueryBuilder::<MySql>::new(format!(
                "{} WHERE gm.guild_id = ",
                GuildMemberUserRow::SELECT_FROM
            ));
            mqb.push_bind(&guild.id);
            mqb.push(" AND gm.user_id IN (");
            let mut sep = mqb.separated(", ");
            for uid in &selected_ids {
                sep.push_bind(*uid);
            }
            mqb.push(") ORDER BY gm.joined_at ASC");
            mqb.build_query_as::<GuildMemberUserRow>()
                .fetch_all(&state.db)
                .await?
        };

        let fetched_user_ids: Vec<String> = raw_members.iter().map(|m| m.user_id.clone()).collect();
        let mut guild_member_roles = crate::services::queries::fetch_member_roles_for_users(
            &state.db,
            &guild.id,
            &fetched_user_ids,
        )
        .await?;
        let viewer_roles = guild_member_roles.get(user_id).cloned().unwrap_or_default();

        let mut roles = base.roles_by_guild.remove(&guild.id).unwrap_or_default();
        let role_perms = base
            .role_perms_by_guild
            .remove(&guild.id)
            .unwrap_or_default();
        if !can_use_threads {
            let mask = !PermissionFlags::THREAD_GATED_BITS.bits();
            for r in &mut roles {
                r.permissions &= mask;
            }
        }
        let all_channels = base.channels_by_guild.remove(&guild.id).unwrap_or_default();
        let mut channels = permission_service::filter_visible_channels_with_context(
            &guild.owner_id,
            &guild.id,
            user_id,
            &role_perms,
            &viewer_roles,
            all_channels,
        );
        if !can_use_threads {
            channels.retain(|c| !ChannelType::is_forum_like(c.base.kind));
            for c in &mut channels {
                c.strip_thread_fields();
            }
        }

        let joined_at = raw_members
            .iter()
            .find(|m| m.user_id == user_id)
            .map(|m| m.joined_at)
            .unwrap_or(guild.created_at);

        let settings = state.settings();
        let members: Vec<GuildMemberResponse> = raw_members
            .into_iter()
            .map(|m| {
                let m_roles = guild_member_roles.remove(&m.user_id).unwrap_or_default();
                m.into_member_response_with_settings(&settings, m_roles)
            })
            .collect();

        let member_count = total_members as u64;
        let online_count = base.online_counts.get(&guild.id).copied().unwrap_or(0);
        let presences: Vec<GatewayPresence> = if live_presences.is_empty() {
            vec![]
        } else {
            members
                .iter()
                .filter_map(|m| {
                    let (status, afk, mobile, custom_status) = live_presences.get(&m.user.id)?;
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
                .take(READY_MAX_PRESENCES)
                .collect()
        };

        let threads = if can_use_threads {
            Some(
                crate::services::thread::fetch_guild_ready_threads(
                    state, &guild.id, user_id, false,
                )
                .await?,
            )
        } else {
            None
        };
        let emojis = base.emojis_by_guild.remove(&guild.id).unwrap_or_default();
        let stickers = base.stickers_by_guild.remove(&guild.id).unwrap_or_default();
        let settings = state.settings();
        out.push(GatewayGuild {
            id: guild.id.clone(),
            joined_at,
            member_count,
            online_count,
            channels,
            roles,
            members,
            emojis,
            stickers,
            presences,
            voice_states: vec![],
            threads,
            properties: Guild::from_row_with_settings(&settings, guild),
        });
    }

    Ok(out)
}

pub async fn build_full_gateway_guild(
    state: &AppState,
    guild_id: &str,
    user_id: &str,
    can_use_threads: bool,
) -> Result<GatewayGuild<GuildMemberResponse>, AppError> {
    build_full_gateway_guilds_batch(state, &[guild_id.to_string()], user_id, can_use_threads)
        .await?
        .into_iter()
        .next()
        .ok_or_else(AppError::unknown_guild)
}

pub async fn dispatch_guild_create_to_user(
    state: &AppState,
    guild_id: &str,
    user_id: &str,
) -> Result<(), AppError> {
    let sessions = state.hub.sessions_for_user(user_id);
    if sessions.is_empty() {
        return Ok(());
    }

    let (thread_sessions, legacy_sessions): (Vec<_>, Vec<_>) =
        sessions.into_iter().partition(|s| s.has_channel_threads());

    let mut gateway_guild =
        build_full_gateway_guild(state, guild_id, user_id, !thread_sessions.is_empty()).await?;

    if !thread_sessions.is_empty() {
        state.dispatch_to_sessions(&thread_sessions, events::GUILD_CREATE, &gateway_guild);
    }
    if !legacy_sessions.is_empty() {
        gateway_guild.threads = None;
        let mask = !PermissionFlags::THREAD_GATED_BITS.bits();
        for r in &mut gateway_guild.roles {
            r.permissions &= mask;
        }
        gateway_guild
            .channels
            .retain(|c| !ChannelType::is_forum_like(c.base.kind));
        for c in &mut gateway_guild.channels {
            c.strip_thread_fields();
        }
        state.dispatch_to_sessions(&legacy_sessions, events::GUILD_CREATE, &gateway_guild);
    }

    Ok(())
}
