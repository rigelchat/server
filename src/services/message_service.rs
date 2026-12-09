use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::Utc;
use sqlx::{FromRow, MySql, QueryBuilder};

use crate::AppState;
use crate::constants::audit_log::AuditLogActionType;
use crate::constants::channel::ChannelType;
use crate::constants::flags::{MessageFlags, PermissionFlags};
use crate::constants::gateway::events;
use crate::constants::limits::{
    DEFAULT_MESSAGES_PAGE_LIMIT, MAX_BULK_DELETE_MESSAGES, MAX_MESSAGE_LENGTH,
    MAX_MESSAGE_NONCE_LENGTH, MAX_MESSAGES_PAGE_LIMIT,
};
use crate::constants::message::MessageType;
use crate::error::{AppError, ValidationCode};
use crate::extractors::StagedAttachmentFile;
use crate::models::attachment::MessageAttachment;
use crate::models::audit_log::AuditLogOptions;
use crate::models::gateway::events::{
    GatewayMessageEvent, MessageDeleteBulkEvent, MessageDeleteEvent,
};
use crate::models::message::{Message, MessageReference, MessageReferenceType, MessageRow};
use crate::models::rest::messages::{
    BulkDeleteMessagesRequest, CreateMessageRequest, EditMessageRequest, GetMessagesQuery,
};
use crate::models::sticker::{GuildSticker, serialize_tags_json};
use crate::models::user::PartialUser;
use crate::services::{
    attachment_service::{self, EditAttachmentsPlan},
    audit_log_service, embed_service, entitlement_service, member_service, mention_service,
    permission_service, sticker_service, storage_service, thread, user,
};
use crate::utils::snowflake::{DISCORD_SNOWFLAKE, validate_snowflake};

#[derive(FromRow)]
struct ChannelMetaRow {
    guild_id: String,
    #[sqlx(rename = "type")]
    channel_type: u32,
    rate_limit_per_user: u32,
}

#[derive(FromRow)]
struct MessageMentionUserRow {
    message_id: String,
    id: String,
    username: String,
    discriminator: String,
    global_name: Option<String>,
    avatar: Option<String>,
    avatar_color: Option<u32>,
    bot: bool,
    deleted: bool,
    public_flags: u32,
    premium_flags: u32,
}

#[derive(FromRow)]
struct EditTargetRow {
    author_id: String,
    #[sqlx(rename = "type")]
    kind: u32,
    flags: u32,
    mention_everyone: bool,
    edited_timestamp: Option<u64>,
    referenced_message_id: Option<String>,
    content: Option<String>,
    embeds_json: Option<String>,
}

fn validate_message_control_chars(content: &str) -> Result<(), AppError> {
    if content
        .chars()
        .any(|c| c == '\0' || (c.is_control() && !matches!(c, '\n' | '\r' | '\t')))
    {
        return Err(AppError::validation(
            "content",
            ValidationCode::InvalidFormat,
            "Message content contains invalid control characters.",
        ));
    }
    Ok(())
}

fn validate_message_content(content: &str, max_length: usize) -> Result<(), AppError> {
    if content.trim().is_empty() {
        return Err(AppError::empty_message());
    }
    if content.chars().count() > max_length {
        return Err(AppError::validation(
            "content",
            ValidationCode::ContentExceedsMaxLength,
            format!("Text must not exceed {max_length} characters."),
        ));
    }
    validate_message_control_chars(content)
}

pub(crate) async fn resolve_user_max_message_length(
    state: &AppState,
    user_id: &str,
    content_chars: usize,
) -> Result<usize, AppError> {
    if content_chars <= MAX_MESSAGE_LENGTH {
        return Ok(MAX_MESSAGE_LENGTH);
    }
    let settings = state.settings();
    Ok(
        entitlement_service::fetch_user_entitlement(&state.db, &settings, user_id)
            .await?
            .map_or(MAX_MESSAGE_LENGTH, |ent| ent.max_message_length),
    )
}

pub(crate) async fn validate_message_content_for_user(
    state: &AppState,
    user_id: &str,
    content: &str,
    allow_empty: bool,
) -> Result<(), AppError> {
    if content.trim().is_empty() {
        if allow_empty {
            return validate_message_control_chars(content);
        }
        return Err(AppError::empty_message());
    }
    let max_length =
        resolve_user_max_message_length(state, user_id, content.chars().count()).await?;
    validate_message_content(content, max_length)
}

fn validate_nonce(raw: Option<String>) -> Result<Option<String>, AppError> {
    let Some(trimmed) = raw.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if trimmed.chars().count() > MAX_MESSAGE_NONCE_LENGTH || trimmed.chars().any(char::is_control) {
        return Err(AppError::validation(
            "nonce",
            ValidationCode::StringLengthInvalid,
            "Nonce must be between 1 and 32 characters.",
        ));
    }
    Ok(Some(trimmed))
}

fn parse_snowflake_opt(field: &str, value: Option<&str>) -> Result<Option<u64>, AppError> {
    let Some(s) = value else {
        return Ok(None);
    };
    validate_snowflake(field, s)?;
    s.parse::<u64>().map(Some).map_err(|_| {
        AppError::validation(
            field,
            ValidationCode::InvalidFormat,
            format!("Invalid snowflake for '{field}'."),
        )
    })
}

async fn get_channel_meta(state: &AppState, channel_id: &str) -> Result<ChannelMetaRow, AppError> {
    if validate_snowflake("channel_id", channel_id).is_err() {
        return Err(AppError::unknown_channel());
    }
    sqlx::query_as::<_, ChannelMetaRow>(
        "SELECT guild_id, type, rate_limit_per_user FROM channels WHERE id = ?",
    )
    .bind(channel_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(AppError::unknown_channel)
}

async fn fetch_message_row(state: &AppState, message_id: &str) -> Result<MessageRow, AppError> {
    sqlx::query_as::<_, MessageRow>(&format!("{} WHERE m.id = ?", MessageRow::SELECT_FROM))
        .bind(message_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(AppError::unknown_message)
}

pub async fn hydrate_messages(
    state: &AppState,
    rows: Vec<MessageRow>,
    viewer_id: &str,
    can_use_threads: bool,
) -> Result<Vec<Message>, AppError> {
    if rows.is_empty() {
        return Ok(Vec::new());
    }

    let ref_ids: Vec<String> = rows
        .iter()
        .filter(|r| r.kind == MessageType::Reply as u32)
        .filter_map(|r| r.referenced_message_id.clone())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();

    let ref_rows: Vec<MessageRow> = if ref_ids.is_empty() {
        Vec::new()
    } else {
        let mut qb =
            QueryBuilder::<MySql>::new(format!("{} WHERE m.id IN (", MessageRow::SELECT_FROM));
        let mut sep = qb.separated(", ");
        for id in &ref_ids {
            sep.push_bind(id);
        }
        qb.push(")");
        qb.build_query_as::<MessageRow>()
            .fetch_all(&state.db)
            .await?
    };

    let all_msg_ids: Vec<String> = rows
        .iter()
        .chain(ref_rows.iter())
        .map(|r| r.id.clone())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();

    let mut mentions_by_msg: HashMap<String, Vec<PartialUser>> = HashMap::new();
    let mut role_mentions_by_msg: HashMap<String, Vec<String>> = HashMap::new();
    let mut stickers_by_msg: HashMap<String, Vec<GuildSticker>> = HashMap::new();
    let mut attachments_by_msg: HashMap<String, Vec<MessageAttachment>> = HashMap::new();

    if !all_msg_ids.is_empty() {
        let mut mqb = QueryBuilder::<MySql>::new(
            r#"
            SELECT
                mm.message_id, u.id, u.username, u.discriminator, u.global_name,
                u.avatar, u.avatar_color, u.bot, u.deleted, u.public_flags, u.premium_flags
            FROM message_mentions mm
            INNER JOIN users u ON u.id = mm.user_id
            WHERE mm.message_id IN (
            "#,
        );
        let mut sep = mqb.separated(", ");
        for mid in &all_msg_ids {
            sep.push_bind(mid);
        }
        mqb.push(")");

        let settings = state.settings();
        let m_rows = mqb
            .build_query_as::<MessageMentionUserRow>()
            .fetch_all(&state.db)
            .await?;
        for r in m_rows {
            let user = if r.deleted {
                PartialUser::deleted(r.id)
            } else {
                PartialUser {
                    id: r.id,
                    username: r.username,
                    discriminator: r.discriminator,
                    global_name: r.global_name,
                    avatar: r.avatar,
                    avatar_color: r.avatar_color,
                    bot: r.bot,
                    flags: r.public_flags,
                }
                .with_visible_avatar(&settings, r.premium_flags)
            };
            mentions_by_msg.entry(r.message_id).or_default().push(user);
        }
        for users in mentions_by_msg.values_mut() {
            users.sort_unstable_by_key(|u| u.id.parse::<u64>().unwrap_or(0));
        }

        let mut rqb = QueryBuilder::<MySql>::new(
            "SELECT message_id, role_id FROM message_mention_roles WHERE message_id IN (",
        );
        let mut sep = rqb.separated(", ");
        for mid in &all_msg_ids {
            sep.push_bind(mid);
        }
        rqb.push(")");

        let r_rows: Vec<(String, String)> = rqb.build_query_as().fetch_all(&state.db).await?;
        for (mid, rid) in r_rows {
            role_mentions_by_msg.entry(mid).or_default().push(rid);
        }
        for roles in role_mentions_by_msg.values_mut() {
            roles.sort_unstable_by_key(|rid| rid.parse::<u64>().unwrap_or(0));
        }

        stickers_by_msg =
            sticker_service::fetch_stickers_for_messages_batch(state, &all_msg_ids).await?;
        attachments_by_msg =
            attachment_service::fetch_attachments_for_messages_batch(state, &all_msg_ids).await?;
    }

    let mut threads_by_msg = if can_use_threads {
        let thread_ids: Vec<String> = rows
            .iter()
            .chain(ref_rows.iter())
            .filter(|r| (r.flags & MessageFlags::HAS_THREAD.bits()) != 0)
            .map(|r| r.id.clone())
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        if thread_ids.is_empty() {
            HashMap::new()
        } else {
            thread::fetch_threads_for_messages(state, &thread_ids, viewer_id).await?
        }
    } else {
        HashMap::new()
    };

    let settings = state.settings();
    let has_thread_mask = !MessageFlags::HAS_THREAD.bits();

    let mut hydrated_refs: HashMap<String, Message> = HashMap::with_capacity(ref_rows.len());
    for row in ref_rows {
        let mut msg = row.into_message_with_settings(&settings);
        if let Some(users) = mentions_by_msg.get(&msg.id) {
            msg.mentions = users.clone();
        }
        if let Some(roles) = role_mentions_by_msg.get(&msg.id) {
            msg.mention_roles = roles.clone();
        }
        if let Some(stickers) = stickers_by_msg.get(&msg.id) {
            msg.stickers = stickers.clone();
        }
        if let Some(attachments) = attachments_by_msg.get(&msg.id) {
            msg.attachments = attachments.clone();
        }
        if can_use_threads {
            if (msg.flags & MessageFlags::HAS_THREAD.bits()) != 0 {
                msg.thread = threads_by_msg.get(&msg.id).cloned().map(Box::new);
            }
        } else {
            msg.flags &= has_thread_mask;
        }
        msg.referenced_message = None;
        hydrated_refs.insert(msg.id.clone(), msg);
    }

    let mut messages = Vec::with_capacity(rows.len());
    for row in rows {
        let mut msg = row.into_message_with_settings(&settings);
        if let Some(users) = mentions_by_msg.remove(&msg.id) {
            msg.mentions = users;
        }
        if let Some(roles) = role_mentions_by_msg.remove(&msg.id) {
            msg.mention_roles = roles;
        }
        if let Some(stickers) = stickers_by_msg.remove(&msg.id) {
            msg.stickers = stickers;
        }
        if let Some(attachments) = attachments_by_msg.remove(&msg.id) {
            msg.attachments = attachments;
        }
        if can_use_threads {
            if (msg.flags & MessageFlags::HAS_THREAD.bits()) != 0 {
                msg.thread = threads_by_msg.remove(&msg.id).map(Box::new);
            }
        } else {
            msg.flags &= has_thread_mask;
        }
        if msg.kind == MessageType::Reply as u32 {
            let ref_msg = msg.message_reference.as_ref().and_then(|mr| {
                mr.message_id.as_deref().and_then(|mid| {
                    hydrated_refs
                        .get(mid)
                        .filter(|rm| rm.channel_id == mr.channel_id)
                        .cloned()
                        .map(Box::new)
                })
            });
            msg.referenced_message = Some(ref_msg);
        }
        messages.push(msg);
    }

    Ok(messages)
}

pub async fn get_messages(
    state: &AppState,
    channel_id: &str,
    user_id: &str,
    can_use_threads: bool,
    query: GetMessagesQuery,
) -> Result<Vec<Message>, AppError> {
    let before_num = parse_snowflake_opt("before", query.before.as_deref())?;
    let after_num = parse_snowflake_opt("after", query.after.as_deref())?;
    let around_num = parse_snowflake_opt("around", query.around.as_deref())?;

    let meta = get_channel_meta(state, channel_id).await?;
    if !can_use_threads
        && (ChannelType::is_forum_like(meta.channel_type)
            || ChannelType::is_thread(meta.channel_type))
    {
        return Err(AppError::unknown_channel());
    }

    let read_perms = if ChannelType::is_thread(meta.channel_type) {
        thread::require_thread_message_access(state, channel_id, user_id)
            .await?
            .thread_perms
    } else {
        let perms = permission_service::require_channel_permission(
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
        perms
    };

    if !read_perms.contains(PermissionFlags::READ_MESSAGE_HISTORY) {
        return Ok(vec![]);
    }

    let limit = query
        .limit
        .unwrap_or(DEFAULT_MESSAGES_PAGE_LIMIT)
        .clamp(1, MAX_MESSAGES_PAGE_LIMIT);

    let select = MessageRow::SELECT_FROM;
    let rows = if let Some(around) = around_num {
        let half_newer = limit / 2;
        let mut newer = if half_newer > 0 {
            let mut n = sqlx::query_as::<_, MessageRow>(&format!(
                "{select} WHERE m.channel_id = ? AND m.id_num > ? ORDER BY m.id_num ASC LIMIT ?"
            ))
            .bind(channel_id)
            .bind(around)
            .bind(half_newer)
            .fetch_all(&state.db)
            .await?;
            n.reverse();
            n
        } else {
            Vec::new()
        };

        let remaining = limit.saturating_sub(newer.len() as u32).max(1);

        let older = sqlx::query_as::<_, MessageRow>(&format!(
            "{select} WHERE m.channel_id = ? AND m.id_num <= ? ORDER BY m.id_num DESC LIMIT ?"
        ))
        .bind(channel_id)
        .bind(around)
        .bind(remaining)
        .fetch_all(&state.db)
        .await?;

        newer.extend(older);
        newer
    } else if let Some(after) = after_num {
        let mut rows = sqlx::query_as::<_, MessageRow>(&format!(
            "{select} WHERE m.channel_id = ? AND m.id_num > ? ORDER BY m.id_num ASC LIMIT ?"
        ))
        .bind(channel_id)
        .bind(after)
        .bind(limit)
        .fetch_all(&state.db)
        .await?;
        rows.reverse();
        rows
    } else if let Some(before) = before_num {
        sqlx::query_as::<_, MessageRow>(&format!(
            "{select} WHERE m.channel_id = ? AND m.id_num < ? ORDER BY m.id_num DESC LIMIT ?"
        ))
        .bind(channel_id)
        .bind(before)
        .bind(limit)
        .fetch_all(&state.db)
        .await?
    } else {
        sqlx::query_as::<_, MessageRow>(&format!(
            "{select} WHERE m.channel_id = ? ORDER BY m.id_num DESC LIMIT ?"
        ))
        .bind(channel_id)
        .bind(limit)
        .fetch_all(&state.db)
        .await?
    };

    hydrate_messages(state, rows, user_id, can_use_threads).await
}

pub async fn create_message(
    state: &AppState,
    channel_id: &str,
    user_id: &str,
    can_use_threads: bool,
    is_bot: bool,
    payload: CreateMessageRequest,
    files: Vec<StagedAttachmentFile>,
) -> Result<Message, AppError> {
    let content = payload.content.unwrap_or_default();
    let has_requested_stickers = payload
        .sticker_ids
        .as_ref()
        .is_some_and(|ids| !ids.is_empty());
    let has_requested_attachments = !files.is_empty();
    validate_message_content_for_user(
        state,
        user_id,
        &content,
        has_requested_stickers || has_requested_attachments,
    )
    .await?;
    let nonce = validate_nonce(payload.nonce)?;

    let allowed_create_flags =
        MessageFlags::SUPPRESS_EMBEDS.bits() | MessageFlags::SUPPRESS_NOTIFICATIONS.bits();
    let msg_flags = payload.flags.unwrap_or(0) & allowed_create_flags;
    let suppress_notifications = (msg_flags & MessageFlags::SUPPRESS_NOTIFICATIONS.bits()) != 0;

    let meta = get_channel_meta(state, channel_id).await?;
    if !can_use_threads
        && (ChannelType::is_forum_like(meta.channel_type)
            || ChannelType::is_thread(meta.channel_type))
    {
        return Err(AppError::unknown_channel());
    }
    let is_thread = ChannelType::is_thread(meta.channel_type);
    let (perm_ctx, member_roles, sender_perms, thread_ctx) = if is_thread {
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
        // Check channel visibility before channel type so outsiders cannot probe channel kinds.
        let (ctx, roles, perms) = permission_service::require_channel_permission_with_ctx(
            state,
            &meta.guild_id,
            channel_id,
            user_id,
            PermissionFlags::VIEW_CHANNEL,
        )
        .await?;
        if !ChannelType::supports_messages(meta.channel_type) {
            return Err(AppError::cannot_send_in_non_text_channel());
        }
        if !perms.contains(PermissionFlags::SEND_MESSAGES) {
            return Err(AppError::missing_permissions());
        }
        (ctx, roles, perms, None)
    };

    member_service::ensure_not_timed_out(state, &meta.guild_id, user_id, sender_perms).await?;

    let stickers = sticker_service::resolve_message_stickers(
        state,
        &meta.guild_id,
        user_id,
        sender_perms,
        payload.sticker_ids,
    )
    .await?;
    if stickers.is_empty() && !has_requested_attachments && content.trim().is_empty() {
        return Err(AppError::empty_message());
    }

    let now_ms = Utc::now().timestamp_millis().max(0) as u64;
    if meta.rate_limit_per_user > 0
        && !is_bot
        && !sender_perms.contains(PermissionFlags::BYPASS_SLOWMODE)
        && crate::services::typing_service::compute_message_send_cooldown_ms(
            state,
            channel_id,
            user_id,
            meta.rate_limit_per_user,
            now_ms,
        )
        .await?
        .is_some()
    {
        return Err(AppError::slowmode_rate_limited());
    }

    let (message_reference, referenced_message, reply_author_id) = match payload.message_reference {
        None => (None, None, None),
        Some(ref_input) => {
            if !sender_perms.contains(PermissionFlags::READ_MESSAGE_HISTORY) {
                return Err(AppError::missing_permissions());
            }
            let ref_kind = ref_input
                .kind
                .unwrap_or(MessageReferenceType::Default as u8);
            if ref_kind != MessageReferenceType::Default as u8 {
                return Err(AppError::validation(
                    "message_reference.type",
                    ValidationCode::InvalidFormat,
                    "Message forwarding is not supported.",
                ));
            }
            validate_snowflake("message_reference.message_id", &ref_input.message_id)?;
            if let Some(ref cid) = ref_input.channel_id {
                validate_snowflake("message_reference.channel_id", cid)?;
                if cid != channel_id {
                    return Err(AppError::validation(
                        "message_reference.channel_id",
                        ValidationCode::InvalidFormat,
                        "Cannot reply to a message in another channel.",
                    ));
                }
            }
            if let Some(ref gid) = ref_input.guild_id {
                validate_snowflake("message_reference.guild_id", gid)?;
                if gid != &meta.guild_id {
                    return Err(AppError::validation(
                        "message_reference.guild_id",
                        ValidationCode::InvalidFormat,
                        "Cannot reply to a message in another community.",
                    ));
                }
            }

            let target_row = sqlx::query_as::<_, MessageRow>(&format!(
                "{} WHERE m.id = ? AND m.channel_id = ?",
                MessageRow::SELECT_FROM
            ))
            .bind(&ref_input.message_id)
            .bind(channel_id)
            .fetch_optional(&state.db)
            .await?;

            let (hydrated_target, target_author_id) = match target_row {
                Some(mut row) => {
                    if row.kind != MessageType::Default as u32
                        && row.kind != MessageType::Reply as u32
                    {
                        return Err(AppError::validation(
                            "message_reference",
                            ValidationCode::InvalidFormat,
                            "Cannot reply to a system message.",
                        ));
                    }
                    // Clear grandparent ref before hydrating to avoid a wasted DB query.
                    row.referenced_message_id = None;
                    let mut list =
                        hydrate_messages(state, vec![row], user_id, can_use_threads).await?;
                    let target = list.pop().map(|mut m| {
                        m.referenced_message = None;
                        m
                    });
                    let author_id = target.as_ref().map(|m| m.author.id.clone());
                    (target.map(Box::new), author_id)
                }
                None => {
                    if ref_input.fail_if_not_exists.unwrap_or(true) {
                        return Err(AppError::unknown_message());
                    }
                    (None, None)
                }
            };

            let reference = MessageReference {
                channel_id: channel_id.to_string(),
                message_id: Some(ref_input.message_id),
                guild_id: Some(meta.guild_id.clone()),
                kind: MessageReferenceType::Default as u8,
            };

            (Some(reference), Some(hydrated_target), target_author_id)
        }
    };

    let msg_kind = if message_reference.is_some() {
        MessageType::Reply as u32
    } else {
        MessageType::Default as u32
    };

    let resolved = mention_service::resolve_mentions(
        state,
        &meta.guild_id,
        user_id,
        sender_perms,
        &content,
        payload.allowed_mentions.as_ref(),
        reply_author_id.as_deref(),
    )
    .await?;

    let prepared_attachments = attachment_service::prepare_create_attachments(
        state,
        channel_id,
        user_id,
        sender_perms,
        payload.attachments,
        files,
    )
    .await?;

    let message_id_num = DISCORD_SNOWFLAKE.generate(None);
    let message_id = message_id_num.to_string();
    let timestamp = Utc::now().timestamp_millis().max(0) as u64;
    let persisted_targets = prepared_attachments.persisted_targets;
    let attachment_items = prepared_attachments.items;

    let can_embed = sender_perms.contains(PermissionFlags::EMBED_LINKS);
    let suppress_embeds = (msg_flags & MessageFlags::SUPPRESS_EMBEDS.bits()) != 0;
    let (initial_embeds, has_uncached_embeds) =
        embed_service::prepare_initial_gif_embeds(state, &content, can_embed, suppress_embeds);
    let initial_embeds_json = if initial_embeds.is_empty() {
        None
    } else {
        serde_json::to_string(&initial_embeds).ok()
    };

    let tx_res: Result<_, AppError> = async {
        let mut tx = state.db.begin().await?;

        sqlx::query(
            r#"
            INSERT INTO messages (
                id, channel_id, author_id, content, embeds_json, timestamp, type, flags, mention_everyone,
                referenced_message_id, referenced_channel_id, referenced_guild_id, reference_type
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&message_id)
        .bind(channel_id)
        .bind(user_id)
        .bind(&content)
        .bind(&initial_embeds_json)
        .bind(timestamp)
        .bind(msg_kind)
        .bind(msg_flags)
        .bind(resolved.mention_everyone)
        .bind(
            message_reference
                .as_ref()
                .and_then(|r| r.message_id.as_deref()),
        )
        .bind(message_reference.as_ref().map(|r| r.channel_id.as_str()))
        .bind(
            message_reference
                .as_ref()
                .and_then(|r| r.guild_id.as_deref()),
        )
        .bind(message_reference.as_ref().map(|r| r.kind))
        .execute(&mut *tx)
        .await?;

        mention_service::persist_mentions_tx(
            &mut tx,
            &message_id,
            &resolved.mentions,
            &resolved.mention_roles,
            false,
        )
        .await?;

        if !stickers.is_empty() {
            let mut sqb = QueryBuilder::<MySql>::new(
                "INSERT INTO message_stickers (message_id, sticker_id, position, name, description, tags_json, animated) ",
            );
            sqb.push_values(stickers.iter().enumerate(), |mut b, (pos, st)| {
                b.push_bind(&message_id)
                    .push_bind(&st.id)
                    .push_bind(pos as u8)
                    .push_bind(&st.name)
                    .push_bind(&st.description)
                    .push_bind(serialize_tags_json(&st.tags))
                    .push_bind(st.animated);
            });
            sqb.build().execute(&mut *tx).await?;
        }

        attachment_service::insert_attachments_tx(
            &mut tx,
            &message_id,
            &attachment_items,
            timestamp,
        )
        .await?;

        if !suppress_notifications {
            let parent_id = thread_ctx.as_ref().map(|ctx| ctx.row.parent_id.as_str());
            mention_service::increment_mention_counts_tx(
                &mut tx,
                &meta.guild_id,
                channel_id,
                meta.channel_type,
                parent_id,
                user_id,
                &resolved,
            )
            .await?;
        }

        if !is_bot {
            crate::services::read_state_service::mark_channel_read_on_send_tx(
                &mut tx,
                user_id,
                channel_id,
                &message_id,
            )
            .await?;
        }

        // Update hot channel row last to minimize exclusive lock duration across mention fan-out.
        let thread_post_effects = if let Some(ref ctx) = thread_ctx {
            Some(
                thread::apply_thread_message_created(
                    &mut tx,
                    ctx,
                    user_id,
                    &message_id,
                    timestamp,
                    is_bot,
                )
                .await?,
            )
        } else {
            sqlx::query(
                "UPDATE channels SET last_message_id = ? WHERE id = ? AND (last_message_id IS NULL OR CAST(last_message_id AS UNSIGNED) < ?)",
            )
            .bind(&message_id)
            .bind(channel_id)
            .bind(message_id_num)
            .execute(&mut *tx)
            .await?;
            None
        };

        tx.commit().await?;
        Ok(thread_post_effects)
    }
    .await;

    let thread_post_effects = match tx_res {
        Ok(effects) => effects,
        Err(err) => {
            storage_service::delete_attachment_files_tracked(state, persisted_targets).await;
            return Err(err);
        }
    };

    let author = match state.hub.get_cached_partial_user(user_id) {
        Some(u) => u,
        None => user::get_partial_user(state, user_id).await?,
    };
    let public_http_url = state.config.public_http_url.as_str();
    let attachments: Vec<MessageAttachment> = attachment_items
        .into_iter()
        .map(|a| a.into_attachment(public_http_url))
        .collect();

    let msg = Message {
        id: message_id,
        channel_id: channel_id.to_string(),
        author,
        kind: msg_kind,
        flags: msg_flags,
        content,
        timestamp,
        edited_timestamp: None,
        pinned: false,
        mention_everyone: resolved.mention_everyone,
        tts: false,
        mentions: resolved.mentions,
        mention_roles: resolved.mention_roles,
        embeds: initial_embeds,
        attachments,
        stickers,
        message_reference,
        nonce,
        referenced_message,
        thread: None,
    };

    let member =
        member_service::fetch_message_member_fields(state, &meta.guild_id, user_id, member_roles)
            .await;
    let event = GatewayMessageEvent {
        message: msg.clone(),
        channel_type: meta.channel_type,
        guild_id: Some(meta.guild_id.clone()),
        member,
    };

    if let Some(ref ctx) = thread_ctx {
        permission_service::dispatch_thread_with_ctx(
            state,
            &meta.guild_id,
            &ctx.row.parent_id,
            channel_id,
            meta.channel_type,
            perm_ctx.as_ref(),
            events::MESSAGE_CREATE,
            &event,
        )
        .await;
    } else {
        permission_service::dispatch_channel_with_ctx(
            state,
            &meta.guild_id,
            channel_id,
            perm_ctx.as_ref(),
            events::MESSAGE_CREATE,
            &event,
        )
        .await;
    }

    if !is_bot {
        crate::services::read_state_service::dispatch_message_ack(
            state,
            user_id,
            meta.channel_type,
            channel_id,
            &msg.id,
            0,
            false,
        )
        .await;
    }

    let parent_id_for_embeds = thread_ctx.as_ref().map(|ctx| ctx.row.parent_id.clone());
    if let (Some(ctx), Some((unarchived, added_info))) = (thread_ctx, thread_post_effects) {
        thread::dispatch_thread_after_message(state, &ctx, user_id, unarchived, added_info).await;
    }

    if has_uncached_embeds {
        embed_service::spawn_deferred_gif_embeds(
            state.clone(),
            channel_id.to_string(),
            meta.guild_id,
            meta.channel_type,
            parent_id_for_embeds,
            msg.id.clone(),
            msg.content.clone(),
            user_id.to_string(),
            can_use_threads,
        );
    }

    Ok(msg)
}

pub async fn edit_message(
    state: &AppState,
    channel_id: &str,
    message_id: &str,
    user_id: &str,
    can_use_threads: bool,
    payload: EditMessageRequest,
    files: Vec<StagedAttachmentFile>,
) -> Result<Message, AppError> {
    if validate_snowflake("message_id", message_id).is_err() {
        return Err(AppError::unknown_message());
    }
    let meta = get_channel_meta(state, channel_id).await?;
    if !can_use_threads
        && (ChannelType::is_forum_like(meta.channel_type)
            || ChannelType::is_thread(meta.channel_type))
    {
        return Err(AppError::unknown_channel());
    }

    let is_thread = ChannelType::is_thread(meta.channel_type);
    let (perm_ctx, member_roles, perms, thread_ctx) = if is_thread {
        let ctx = thread::require_thread_message_access(state, channel_id, user_id).await?;
        if ctx.row.archived {
            return Err(AppError::thread_archived());
        }
        if ctx.row.locked && !ctx.is_moderator {
            return Err(AppError::thread_locked());
        }
        let perms = ctx.thread_perms;
        (None, None, perms, Some(ctx))
    } else {
        let (ctx, roles, p) = permission_service::require_channel_permission_with_ctx(
            state,
            &meta.guild_id,
            channel_id,
            user_id,
            PermissionFlags::VIEW_CHANNEL,
        )
        .await?;
        (ctx, roles, p, None)
    };

    let target = sqlx::query_as::<_, EditTargetRow>(
        "SELECT author_id, type, flags, mention_everyone, edited_timestamp, referenced_message_id, content, embeds_json FROM messages WHERE id = ? AND channel_id = ?",
    )
    .bind(message_id)
    .bind(channel_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(AppError::unknown_message)?;

    if target.kind != MessageType::Default as u32 && target.kind != MessageType::Reply as u32 {
        return Err(AppError::cannot_modify_system_message(
            "Cannot edit a system message.",
        ));
    }

    if target.author_id != user_id {
        if payload.content.is_some()
            || payload.allowed_mentions.is_some()
            || payload.attachments.is_some()
            || !files.is_empty()
        {
            return Err(AppError::cannot_edit_other_message());
        }
        if payload.flags.is_none() || !perms.contains(PermissionFlags::MANAGE_MESSAGES) {
            return Err(AppError::cannot_edit_other_message());
        }
        member_service::ensure_not_timed_out(state, &meta.guild_id, user_id, perms).await?;
    } else {
        let send_perm = if is_thread {
            PermissionFlags::SEND_MESSAGES_IN_THREADS
        } else {
            PermissionFlags::SEND_MESSAGES
        };
        if !perms.contains(send_perm) {
            return Err(AppError::missing_permissions());
        }
        member_service::ensure_not_timed_out(state, &meta.guild_id, user_id, perms).await?;
    }

    let content_changed = payload.content.is_some();
    let next_content = match payload.content {
        Some(c) => {
            validate_message_content_for_user(state, user_id, &c, true).await?;
            c
        }
        None => target.content.unwrap_or_default(),
    };

    let next_flags = match payload.flags {
        Some(req_flags) => {
            let mask = MessageFlags::SUPPRESS_EMBEDS.bits();
            (target.flags & !mask) | (req_flags & mask)
        }
        None => target.flags,
    };

    let reparse_mentions = content_changed || payload.allowed_mentions.is_some();
    let resolved_mentions = if reparse_mentions {
        let reply_author_id: Option<String> = if target.kind == MessageType::Reply as u32
            && let Some(ref ref_mid) = target.referenced_message_id
        {
            sqlx::query_scalar("SELECT author_id FROM messages WHERE id = ? AND channel_id = ?")
                .bind(ref_mid)
                .bind(channel_id)
                .fetch_optional(&state.db)
                .await?
        } else {
            None
        };

        Some(
            mention_service::resolve_mentions(
                state,
                &meta.guild_id,
                &target.author_id,
                perms,
                &next_content,
                payload.allowed_mentions.as_ref(),
                reply_author_id.as_deref(),
            )
            .await?,
        )
    } else {
        None
    };

    let attachment_plan = attachment_service::prepare_edit_attachments(
        state,
        channel_id,
        message_id,
        user_id,
        perms,
        payload.attachments,
        files,
    )
    .await?;

    let (items_for_tx, newly_persisted, removed_targets, attachments_changed) =
        match attachment_plan {
            EditAttachmentsPlan::Unchanged => (None, Vec::new(), Vec::new(), false),
            EditAttachmentsPlan::Replaced {
                items,
                newly_persisted_targets,
                removed_targets,
            } => (Some(items), newly_persisted_targets, removed_targets, true),
        };

    if next_content.trim().is_empty() && (content_changed || attachments_changed) {
        let check_res: Result<bool, AppError> = async {
            let has_attachments = match items_for_tx.as_ref() {
                Some(items) => !items.is_empty(),
                None => {
                    let row: Option<(i32,)> = sqlx::query_as(
                        "SELECT 1 FROM message_attachments WHERE message_id = ? LIMIT 1",
                    )
                    .bind(message_id)
                    .fetch_optional(&state.db)
                    .await?;
                    row.is_some()
                }
            };
            if has_attachments {
                return Ok(true);
            }
            let row: Option<(i32,)> =
                sqlx::query_as("SELECT 1 FROM message_stickers WHERE message_id = ? LIMIT 1")
                    .bind(message_id)
                    .fetch_optional(&state.db)
                    .await?;
            Ok(row.is_some())
        }
        .await;
        match check_res {
            Ok(true) => {}
            Ok(false) => {
                storage_service::delete_attachment_files_tracked(state, newly_persisted).await;
                return Err(AppError::empty_message());
            }
            Err(err) => {
                storage_service::delete_attachment_files_tracked(state, newly_persisted).await;
                return Err(err);
            }
        }
    }

    let now_ms = Utc::now().timestamp_millis().max(0) as u64;
    let next_edited_timestamp = if content_changed || attachments_changed {
        Some(now_ms)
    } else {
        target.edited_timestamp
    };

    let next_mention_everyone = resolved_mentions
        .as_ref()
        .map_or(target.mention_everyone, |r| r.mention_everyone);

    let suppress_mask = MessageFlags::SUPPRESS_EMBEDS.bits();
    let was_suppressed = (target.flags & suppress_mask) != 0;
    let is_suppressed = (next_flags & suppress_mask) != 0;
    let (next_embeds_json, has_uncached_embeds) = if is_suppressed {
        (None, false)
    } else if content_changed || (was_suppressed && !is_suppressed) {
        let author_can_embed = if target.author_id == user_id {
            perms.contains(PermissionFlags::EMBED_LINKS)
        } else if is_thread {
            true
        } else {
            permission_service::require_channel_permission_with_ctx(
                state,
                &meta.guild_id,
                channel_id,
                &target.author_id,
                PermissionFlags::EMBED_LINKS,
            )
            .await
            .is_ok()
        };
        let (initial, has_uncached) = embed_service::prepare_initial_gif_embeds(
            state,
            &next_content,
            author_can_embed,
            false,
        );
        let serialized = if initial.is_empty() {
            None
        } else {
            serde_json::to_string(&initial).ok()
        };
        (serialized, has_uncached)
    } else {
        (target.embeds_json, false)
    };

    let tx_res: Result<(), AppError> = async {
        let mut tx = state.db.begin().await?;

        sqlx::query(
            "UPDATE messages SET content = ?, flags = ?, mention_everyone = ?, edited_timestamp = ?, embeds_json = ? WHERE id = ?",
        )
        .bind(&next_content)
        .bind(next_flags)
        .bind(next_mention_everyone)
        .bind(next_edited_timestamp)
        .bind(&next_embeds_json)
        .bind(message_id)
        .execute(&mut *tx)
        .await?;

        if let Some(ref resolved) = resolved_mentions {
            mention_service::persist_mentions_tx(
                &mut tx,
                message_id,
                &resolved.mentions,
                &resolved.mention_roles,
                true,
            )
            .await?;
        }

        if let Some(ref items) = items_for_tx {
            sqlx::query("DELETE FROM message_attachments WHERE message_id = ?")
                .bind(message_id)
                .execute(&mut *tx)
                .await?;
            attachment_service::insert_attachments_tx(&mut tx, message_id, items, now_ms).await?;
        }

        tx.commit().await?;
        Ok(())
    }
    .await;

    if let Err(err) = tx_res {
        storage_service::delete_attachment_files_tracked(state, newly_persisted).await;
        return Err(err);
    }

    storage_service::delete_attachment_files_tracked(state, removed_targets).await;

    let updated_row = fetch_message_row(state, message_id).await?;
    let updated = hydrate_messages(state, vec![updated_row], user_id, can_use_threads)
        .await?
        .into_iter()
        .next()
        .ok_or_else(AppError::unknown_message)?;

    let author_roles = if target.author_id == user_id {
        member_roles
    } else {
        None
    };
    let member = member_service::fetch_message_member_fields(
        state,
        &meta.guild_id,
        &target.author_id,
        author_roles,
    )
    .await;
    let event = GatewayMessageEvent {
        message: updated.clone(),
        channel_type: meta.channel_type,
        guild_id: Some(meta.guild_id.clone()),
        member,
    };

    let parent_id_for_embeds = thread_ctx.as_ref().map(|ctx| ctx.row.parent_id.clone());
    if let Some(ref ctx) = thread_ctx {
        permission_service::dispatch_thread_with_ctx(
            state,
            &meta.guild_id,
            &ctx.row.parent_id,
            channel_id,
            meta.channel_type,
            perm_ctx.as_ref(),
            events::MESSAGE_UPDATE,
            &event,
        )
        .await;
    } else {
        permission_service::dispatch_channel_with_ctx(
            state,
            &meta.guild_id,
            channel_id,
            perm_ctx.as_ref(),
            events::MESSAGE_UPDATE,
            &event,
        )
        .await;
    }

    if has_uncached_embeds {
        embed_service::spawn_deferred_gif_embeds(
            state.clone(),
            channel_id.to_string(),
            meta.guild_id,
            meta.channel_type,
            parent_id_for_embeds,
            updated.id.clone(),
            updated.content.clone(),
            user_id.to_string(),
            can_use_threads,
        );
    }

    Ok(updated)
}

pub async fn delete_message(
    state: &AppState,
    channel_id: &str,
    message_id: &str,
    user_id: &str,
    can_use_threads: bool,
    audit_reason: Option<&str>,
) -> Result<(), AppError> {
    if validate_snowflake("message_id", message_id).is_err() {
        return Err(AppError::unknown_message());
    }
    let meta = get_channel_meta(state, channel_id).await?;
    if !can_use_threads
        && (ChannelType::is_forum_like(meta.channel_type)
            || ChannelType::is_thread(meta.channel_type))
    {
        return Err(AppError::unknown_channel());
    }
    let is_thread = ChannelType::is_thread(meta.channel_type);
    let (perm_ctx, perms, thread_ctx) = if is_thread {
        let ctx = thread::require_thread_message_access(state, channel_id, user_id).await?;
        if ctx.row.archived {
            return Err(AppError::thread_archived());
        }
        if ctx.row.locked && !ctx.is_moderator {
            return Err(AppError::thread_locked());
        }
        (None, ctx.thread_perms, Some(ctx))
    } else {
        let (ctx, _, p) = permission_service::require_channel_permission_with_ctx(
            state,
            &meta.guild_id,
            channel_id,
            user_id,
            PermissionFlags::VIEW_CHANNEL,
        )
        .await?;
        (ctx, p, None)
    };

    member_service::ensure_not_timed_out(state, &meta.guild_id, user_id, perms).await?;

    let (author_id, kind): (String, u32) =
        sqlx::query_as("SELECT author_id, type FROM messages WHERE id = ? AND channel_id = ?")
            .bind(message_id)
            .bind(channel_id)
            .fetch_optional(&state.db)
            .await?
            .ok_or_else(AppError::unknown_message)?;

    let deletable = kind == MessageType::Default as u32
        || kind == MessageType::Reply as u32
        || kind == MessageType::ChannelPinnedMessage as u32
        || kind == MessageType::UserJoin as u32
        || kind == MessageType::ChannelFollowAdd as u32
        || kind == MessageType::ThreadCreated as u32;
    if !deletable {
        return Err(AppError::cannot_modify_system_message(
            "Cannot delete this message type.",
        ));
    }

    if author_id != user_id && !perms.contains(PermissionFlags::MANAGE_MESSAGES) {
        return Err(AppError::missing_permissions());
    }

    let mut tx = state.db.begin().await?;

    let attachment_targets = attachment_service::fetch_attachment_targets_for_messages(
        &mut tx,
        std::slice::from_ref(&message_id.to_string()),
    )
    .await?;

    sqlx::query("DELETE FROM messages WHERE id = ?")
        .bind(message_id)
        .execute(&mut *tx)
        .await?;

    if let Some(ref ctx) = thread_ctx {
        thread::apply_thread_message_deleted(&mut tx, ctx, message_id).await?;
    }

    refresh_channel_last_message_id(&mut tx, channel_id, message_id).await?;

    tx.commit().await?;

    storage_service::delete_attachment_files_tracked(state, attachment_targets).await;

    let delete_event = MessageDeleteEvent {
        id: message_id,
        channel_id,
        guild_id: &meta.guild_id,
    };
    if let Some(ref ctx) = thread_ctx {
        permission_service::dispatch_thread_with_ctx(
            state,
            &meta.guild_id,
            &ctx.row.parent_id,
            channel_id,
            meta.channel_type,
            perm_ctx.as_ref(),
            events::MESSAGE_DELETE,
            &delete_event,
        )
        .await;
    } else {
        permission_service::dispatch_channel_with_ctx(
            state,
            &meta.guild_id,
            channel_id,
            perm_ctx.as_ref(),
            events::MESSAGE_DELETE,
            &delete_event,
        )
        .await;
    }

    if !meta.guild_id.is_empty() {
        audit_log_service::record_best_effort(
            state,
            audit_log_service::RecordAuditLog {
                guild_id: &meta.guild_id,
                actor_id: user_id,
                action: AuditLogActionType::MessageDelete,
                target_id: Some(message_id),
                reason: audit_reason,
                options: AuditLogOptions {
                    channel_id: Some(channel_id.to_string()),
                    thread_scoped: is_thread.then_some(true),
                    ..Default::default()
                },
                changes: Vec::new(),
            },
        )
        .await;
    }

    Ok(())
}

/// Validates, normalizes, and deduplicates message IDs for `POST /messages/bulk-delete`.
pub fn validate_bulk_delete_ids(
    payload: BulkDeleteMessagesRequest,
) -> Result<Vec<String>, AppError> {
    let raw_ids = payload.message_ids.or(payload.messages).unwrap_or_default();
    if raw_ids.is_empty() {
        return Err(AppError::validation(
            "message_ids",
            ValidationCode::MessageIdsCannotBeEmpty,
            "message_ids cannot be empty.",
        ));
    }
    if raw_ids.len() > MAX_BULK_DELETE_MESSAGES {
        return Err(AppError::validation(
            "message_ids",
            ValidationCode::CannotDeleteMoreThan100Messages,
            format!("You cannot delete more than {MAX_BULK_DELETE_MESSAGES} messages at once."),
        ));
    }

    let mut seen = HashSet::with_capacity(raw_ids.len());
    let mut unique_ids = Vec::with_capacity(raw_ids.len());
    for id in raw_ids {
        validate_snowflake("message_ids", &id)?;
        if seen.insert(id.clone()) {
            unique_ids.push(id);
        }
    }
    Ok(unique_ids)
}

/// Bulk-deletes up to `MAX_BULK_DELETE_MESSAGES` messages in a guild channel and dispatches
/// `MESSAGE_DELETE_BULK` for the messages actually removed.
pub async fn bulk_delete_messages(
    state: &AppState,
    channel_id: &str,
    user_id: &str,
    can_use_threads: bool,
    payload: BulkDeleteMessagesRequest,
    audit_reason: Option<&str>,
) -> Result<(), AppError> {
    let target_ids = validate_bulk_delete_ids(payload)?;

    let meta = get_channel_meta(state, channel_id).await?;
    if meta.guild_id.is_empty()
        || meta.channel_type == ChannelType::Dm as u32
        || meta.channel_type == ChannelType::GroupDm as u32
        || meta.channel_type == ChannelType::DmPersonalNotes as u32
    {
        return Err(AppError::cannot_execute_on_dm());
    }
    if !can_use_threads
        && (ChannelType::is_forum_like(meta.channel_type)
            || ChannelType::is_thread(meta.channel_type))
    {
        return Err(AppError::unknown_channel());
    }

    let is_thread = ChannelType::is_thread(meta.channel_type);
    let (perm_ctx, perms, thread_ctx) = if is_thread {
        let ctx = thread::require_thread_message_access(state, channel_id, user_id).await?;
        if !ctx.thread_perms.contains(PermissionFlags::MANAGE_MESSAGES) {
            return Err(AppError::missing_permissions());
        }
        if ctx.row.archived {
            return Err(AppError::thread_archived());
        }
        if ctx.row.locked && !ctx.is_moderator {
            return Err(AppError::thread_locked());
        }
        let perms = ctx.thread_perms;
        (None, perms, Some(ctx))
    } else {
        let (ctx, _, perms) = permission_service::require_channel_permission_with_ctx(
            state,
            &meta.guild_id,
            channel_id,
            user_id,
            PermissionFlags::VIEW_CHANNEL | PermissionFlags::MANAGE_MESSAGES,
        )
        .await?;
        (ctx, perms, None)
    };

    member_service::ensure_not_timed_out(state, &meta.guild_id, user_id, perms).await?;

    let target_id_nums: Vec<u64> = target_ids
        .iter()
        .filter_map(|id| id.parse::<u64>().ok())
        .collect();
    if target_id_nums.is_empty() {
        return Ok(());
    }

    let mut tx = state.db.begin().await?;

    let mut select_qb = QueryBuilder::<MySql>::new("SELECT id FROM messages WHERE channel_id = ");
    select_qb.push_bind(channel_id);
    select_qb.push(" AND id_num IN (");
    let mut sep = select_qb.separated(", ");
    for id_num in &target_id_nums {
        sep.push_bind(*id_num);
    }
    select_qb.push(") ORDER BY id_num ASC FOR UPDATE");
    let existing_ids: Vec<String> = select_qb.build_query_scalar().fetch_all(&mut *tx).await?;

    if existing_ids.is_empty() {
        let _ = tx.rollback().await;
        return Ok(());
    }

    let attachment_targets =
        attachment_service::fetch_attachment_targets_for_messages(&mut tx, &existing_ids).await?;

    let mut del_qb = QueryBuilder::<MySql>::new("DELETE FROM messages WHERE channel_id = ");
    del_qb.push_bind(channel_id);
    del_qb.push(" AND id IN (");
    let mut sep = del_qb.separated(", ");
    for id in &existing_ids {
        sep.push_bind(id);
    }
    del_qb.push(")");
    del_qb.build().execute(&mut *tx).await?;

    if let Some(ref ctx) = thread_ctx {
        thread::apply_thread_messages_deleted(&mut tx, ctx, &existing_ids).await?;
    }

    let deleted_set: HashSet<&str> = existing_ids.iter().map(String::as_str).collect();
    let last_message_id: Option<String> =
        sqlx::query_scalar("SELECT last_message_id FROM channels WHERE id = ?")
            .bind(channel_id)
            .fetch_optional(&mut *tx)
            .await?
            .flatten();
    if let Some(last_mid) = last_message_id
        && deleted_set.contains(last_mid.as_str())
    {
        refresh_channel_last_message_id(&mut tx, channel_id, &last_mid).await?;
    }

    tx.commit().await?;

    storage_service::delete_attachment_files_tracked(state, attachment_targets).await;

    let bulk_event = MessageDeleteBulkEvent {
        ids: &existing_ids,
        channel_id,
        guild_id: Some(&meta.guild_id),
    };
    if let Some(ref ctx) = thread_ctx {
        permission_service::dispatch_thread_with_ctx(
            state,
            &meta.guild_id,
            &ctx.row.parent_id,
            channel_id,
            meta.channel_type,
            perm_ctx.as_ref(),
            events::MESSAGE_DELETE_BULK,
            &bulk_event,
        )
        .await;
    } else {
        permission_service::dispatch_channel_with_ctx(
            state,
            &meta.guild_id,
            channel_id,
            perm_ctx.as_ref(),
            events::MESSAGE_DELETE_BULK,
            &bulk_event,
        )
        .await;
    }

    if !meta.guild_id.is_empty() && !existing_ids.is_empty() {
        audit_log_service::record_best_effort(
            state,
            audit_log_service::RecordAuditLog {
                guild_id: &meta.guild_id,
                actor_id: user_id,
                action: AuditLogActionType::MessageBulkDelete,
                target_id: None,
                reason: audit_reason,
                options: AuditLogOptions {
                    channel_id: Some(channel_id.to_string()),
                    count: Some(existing_ids.len() as u64),
                    thread_scoped: is_thread.then_some(true),
                    ..Default::default()
                },
                changes: Vec::new(),
            },
        )
        .await;
    }

    Ok(())
}

async fn refresh_channel_last_message_id(
    tx: &mut sqlx::Transaction<'_, MySql>,
    channel_id: &str,
    expected_last_id: &str,
) -> Result<(), AppError> {
    sqlx::query(
        r#"
        UPDATE channels
        SET last_message_id = (
            SELECT m.id FROM messages m
            WHERE m.channel_id = ?
            ORDER BY m.id_num DESC
            LIMIT 1
        )
        WHERE id = ? AND last_message_id = ?
        "#,
    )
    .bind(channel_id)
    .bind(channel_id)
    .bind(expected_last_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

#[derive(FromRow)]
struct PurgeMessageRow {
    id: String,
    channel_id: String,
    #[sqlx(rename = "type")]
    channel_type: u32,
    parent_id: Option<String>,
}

struct ChannelPurgeGroup {
    channel_type: u32,
    parent_id: Option<String>,
    msg_ids: Vec<String>,
    thread_decrement: u32,
}

/// Deletes a banned user's messages in `guild_id` from `cutoff_ms` onwards in bounded
/// batches and broadcasts `MESSAGE_DELETE_BULK` events per affected channel.
pub async fn purge_user_guild_messages(
    state: &AppState,
    guild_id: &str,
    user_id: &str,
    cutoff_ms: u64,
) -> Result<(), AppError> {
    const BATCH_LIMIT: usize = 500;

    loop {
        let batch: Vec<PurgeMessageRow> = sqlx::query_as(
            r#"
            SELECT m.id, m.channel_id, c.type, ct.parent_id
            FROM messages m
            INNER JOIN channels c ON c.id = m.channel_id
            LEFT JOIN channel_threads ct ON ct.channel_id = c.id
            WHERE c.guild_id = ? AND m.author_id = ? AND m.timestamp >= ?
            ORDER BY m.id_num DESC
            LIMIT 500
            "#,
        )
        .bind(guild_id)
        .bind(user_id)
        .bind(cutoff_ms)
        .fetch_all(&state.db)
        .await?;

        let batch_len = batch.len();
        if batch_len == 0 {
            break;
        }

        let mut deleted_ids: HashSet<String> = HashSet::with_capacity(batch_len);
        let mut grouped: BTreeMap<String, ChannelPurgeGroup> = BTreeMap::new();
        for row in batch {
            deleted_ids.insert(row.id.clone());
            let is_thread = ChannelType::is_thread(row.channel_type);
            let is_forum_starter = is_thread && row.id == row.channel_id;
            let entry = grouped
                .entry(row.channel_id)
                .or_insert_with(|| ChannelPurgeGroup {
                    channel_type: row.channel_type,
                    parent_id: row.parent_id,
                    msg_ids: Vec::new(),
                    thread_decrement: 0,
                });
            if is_thread && !is_forum_starter {
                entry.thread_decrement = entry.thread_decrement.saturating_add(1);
            }
            entry.msg_ids.push(row.id);
        }

        let mut tx = state.db.begin().await?;

        let mut dqb = QueryBuilder::<MySql>::new("DELETE FROM messages WHERE id IN (");
        let mut sep = dqb.separated(", ");
        for id in &deleted_ids {
            sep.push_bind(id);
        }
        dqb.push(")");
        dqb.build().execute(&mut *tx).await?;

        let mut cqb =
            QueryBuilder::<MySql>::new("SELECT id, last_message_id FROM channels WHERE id IN (");
        let mut sep = cqb.separated(", ");
        for cid in grouped.keys() {
            sep.push_bind(cid);
        }
        cqb.push(")");
        let last_msg_rows: Vec<(String, Option<String>)> =
            cqb.build_query_as().fetch_all(&mut *tx).await?;

        for (cid, last_mid) in last_msg_rows {
            if let Some(mid) = last_mid
                && deleted_ids.contains(&mid)
            {
                refresh_channel_last_message_id(&mut tx, &cid, &mid).await?;
            }
        }

        let thread_decrements: Vec<(&str, u32)> = grouped
            .iter()
            .filter_map(|(cid, g)| {
                (g.thread_decrement > 0).then_some((cid.as_str(), g.thread_decrement))
            })
            .collect();
        if !thread_decrements.is_empty() {
            let mut tqb = QueryBuilder::<MySql>::new(
                "UPDATE channel_threads SET message_count = CASE channel_id ",
            );
            for (tid, dec) in &thread_decrements {
                tqb.push("WHEN ");
                tqb.push_bind(*tid);
                tqb.push(" THEN IF(message_count > ");
                tqb.push_bind(*dec);
                tqb.push(", message_count - ");
                tqb.push_bind(*dec);
                tqb.push(", 0) ");
            }
            tqb.push("ELSE message_count END WHERE channel_id IN (");
            let mut sep = tqb.separated(", ");
            for (tid, _) in &thread_decrements {
                sep.push_bind(*tid);
            }
            tqb.push(")");
            tqb.build().execute(&mut *tx).await?;
        }

        tx.commit().await?;

        for (channel_id, group) in &grouped {
            for chunk in group.msg_ids.chunks(MAX_BULK_DELETE_MESSAGES) {
                let evt = MessageDeleteBulkEvent {
                    ids: chunk,
                    channel_id,
                    guild_id: Some(guild_id),
                };
                if ChannelType::is_thread(group.channel_type)
                    && let Some(ref parent_id) = group.parent_id
                {
                    permission_service::dispatch_thread_with_ctx(
                        state,
                        guild_id,
                        parent_id,
                        channel_id,
                        group.channel_type,
                        None,
                        events::MESSAGE_DELETE_BULK,
                        &evt,
                    )
                    .await;
                } else {
                    permission_service::dispatch_channel_with_ctx(
                        state,
                        guild_id,
                        channel_id,
                        None,
                        events::MESSAGE_DELETE_BULK,
                        &evt,
                    )
                    .await;
                }
            }
        }

        if batch_len < BATCH_LIMIT {
            break;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_message_content_and_nonce() {
        assert!(validate_message_content("   ", MAX_MESSAGE_LENGTH).is_err());
        assert!(validate_message_content("hello", MAX_MESSAGE_LENGTH).is_ok());
        assert!(
            validate_message_content(&"a".repeat(MAX_MESSAGE_LENGTH + 1), MAX_MESSAGE_LENGTH)
                .is_err()
        );
        assert!(
            validate_message_content(
                &"a".repeat(crate::constants::limits::MAX_MESSAGE_LENGTH_PREMIUM),
                crate::constants::limits::MAX_MESSAGE_LENGTH_PREMIUM,
            )
            .is_ok()
        );
        assert!(
            validate_message_content(
                &"a".repeat(crate::constants::limits::MAX_MESSAGE_LENGTH_PREMIUM + 1),
                crate::constants::limits::MAX_MESSAGE_LENGTH_PREMIUM,
            )
            .is_err()
        );

        assert_eq!(validate_nonce(None).unwrap(), None);
        assert_eq!(validate_nonce(Some("   ".to_string())).unwrap(), None);
        assert_eq!(
            validate_nonce(Some(" 12345 ".to_string())).unwrap(),
            Some("12345".to_string())
        );
        assert!(validate_nonce(Some("x".repeat(MAX_MESSAGE_NONCE_LENGTH + 1))).is_err());
        assert!(validate_nonce(Some("bad\nnonce".to_string())).is_err());
    }

    #[test]
    fn parses_optional_snowflakes() {
        assert_eq!(parse_snowflake_opt("before", None).unwrap(), None);
        assert_eq!(
            parse_snowflake_opt("before", Some("123456789012345678")).unwrap(),
            Some(123456789012345678)
        );
        assert!(parse_snowflake_opt("before", Some("abc")).is_err());
    }

    #[test]
    fn validates_bulk_delete_request_and_snowflakes() {
        let parsed: BulkDeleteMessagesRequest = serde_json::from_str(
            r#"{"message_ids":["123456789012345678", 123456789012345679, "123456789012345678"]}"#,
        )
        .unwrap();
        assert_eq!(
            validate_bulk_delete_ids(parsed).unwrap(),
            vec![
                "123456789012345678".to_string(),
                "123456789012345679".to_string(),
            ]
        );

        let alias_parsed: BulkDeleteMessagesRequest =
            serde_json::from_str(r#"{"messages":["123456789012345680"]}"#).unwrap();
        assert_eq!(
            validate_bulk_delete_ids(alias_parsed).unwrap(),
            vec!["123456789012345680".to_string()]
        );

        let empty: BulkDeleteMessagesRequest =
            serde_json::from_str(r#"{"message_ids":[]}"#).unwrap();
        match validate_bulk_delete_ids(empty) {
            Err(AppError::Coded { code, errors, .. }) => {
                assert_eq!(code.as_str(), "INVALID_FORM_BODY");
                assert_eq!(errors[0].code, "MESSAGE_IDS_CANNOT_BE_EMPTY");
            }
            other => panic!("unexpected result: {other:?}"),
        }

        let missing: BulkDeleteMessagesRequest = serde_json::from_str(r#"{}"#).unwrap();
        match validate_bulk_delete_ids(missing) {
            Err(AppError::Coded { errors, .. }) => {
                assert_eq!(errors[0].code, "MESSAGE_IDS_CANNOT_BE_EMPTY");
            }
            other => panic!("unexpected result: {other:?}"),
        }

        let too_many = BulkDeleteMessagesRequest {
            message_ids: Some(
                (0..=MAX_BULK_DELETE_MESSAGES)
                    .map(|i| (123456789012345678_u64 + i as u64).to_string())
                    .collect(),
            ),
            messages: None,
        };
        match validate_bulk_delete_ids(too_many) {
            Err(AppError::Coded { errors, .. }) => {
                assert_eq!(errors[0].code, "CANNOT_DELETE_MORE_THAN_100_MESSAGES");
            }
            other => panic!("unexpected result: {other:?}"),
        }

        let invalid_sf = BulkDeleteMessagesRequest {
            message_ids: Some(vec!["not-a-snowflake".to_string()]),
            messages: None,
        };
        match validate_bulk_delete_ids(invalid_sf) {
            Err(AppError::Coded { errors, .. }) => {
                assert_eq!(errors[0].code, "INVALID_FORMAT");
            }
            other => panic!("unexpected result: {other:?}"),
        }
    }
}
