use std::collections::HashMap;
use std::sync::Arc;

use chrono::Utc;
use serde_json::Value;
use sqlx::{MySql, QueryBuilder};

use crate::AppState;
use crate::constants::audit_log::AuditLogActionType;
use crate::constants::channel::{ChannelType, OverwriteType};
use crate::constants::flags::{PermissionFlags, UserFlags};
use crate::constants::gateway::events;
use crate::constants::guild::{
    FEATURE_ANIMATED_BANNER, FEATURE_ANIMATED_ICON, FEATURE_BANNER, FEATURE_INVITE_SPLASH,
    SYSTEM_CHANNEL_FLAGS_MASK, VerificationLevel, effective_guild_features,
};
use crate::constants::limits::{
    GUILD_LIST_PERMISSION_LIMIT, MAX_AFK_TIMEOUT, MAX_DEFAULT_MESSAGE_NOTIFICATIONS,
    MAX_EXPLICIT_CONTENT_FILTER, MAX_GUILD_DESCRIPTION_LENGTH, MAX_GUILD_NAME_LENGTH,
    MAX_GUILDS_PAGE_LIMIT, MAX_SPLASH_CARD_ALIGNMENT, MAX_VERIFICATION_LEVEL, MIN_AFK_TIMEOUT,
};
use crate::error::{AppError, ValidationCode};
use crate::models::audit_log::{AuditLogChange, AuditLogOptions};
use crate::models::gateway::events::GuildDeleteEvent;
use crate::models::guild::{Guild, GuildRow};
use crate::models::rest::guilds::{
    CreateGuildRequest, ListGuildsQuery, TransferGuildOwnershipRequest, UpdateGuildRequest,
};
use crate::models::role::RolePerm;
use crate::services::media_service::{
    self, MediaPatch, MediaStorageTarget, MediaUploadKind, strip_animation_prefix,
};
use crate::services::{
    attachment_service, audit_log_service, auth_service, channel, emoji_service,
    entitlement_service, member_service, permission_service, queries, role, sticker_service,
    storage_service,
};
use crate::settings::GuildCreationPolicy;
use crate::utils::snowflake::{DISCORD_SNOWFLAKE, validate_snowflake};
use crate::utils::validation::{reject_control_chars, reject_multiline_control_chars};

use super::gateway::dispatch_guild_create_to_user;
use super::template::prepare_template;

pub async fn create_guild(
    state: &AppState,
    payload: CreateGuildRequest,
    owner_id: &str,
) -> Result<Guild, AppError> {
    let name = payload.name.trim();
    if name.is_empty() || name.chars().count() > MAX_GUILD_NAME_LENGTH {
        return Err(AppError::validation(
            "name",
            ValidationCode::StringLengthInvalid,
            "String length must be between 1 and 100 characters.",
        ));
    }
    reject_control_chars("name", name)?;

    let settings = state.settings();
    if payload
        .icon
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
    {
        media_service::ensure_uploads_enabled(settings.media.uploads_enabled, "icon")?;
    }
    let base_features = effective_guild_features(false, 0, settings.community.premium_everyone);
    let icon_media =
        MediaPatch::parse_optional("icon", payload.icon.as_deref(), MediaUploadKind::GuildIcon)
            .await?;
    if let Some(ref decoded) = icon_media {
        validate_guild_icon_upload(&base_features, decoded.animated)?;
    }
    let icon_hash = icon_media.as_ref().map(|d| d.asset_hash.as_str());
    let max_voice_bitrate = entitlement_service::max_voice_bitrate_for_features(&base_features);
    let guild_id = DISCORD_SNOWFLAKE.generate(None).to_string();
    let prepared_template = payload
        .template
        .map(|tpl| prepare_template(&guild_id, tpl, max_voice_bitrate))
        .transpose()?;

    let mut icon_written = false;
    if let Some(ref decoded) = icon_media {
        let target = MediaStorageTarget::Icon {
            guild_id: &guild_id,
            storage_hash: &decoded.storage_hash,
        };
        icon_written =
            storage_service::write_media_tracked(state, &target, Arc::clone(&decoded.bytes))
                .await?;
    }

    let create_res: Result<(), AppError> = async {
        let mut tx = state.db.begin().await?;

        let (owner_flags, owner_bot, owner_premium_flags): (u32, bool, u32) = sqlx::query_as(
            "SELECT public_flags, bot, premium_flags FROM users WHERE id = ? FOR UPDATE",
        )
        .bind(owner_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(AppError::unauthorized)?;

        if settings.community.guild_creation_policy == GuildCreationPolicy::Staff
            && !UserFlags::from_bits_truncate(owner_flags).contains(UserFlags::STAFF)
        {
            return Err(AppError::missing_permissions_with(
                "You don't have permission to create communities on this instance.",
            ));
        }

        let owner_entitlement = entitlement_service::UserEntitlement::resolve(
            &settings,
            owner_bot,
            owner_premium_flags,
        );
        let joined_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM guild_members WHERE user_id = ?")
                .bind(owner_id)
                .fetch_one(&mut *tx)
                .await?;
        if joined_count >= owner_entitlement.max_guilds {
            return Err(AppError::max_guilds());
        }

        let now = Utc::now().timestamp_millis() as u64;

        if let Some(tpl) = prepared_template {
            sqlx::query(
                r#"
                INSERT INTO guilds (
                    id, created_at, owner_id, name, icon, system_channel_id, system_channel_flags,
                    afk_timeout, verification_level, default_message_notifications, explicit_content_filter
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                "#,
            )
            .bind(&guild_id)
            .bind(now)
            .bind(owner_id)
            .bind(name)
            .bind(icon_hash)
            .bind(&tpl.system_channel_id)
            .bind(tpl.system_channel_flags)
            .bind(tpl.afk_timeout)
            .bind(tpl.verification_level)
            .bind(tpl.default_message_notifications)
            .bind(tpl.explicit_content_filter)
            .execute(&mut *tx)
            .await?;

            sqlx::query(
                "INSERT INTO roles (id, guild_id, position, name, color, permissions) VALUES (?, ?, 0, '@everyone', ?, ?)",
            )
            .bind(&guild_id)
            .bind(&guild_id)
            .bind(tpl.everyone_color)
            .bind(tpl.everyone_permissions)
            .execute(&mut *tx)
            .await?;

            for chunk in tpl.roles.chunks(500) {
                let mut qb = QueryBuilder::<MySql>::new(
                    "INSERT INTO roles (id, guild_id, position, name, color, unicode_emoji, hoist, mentionable, permissions) ",
                );
                qb.push_values(chunk, |mut b, r| {
                    b.push_bind(&r.id)
                        .push_bind(&guild_id)
                        .push_bind(r.position)
                        .push_bind(&r.name)
                        .push_bind(r.color)
                        .push_bind(&r.unicode_emoji)
                        .push_bind(r.hoist)
                        .push_bind(r.mentionable)
                        .push_bind(r.permissions);
                });
                qb.build().execute(&mut *tx).await?;
            }

            // Insert categories before children so parent_id FKs resolve cleanly in batched inserts.
            let (cats, non_cats): (Vec<&_>, Vec<&_>) = tpl
                .channels
                .iter()
                .partition(|ch| ch.kind == ChannelType::GuildCategory as u32);
            for group in [cats, non_cats] {
                for chunk in group.chunks(500) {
                    let mut qb = QueryBuilder::<MySql>::new(
                        "INSERT INTO channels (id, type, position, guild_id, parent_id, name, topic, nsfw, rate_limit_per_user, bitrate, user_limit, voice_connection_limit) ",
                    );
                    qb.push_values(chunk, |mut b, ch| {
                        b.push_bind(&ch.id)
                            .push_bind(ch.kind)
                            .push_bind(ch.position)
                            .push_bind(&guild_id)
                            .push_bind(&ch.parent_id)
                            .push_bind(&ch.name)
                            .push_bind(&ch.topic)
                            .push_bind(ch.nsfw)
                            .push_bind(ch.rate_limit_per_user)
                            .push_bind(ch.bitrate)
                            .push_bind(ch.user_limit)
                            .push_bind(ch.voice_connection_limit);
                    });
                    qb.build().execute(&mut *tx).await?;
                }
            }

            let all_overwrites: Vec<(&str, &str, u64, u64)> = tpl
                .channels
                .iter()
                .flat_map(|ch| {
                    ch.overwrites
                        .iter()
                        .map(move |ow| (ch.id.as_str(), ow.target_id.as_str(), ow.allow, ow.deny))
                })
                .collect();
            for chunk in all_overwrites.chunks(500) {
                let mut qb = QueryBuilder::<MySql>::new(
                    "INSERT INTO channel_permission_overwrites (type, channel_id, target_id, allow, deny) ",
                );
                qb.push_values(chunk, |mut b, (ch_id, target_id, allow, deny)| {
                    b.push_bind(OverwriteType::Role as u32)
                        .push_bind(*ch_id)
                        .push_bind(*target_id)
                        .push_bind(*allow)
                        .push_bind(*deny);
                });
                qb.build().execute(&mut *tx).await?;
            }
        } else {
            let text_category_id = DISCORD_SNOWFLAKE.generate(None).to_string();
            let voice_category_id = DISCORD_SNOWFLAKE.generate(None).to_string();
            let system_channel_id = DISCORD_SNOWFLAKE.generate(None).to_string();
            let afk_channel_id = DISCORD_SNOWFLAKE.generate(None).to_string();
            let default_permissions = PermissionFlags::DEFAULT_EVERYONE.bits();

            let default_channels = [
                (
                    &text_category_id,
                    ChannelType::GuildCategory,
                    0u32,
                    None,
                    "Text channels",
                ),
                (
                    &voice_category_id,
                    ChannelType::GuildCategory,
                    1u32,
                    None,
                    "Voice channels",
                ),
                (
                    &system_channel_id,
                    ChannelType::GuildText,
                    0u32,
                    Some(&text_category_id),
                    "general",
                ),
                (
                    &afk_channel_id,
                    ChannelType::GuildVoice,
                    0u32,
                    Some(&voice_category_id),
                    "General",
                ),
            ];

            sqlx::query(
                "INSERT INTO guilds (id, created_at, owner_id, name, icon, system_channel_id) VALUES (?, ?, ?, ?, ?, ?)",
            )
            .bind(&guild_id)
            .bind(now)
            .bind(owner_id)
            .bind(name)
            .bind(icon_hash)
            .bind(&system_channel_id)
            .execute(&mut *tx)
            .await?;

            sqlx::query(
                "INSERT INTO roles (id, guild_id, position, name, permissions) VALUES (?, ?, 0, '@everyone', ?)",
            )
            .bind(&guild_id)
            .bind(&guild_id)
            .bind(default_permissions)
            .execute(&mut *tx)
            .await?;

            for (id, kind, position, parent_id, ch_name) in default_channels {
                sqlx::query(
                    "INSERT INTO channels (id, type, position, guild_id, parent_id, name) VALUES (?, ?, ?, ?, ?, ?)",
                )
                .bind(id)
                .bind(kind as u32)
                .bind(position)
                .bind(&guild_id)
                .bind(parent_id)
                .bind(ch_name)
                .execute(&mut *tx)
                .await?;

                sqlx::query(
                    "INSERT INTO channel_permission_overwrites (type, channel_id, target_id) VALUES (?, ?, ?)",
                )
                .bind(OverwriteType::Role as u32)
                .bind(id)
                .bind(&guild_id)
                .execute(&mut *tx)
                .await?;
            }
        }

        sqlx::query(
            "INSERT INTO guild_members (guild_id, user_id, joined_at, join_source_type) VALUES (?, ?, ?, ?)",
        )
        .bind(&guild_id)
        .bind(owner_id)
        .bind(now)
        .bind(crate::constants::audit_log::JoinSourceType::Creator as u8)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(())
    }
    .await;

    if let Err(err) = create_res {
        if icon_written && let Some(ref decoded) = icon_media {
            storage_service::remove_media_tracked(
                state,
                &MediaStorageTarget::Icon {
                    guild_id: &guild_id,
                    storage_hash: &decoded.storage_hash,
                },
            )
            .await;
        }
        return Err(err);
    }

    state.add_user_guild(owner_id, &guild_id).await;

    let guild_row = sqlx::query_as::<_, GuildRow>("SELECT * FROM guilds WHERE id = ?")
        .bind(&guild_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(AppError::unknown_guild)?;
    dispatch_guild_create_to_user(state, &guild_id, owner_id).await?;

    let settings = state.settings();
    Ok(Guild::from_row_with_settings(&settings, guild_row))
}

pub async fn get_guild(
    state: &AppState,
    guild_id: &str,
    user_id: &str,
    can_use_threads: bool,
) -> Result<Guild, AppError> {
    let base = sqlx::query_as::<_, GuildRow>("SELECT * FROM guilds WHERE id = ?")
        .bind(guild_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(AppError::unknown_guild)?;

    member_service::require_member(state, guild_id, user_id).await?;

    let mut roles = role::fetch_guild_roles(state, guild_id).await?;
    let all_channels = channel::fetch_guild_channels(state, guild_id).await?;
    let role_perms: Vec<RolePerm> = roles
        .iter()
        .map(|r| RolePerm {
            id: r.id.clone(),
            permissions: r.permissions,
        })
        .collect();
    if !can_use_threads {
        let mask = !PermissionFlags::THREAD_GATED_BITS.bits();
        for r in &mut roles {
            r.permissions &= mask;
        }
    }
    let member_roles = if base.owner_id == user_id {
        Vec::new()
    } else {
        queries::fetch_member_roles(&state.db, guild_id, user_id).await?
    };
    let mut channels = permission_service::filter_visible_channels_with_context(
        &base.owner_id,
        guild_id,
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

    let member_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM guild_members WHERE guild_id = ?")
            .bind(guild_id)
            .fetch_one(&state.db)
            .await?;

    let emojis = emoji_service::fetch_guild_emojis(state, guild_id).await?;
    let stickers = sticker_service::fetch_guild_stickers(state, guild_id).await?;

    let online_count = state.count_guild_online(guild_id).await;

    let settings = state.settings();
    let mut guild = Guild::from_row_with_settings(&settings, base);
    guild.roles = Some(roles);
    guild.emojis = Some(emojis);
    guild.stickers = Some(stickers);
    guild.channels = Some(channels);
    guild.member_count = Some(member_count.max(1) as u64);
    guild.online_count = Some(online_count);

    Ok(guild)
}

pub async fn update_guild(
    state: &AppState,
    guild_id: &str,
    user_id: &str,
    payload: UpdateGuildRequest,
    audit_reason: Option<&str>,
) -> Result<Guild, AppError> {
    let perms = permission_service::compute_guild_permissions(state, guild_id, user_id).await?;
    if !perms.contains(PermissionFlags::MANAGE_GUILD) {
        return Err(AppError::missing_permissions());
    }

    let validated_name = if let Some(raw_name) = &payload.name {
        let trimmed = raw_name.trim();
        if trimmed.is_empty() || trimmed.chars().count() > MAX_GUILD_NAME_LENGTH {
            return Err(AppError::validation(
                "name",
                ValidationCode::StringLengthInvalid,
                "String length must be between 1 and 100 characters.",
            ));
        }
        reject_control_chars("name", trimmed)?;
        Some(trimmed.to_string())
    } else {
        None
    };

    let validated_description = if let Some(description) = &payload.description {
        let value = description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(text) = value {
            if text.chars().count() > MAX_GUILD_DESCRIPTION_LENGTH {
                return Err(AppError::validation(
                    "description",
                    ValidationCode::ContentExceedsMaxLength,
                    "Description must not exceed 300 characters.",
                ));
            }
            reject_multiline_control_chars("description", text)?;
        }
        Some(value.map(str::to_string))
    } else {
        None
    };

    if let Some(alignment) = payload.splash_card_alignment
        && alignment > MAX_SPLASH_CARD_ALIGNMENT
    {
        return Err(AppError::validation(
            "splash_card_alignment",
            ValidationCode::ValueMustBeIntegerInRange,
            "Splash card alignment must be between 0 and 2.",
        ));
    }

    let settings = state.settings();
    media_service::ensure_patch_upload_allowed(
        settings.media.uploads_enabled,
        "icon",
        &payload.icon,
    )?;
    media_service::ensure_patch_upload_allowed(
        settings.media.uploads_enabled,
        "banner",
        &payload.banner,
    )?;
    media_service::ensure_patch_upload_allowed(
        settings.media.uploads_enabled,
        "splash",
        &payload.splash,
    )?;
    media_service::ensure_patch_upload_allowed(
        settings.media.uploads_enabled,
        "embed_splash",
        &payload.embed_splash,
    )?;
    let icon_patch = MediaPatch::parse("icon", &payload.icon, MediaUploadKind::GuildIcon).await?;
    let banner_patch =
        MediaPatch::parse("banner", &payload.banner, MediaUploadKind::GuildBanner).await?;
    let splash_patch =
        MediaPatch::parse("splash", &payload.splash, MediaUploadKind::GuildSplash).await?;
    let embed_splash_patch = MediaPatch::parse(
        "embed_splash",
        &payload.embed_splash,
        MediaUploadKind::GuildEmbedSplash,
    )
    .await?;

    if matches!(&icon_patch, MediaPatch::Upload(d) if d.animated)
        || matches!(&banner_patch, MediaPatch::Upload(_))
        || matches!(&splash_patch, MediaPatch::Upload(_))
        || matches!(&embed_splash_patch, MediaPatch::Upload(_))
    {
        let guild_meta: (bool, u32) =
            sqlx::query_as("SELECT discoverable, feature_flags FROM guilds WHERE id = ?")
                .bind(guild_id)
                .fetch_optional(&state.db)
                .await?
                .ok_or_else(AppError::unknown_guild)?;
        let pre_features = effective_guild_features(
            guild_meta.0,
            guild_meta.1,
            settings.community.premium_everyone,
        );
        validate_guild_media_patches(
            &pre_features,
            &icon_patch,
            &banner_patch,
            &splash_patch,
            &embed_splash_patch,
        )?;
    }

    let mut written_targets: Vec<MediaStorageTarget<'_>> = Vec::new();
    let write_res: Result<(), AppError> = async {
        if let MediaPatch::Upload(ref decoded) = icon_patch {
            let target = MediaStorageTarget::Icon {
                guild_id,
                storage_hash: &decoded.storage_hash,
            };
            if storage_service::write_media_tracked(state, &target, Arc::clone(&decoded.bytes))
                .await?
            {
                written_targets.push(target);
            }
        }
        if let MediaPatch::Upload(ref decoded) = banner_patch {
            let target = MediaStorageTarget::Banner {
                owner_id: guild_id,
                storage_hash: &decoded.storage_hash,
            };
            if storage_service::write_media_tracked(state, &target, Arc::clone(&decoded.bytes))
                .await?
            {
                written_targets.push(target);
            }
        }
        if let MediaPatch::Upload(ref decoded) = splash_patch {
            let target = MediaStorageTarget::Splash {
                guild_id,
                storage_hash: &decoded.storage_hash,
            };
            if storage_service::write_media_tracked(state, &target, Arc::clone(&decoded.bytes))
                .await?
            {
                written_targets.push(target);
            }
        }
        if let MediaPatch::Upload(ref decoded) = embed_splash_patch {
            let target = MediaStorageTarget::EmbedSplash {
                guild_id,
                storage_hash: &decoded.storage_hash,
            };
            if storage_service::write_media_tracked(state, &target, Arc::clone(&decoded.bytes))
                .await?
            {
                written_targets.push(target);
            }
        }
        Ok(())
    }
    .await;

    if let Err(err) = write_res {
        for target in &written_targets {
            storage_service::remove_media_tracked(state, target).await;
        }
        return Err(err);
    }

    let tx_res: Result<(GuildRow, GuildRow, bool), AppError> = async {
        let mut tx = state.db.begin().await?;

        let current = sqlx::query_as::<_, GuildRow>("SELECT * FROM guilds WHERE id = ? FOR UPDATE")
            .bind(guild_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(AppError::unknown_guild)?;

        let tx_features = effective_guild_features(
            current.discoverable,
            current.feature_flags,
            settings.community.premium_everyone,
        );
        validate_guild_media_patches(
            &tx_features,
            &icon_patch,
            &banner_patch,
            &splash_patch,
            &embed_splash_patch,
        )?;

        let mut query = QueryBuilder::<MySql>::new("UPDATE guilds SET ");
        let mut sep = query.separated(", ");
        let mut has_updates = false;

        if let Some(ref name_val) = validated_name {
            sep.push("name = ");
            sep.push_bind_unseparated(name_val.as_str());
            has_updates = true;
        }

        match &icon_patch {
            MediaPatch::Unchanged => {}
            MediaPatch::Clear => {
                sep.push("icon = ");
                sep.push_bind_unseparated(Option::<String>::None);
                has_updates = true;
            }
            MediaPatch::Upload(decoded) => {
                sep.push("icon = ");
                sep.push_bind_unseparated(Some(decoded.asset_hash.as_str()));
                has_updates = true;
            }
        }

        match &banner_patch {
            MediaPatch::Unchanged => {}
            MediaPatch::Clear => {
                sep.push("banner = ");
                sep.push_bind_unseparated(Option::<String>::None);
                sep.push("banner_width = ");
                sep.push_bind_unseparated(Option::<u32>::None);
                sep.push("banner_height = ");
                sep.push_bind_unseparated(Option::<u32>::None);
                has_updates = true;
            }
            MediaPatch::Upload(decoded) => {
                sep.push("banner = ");
                sep.push_bind_unseparated(Some(decoded.asset_hash.as_str()));
                sep.push("banner_width = ");
                sep.push_bind_unseparated(Some(decoded.width));
                sep.push("banner_height = ");
                sep.push_bind_unseparated(Some(decoded.height));
                has_updates = true;
            }
        }

        match &splash_patch {
            MediaPatch::Unchanged => {}
            MediaPatch::Clear => {
                sep.push("splash = ");
                sep.push_bind_unseparated(Option::<String>::None);
                sep.push("splash_width = ");
                sep.push_bind_unseparated(Option::<u32>::None);
                sep.push("splash_height = ");
                sep.push_bind_unseparated(Option::<u32>::None);
                has_updates = true;
            }
            MediaPatch::Upload(decoded) => {
                sep.push("splash = ");
                sep.push_bind_unseparated(Some(decoded.asset_hash.as_str()));
                sep.push("splash_width = ");
                sep.push_bind_unseparated(Some(decoded.width));
                sep.push("splash_height = ");
                sep.push_bind_unseparated(Some(decoded.height));
                has_updates = true;
            }
        }

        if let Some(alignment) = payload.splash_card_alignment {
            sep.push("splash_card_alignment = ");
            sep.push_bind_unseparated(alignment);
            has_updates = true;
        }

        match &embed_splash_patch {
            MediaPatch::Unchanged => {}
            MediaPatch::Clear => {
                sep.push("embed_splash = ");
                sep.push_bind_unseparated(Option::<String>::None);
                sep.push("embed_splash_width = ");
                sep.push_bind_unseparated(Option::<u32>::None);
                sep.push("embed_splash_height = ");
                sep.push_bind_unseparated(Option::<u32>::None);
                has_updates = true;
            }
            MediaPatch::Upload(decoded) => {
                sep.push("embed_splash = ");
                sep.push_bind_unseparated(Some(decoded.asset_hash.as_str()));
                sep.push("embed_splash_width = ");
                sep.push_bind_unseparated(Some(decoded.width));
                sep.push("embed_splash_height = ");
                sep.push_bind_unseparated(Some(decoded.height));
                has_updates = true;
            }
        }

        if let Some(ref desc_opt) = validated_description {
            sep.push("description = ");
            sep.push_bind_unseparated(desc_opt.as_deref());
            has_updates = true;
        }

        if let Some(system_channel_id) = &payload.system_channel_id {
            let value = match system_channel_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(cid) => {
                    validate_snowflake("system_channel_id", cid)?;
                    let ch_type: Option<u32> = sqlx::query_scalar(
                        "SELECT type FROM channels WHERE id = ? AND guild_id = ?",
                    )
                    .bind(cid)
                    .bind(guild_id)
                    .fetch_optional(&mut *tx)
                    .await?;
                    match ch_type {
                        None => {
                            return Err(AppError::validation(
                                "system_channel_id",
                                ValidationCode::SystemChannelMustBeInGuild,
                                "System channel must belong to this community.",
                            ));
                        }
                        Some(t)
                            if t != ChannelType::GuildText as u32
                                && t != ChannelType::GuildAnnouncement as u32 =>
                        {
                            return Err(AppError::validation(
                                "system_channel_id",
                                ValidationCode::SystemChannelMustBeText,
                                "System channel must be a text or announcement channel.",
                            ));
                        }
                        Some(_) => Some(cid.to_string()),
                    }
                }
                None => None,
            };
            sep.push("system_channel_id = ");
            sep.push_bind_unseparated(value);
            has_updates = true;
        }

        if let Some(flags) = payload.system_channel_flags {
            sep.push("system_channel_flags = ");
            sep.push_bind_unseparated(flags & SYSTEM_CHANNEL_FLAGS_MASK);
            has_updates = true;
        }

        if let Some(rules_channel_id) = &payload.rules_channel_id {
            let value = match rules_channel_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(cid) => {
                    validate_snowflake("rules_channel_id", cid)?;
                    let ch_type: Option<u32> = sqlx::query_scalar(
                        "SELECT type FROM channels WHERE id = ? AND guild_id = ?",
                    )
                    .bind(cid)
                    .bind(guild_id)
                    .fetch_optional(&mut *tx)
                    .await?;
                    match ch_type {
                        None => {
                            return Err(AppError::validation(
                                "rules_channel_id",
                                ValidationCode::InvalidFormat,
                                "Rules channel must belong to this community.",
                            ));
                        }
                        Some(t)
                            if t != ChannelType::GuildText as u32
                                && t != ChannelType::GuildAnnouncement as u32 =>
                        {
                            return Err(AppError::validation(
                                "rules_channel_id",
                                ValidationCode::InvalidFormat,
                                "Rules channel must be a text or announcement channel.",
                            ));
                        }
                        Some(_) => Some(cid.to_string()),
                    }
                }
                None => None,
            };
            sep.push("rules_channel_id = ");
            sep.push_bind_unseparated(value);
            has_updates = true;
        }

        if let Some(afk_channel_id) = &payload.afk_channel_id {
            let value = match afk_channel_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(cid) => {
                    validate_snowflake("afk_channel_id", cid)?;
                    let ch_type: Option<u32> = sqlx::query_scalar(
                        "SELECT type FROM channels WHERE id = ? AND guild_id = ?",
                    )
                    .bind(cid)
                    .bind(guild_id)
                    .fetch_optional(&mut *tx)
                    .await?;
                    match ch_type {
                        None => {
                            return Err(AppError::validation(
                                "afk_channel_id",
                                ValidationCode::AfkChannelMustBeInGuild,
                                "AFK channel must belong to this community.",
                            ));
                        }
                        Some(t) if t != ChannelType::GuildVoice as u32 => {
                            return Err(AppError::validation(
                                "afk_channel_id",
                                ValidationCode::AfkChannelMustBeVoice,
                                "AFK channel must be a voice channel.",
                            ));
                        }
                        Some(_) => Some(cid.to_string()),
                    }
                }
                None => None,
            };
            sep.push("afk_channel_id = ");
            sep.push_bind_unseparated(value);
            has_updates = true;
        }

        if let Some(timeout) = payload.afk_timeout {
            if !(MIN_AFK_TIMEOUT..=MAX_AFK_TIMEOUT).contains(&timeout) {
                return Err(AppError::validation(
                    "afk_timeout",
                    ValidationCode::ValueMustBeIntegerInRange,
                    "AFK timeout must be between 60 and 3600 seconds.",
                ));
            }
            sep.push("afk_timeout = ");
            sep.push_bind_unseparated(timeout);
            has_updates = true;
        }

        if let Some(notif) = payload.default_message_notifications {
            if notif > MAX_DEFAULT_MESSAGE_NOTIFICATIONS {
                return Err(AppError::validation(
                    "default_message_notifications",
                    ValidationCode::ValueMustBeIntegerInRange,
                    "Invalid default message notifications value.",
                ));
            }
            sep.push("default_message_notifications = ");
            sep.push_bind_unseparated(notif);
            has_updates = true;
        }

        if let Some(level) = payload.verification_level {
            if level > MAX_VERIFICATION_LEVEL {
                return Err(AppError::validation(
                    "verification_level",
                    ValidationCode::ValueMustBeIntegerInRange,
                    "Verification level must be between 0 and 3.",
                ));
            }
            if current.discoverable && level < VerificationLevel::Low as u8 {
                return Err(AppError::validation(
                    "verification_level",
                    ValidationCode::DiscoverableGuildVerificationLevelTooLow,
                    "Discoverable communities must have at least low verification level.",
                ));
            }
            sep.push("verification_level = ");
            sep.push_bind_unseparated(level);
            has_updates = true;
        }

        if let Some(filter) = payload.explicit_content_filter {
            if filter > MAX_EXPLICIT_CONTENT_FILTER {
                return Err(AppError::validation(
                    "explicit_content_filter",
                    ValidationCode::ValueMustBeIntegerInRange,
                    "Explicit content filter must be between 0 and 2.",
                ));
            }
            sep.push("explicit_content_filter = ");
            sep.push_bind_unseparated(filter);
            has_updates = true;
        }

        let resolved_nsfw = if let Some(nsfw) = payload.nsfw {
            Some(nsfw)
        } else if let Some(nsfw_level) = payload.nsfw_level {
            match nsfw_level {
                0 | 2 => Some(false),
                1 | 3 => Some(true),
                _ => {
                    return Err(AppError::validation(
                        "nsfw_level",
                        ValidationCode::ValueMustBeIntegerInRange,
                        "Invalid NSFW level value.",
                    ));
                }
            }
        } else {
            None
        };
        if let Some(nsfw) = resolved_nsfw {
            sep.push("nsfw = ");
            sep.push_bind_unseparated(nsfw);
            has_updates = true;
        }

        if !has_updates {
            tx.commit().await?;
            return Ok((current.clone(), current, false));
        }

        query.push(" WHERE id = ");
        query.push_bind(guild_id);
        query.build().execute(&mut *tx).await?;

        let updated_base = sqlx::query_as::<_, GuildRow>("SELECT * FROM guilds WHERE id = ?")
            .bind(guild_id)
            .fetch_one(&mut *tx)
            .await?;

        tx.commit().await?;
        Ok((current, updated_base, true))
    }
    .await;

    let (current, updated_base, changed) = match tx_res {
        Ok(val) => val,
        Err(err) => {
            for target in &written_targets {
                storage_service::remove_media_tracked(state, target).await;
            }
            return Err(err);
        }
    };

    let settings = state.settings();
    if !changed {
        return Ok(Guild::from_row_with_settings(&settings, current));
    }

    if !matches!(icon_patch, MediaPatch::Unchanged) {
        let old_target = current
            .icon
            .as_deref()
            .map(strip_animation_prefix)
            .map(|h| MediaStorageTarget::Icon {
                guild_id,
                storage_hash: h,
            });
        storage_service::delete_replaced_asset_tracked(
            state,
            old_target,
            current.icon.as_deref(),
            icon_patch.new_hash(),
        )
        .await;
    }

    if !matches!(banner_patch, MediaPatch::Unchanged) {
        let old_target = current
            .banner
            .as_deref()
            .map(strip_animation_prefix)
            .map(|h| MediaStorageTarget::Banner {
                owner_id: guild_id,
                storage_hash: h,
            });
        storage_service::delete_replaced_asset_tracked(
            state,
            old_target,
            current.banner.as_deref(),
            banner_patch.new_hash(),
        )
        .await;
    }

    if !matches!(splash_patch, MediaPatch::Unchanged) {
        let old_target = current
            .splash
            .as_deref()
            .map(strip_animation_prefix)
            .map(|h| MediaStorageTarget::Splash {
                guild_id,
                storage_hash: h,
            });
        storage_service::delete_replaced_asset_tracked(
            state,
            old_target,
            current.splash.as_deref(),
            splash_patch.new_hash(),
        )
        .await;
    }

    if !matches!(embed_splash_patch, MediaPatch::Unchanged) {
        let old_target = current
            .embed_splash
            .as_deref()
            .map(strip_animation_prefix)
            .map(|h| MediaStorageTarget::EmbedSplash {
                guild_id,
                storage_hash: h,
            });
        storage_service::delete_replaced_asset_tracked(
            state,
            old_target,
            current.embed_splash.as_deref(),
            embed_splash_patch.new_hash(),
        )
        .await;
    }

    let prev_snapshot = guild_audit_snapshot(&Guild::from_row_with_settings(&settings, current));
    let updated = Guild::from_row_with_settings(&settings, updated_base);
    state
        .dispatch_guild(events::GUILD_UPDATE, &updated, guild_id)
        .await;

    let next_snapshot = guild_audit_snapshot(&updated);
    audit_log_service::record_best_effort(
        state,
        audit_log_service::RecordAuditLog {
            guild_id,
            actor_id: user_id,
            action: AuditLogActionType::GuildUpdate,
            target_id: Some(guild_id),
            reason: audit_reason,
            options: AuditLogOptions::default(),
            changes: audit_log_service::compute_snapshot_changes(
                Some(&prev_snapshot),
                Some(&next_snapshot),
            ),
        },
    )
    .await;

    Ok(updated)
}

fn guild_audit_snapshot(guild: &Guild) -> Vec<(&'static str, Value)> {
    let opt_str = |v: &Option<String>| {
        v.as_deref()
            .map_or(Value::Null, |s| Value::String(s.to_string()))
    };
    vec![
        ("name", Value::String(guild.name.clone())),
        ("owner_id", Value::String(guild.owner_id.clone())),
        ("vanity_url_code", opt_str(&guild.vanity_url_code)),
        ("icon_hash", opt_str(&guild.icon)),
        ("banner_hash", opt_str(&guild.banner)),
        ("splash_hash", opt_str(&guild.splash)),
        (
            "splash_card_alignment",
            Value::from(guild.splash_card_alignment),
        ),
        ("embed_splash_hash", opt_str(&guild.embed_splash)),
        ("verification_level", Value::from(guild.verification_level)),
        ("nsfw", Value::Bool(guild.nsfw)),
        (
            "explicit_content_filter",
            Value::from(guild.explicit_content_filter),
        ),
        (
            "default_message_notifications",
            Value::from(guild.default_message_notifications),
        ),
        ("system_channel_id", opt_str(&guild.system_channel_id)),
        (
            "system_channel_flags",
            Value::from(guild.system_channel_flags),
        ),
        ("afk_channel_id", opt_str(&guild.afk_channel_id)),
        ("afk_timeout", Value::from(guild.afk_timeout)),
    ]
}

pub async fn transfer_ownership(
    state: &AppState,
    guild_id: &str,
    actor_id: &str,
    actor_is_bot: bool,
    payload: TransferGuildOwnershipRequest,
    audit_reason: Option<&str>,
) -> Result<Guild, AppError> {
    if validate_snowflake("guild_id", guild_id).is_err() {
        return Err(AppError::unknown_guild());
    }
    let new_owner_id = payload.new_owner_id.trim();
    validate_snowflake("new_owner_id", new_owner_id)?;

    let pre_owner: String = sqlx::query_scalar("SELECT owner_id FROM guilds WHERE id = ?")
        .bind(guild_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(AppError::unknown_guild)?;

    if pre_owner != actor_id {
        member_service::require_member(state, guild_id, actor_id).await?;
        return Err(AppError::missing_permissions());
    }
    if new_owner_id == actor_id {
        return Err(AppError::validation(
            "new_owner_id",
            ValidationCode::InvalidFormat,
            "Selected member is already the owner of this community.",
        ));
    }

    if !actor_is_bot {
        auth_service::verify_sudo_password(state, actor_id, payload.password.as_deref()).await?;
    }

    let mut tx = state.db.begin().await?;
    let current = sqlx::query_as::<_, GuildRow>("SELECT * FROM guilds WHERE id = ? FOR UPDATE")
        .bind(guild_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(AppError::unknown_guild)?;

    if current.owner_id != actor_id {
        return Err(AppError::missing_permissions());
    }
    if new_owner_id == current.owner_id {
        return Err(AppError::validation(
            "new_owner_id",
            ValidationCode::InvalidFormat,
            "Selected member is already the owner of this community.",
        ));
    }

    let target: Option<(bool, bool)> = sqlx::query_as(
        r#"
        SELECT u.bot, u.deleted
        FROM guild_members gm
        INNER JOIN users u ON u.id = gm.user_id
        WHERE gm.guild_id = ? AND gm.user_id = ?
        LIMIT 1
        "#,
    )
    .bind(guild_id)
    .bind(new_owner_id)
    .fetch_optional(&mut *tx)
    .await?;

    let Some((target_is_bot, target_deleted)) = target else {
        return Err(AppError::unknown_member());
    };
    if target_deleted {
        return Err(AppError::unknown_member());
    }
    if target_is_bot {
        return Err(AppError::cannot_transfer_ownership_to_bot());
    }

    sqlx::query("UPDATE guilds SET owner_id = ? WHERE id = ?")
        .bind(new_owner_id)
        .bind(guild_id)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;

    let mut updated_row = current;
    let old_owner_id = std::mem::replace(&mut updated_row.owner_id, new_owner_id.to_string());

    let settings = state.settings();
    let updated = Guild::from_row_with_settings(&settings, updated_row);
    state
        .dispatch_guild(events::GUILD_UPDATE, &updated, guild_id)
        .await;
    crate::gateway::handlers::lazy_request::refresh_guild_member_lists(state, guild_id).await;
    sync_owner_channel_visibility(state, guild_id, &old_owner_id, new_owner_id).await;

    audit_log_service::record_best_effort(
        state,
        audit_log_service::RecordAuditLog {
            guild_id,
            actor_id,
            action: AuditLogActionType::GuildUpdate,
            target_id: Some(guild_id),
            reason: audit_reason,
            options: AuditLogOptions::default(),
            changes: vec![AuditLogChange {
                key: "owner_id".to_string(),
                old_value: Some(Value::String(old_owner_id)),
                new_value: Some(Value::String(new_owner_id.to_string())),
            }],
        },
    )
    .await;

    Ok(updated)
}

#[derive(serde::Serialize)]
struct MinimalChannelDelete<'a> {
    id: &'a str,
    guild_id: &'a str,
    #[serde(rename = "type")]
    kind: u32,
}

async fn sync_owner_channel_visibility(
    state: &AppState,
    guild_id: &str,
    old_owner_id: &str,
    new_owner_id: &str,
) {
    let guild_sessions = state.hub.sessions_for_guild(guild_id);
    if guild_sessions.is_empty() {
        return;
    }

    let mut old_owner_sessions = Vec::new();
    let mut new_owner_sessions = Vec::new();
    for session in guild_sessions {
        match session.user_id().as_deref() {
            Some(uid) if uid == old_owner_id => old_owner_sessions.push(session),
            Some(uid) if uid == new_owner_id => new_owner_sessions.push(session),
            _ => {}
        }
    }
    if old_owner_sessions.is_empty() && new_owner_sessions.is_empty() {
        return;
    }

    let Ok(roles) = role::fetch_guild_roles(state, guild_id).await else {
        return;
    };
    let role_perms: Vec<RolePerm> = roles
        .iter()
        .map(|r| RolePerm {
            id: r.id.clone(),
            permissions: r.permissions,
        })
        .collect();
    let Ok(channels) = channel::fetch_guild_channels(state, guild_id).await else {
        return;
    };

    let (old_roles, old_base) = if !old_owner_sessions.is_empty() {
        let r = queries::fetch_member_roles(&state.db, guild_id, old_owner_id)
            .await
            .unwrap_or_default();
        let base = permission_service::compute_base_permissions(
            new_owner_id,
            guild_id,
            old_owner_id,
            &role_perms,
            &r,
        );
        (r, base)
    } else {
        (Vec::new(), PermissionFlags::empty())
    };

    let (new_roles, prev_new_base) = if !new_owner_sessions.is_empty() {
        let r = queries::fetch_member_roles(&state.db, guild_id, new_owner_id)
            .await
            .unwrap_or_default();
        let base = permission_service::compute_base_permissions(
            old_owner_id,
            guild_id,
            new_owner_id,
            &role_perms,
            &r,
        );
        (r, base)
    } else {
        (Vec::new(), PermissionFlags::empty())
    };

    for ch in channels {
        let is_forum_like = ChannelType::is_forum_like(ch.base.kind);
        let requires_threads = ChannelType::requires_channel_threads_capability(ch.base.kind);

        if !old_owner_sessions.is_empty() && !old_base.contains(PermissionFlags::ADMINISTRATOR) {
            let perms = permission_service::compute_channel_permissions(
                old_base,
                guild_id,
                old_owner_id,
                &old_roles,
                &ch.permission_overwrites,
            );
            if !perms.contains(PermissionFlags::VIEW_CHANNEL) {
                let payload = MinimalChannelDelete {
                    id: &ch.base.id,
                    guild_id,
                    kind: ch.base.kind,
                };
                for session in &old_owner_sessions {
                    if !requires_threads || session.has_channel_threads() {
                        state.dispatch_to_sessions(
                            std::slice::from_ref(session),
                            events::CHANNEL_DELETE,
                            &payload,
                        );
                    }
                }
            }
        }

        if !new_owner_sessions.is_empty() && !prev_new_base.contains(PermissionFlags::ADMINISTRATOR)
        {
            let prev_perms = permission_service::compute_channel_permissions(
                prev_new_base,
                guild_id,
                new_owner_id,
                &new_roles,
                &ch.permission_overwrites,
            );
            if !prev_perms.contains(PermissionFlags::VIEW_CHANNEL) {
                let mut stripped = None;
                for session in &new_owner_sessions {
                    if session.has_channel_threads() {
                        state.dispatch_to_sessions(
                            std::slice::from_ref(session),
                            events::CHANNEL_CREATE,
                            &ch,
                        );
                    } else if !is_forum_like {
                        let clean = stripped.get_or_insert_with(|| {
                            let mut c = ch.clone();
                            c.strip_thread_fields();
                            c
                        });
                        state.dispatch_to_sessions(
                            std::slice::from_ref(session),
                            events::CHANNEL_CREATE,
                            clean,
                        );
                    }
                }
            }
        }
    }
}

pub async fn delete_guild(state: &AppState, guild_id: &str, user_id: &str) -> Result<(), AppError> {
    let owner_id: String = sqlx::query_scalar("SELECT owner_id FROM guilds WHERE id = ?")
        .bind(guild_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(AppError::unknown_guild)?;

    if owner_id != user_id {
        return Err(AppError::missing_permissions());
    }

    let emoji_ids = emoji_service::fetch_guild_emoji_ids(&state.db, guild_id).await;
    let sticker_ids = sticker_service::fetch_guild_sticker_ids(&state.db, guild_id).await;
    let role_ids = role::fetch_guild_role_ids(&state.db, guild_id).await;
    let channel_ids =
        attachment_service::fetch_guild_channel_and_thread_ids(&state.db, guild_id).await;

    let res = sqlx::query("DELETE FROM guilds WHERE id = ?")
        .bind(guild_id)
        .execute(&state.db)
        .await?;

    if res.rows_affected() == 0 {
        return Err(AppError::unknown_guild());
    }

    storage_service::delete_guild_media_tracked(
        state,
        guild_id,
        emoji_ids,
        sticker_ids,
        role_ids,
        channel_ids,
    )
    .await;

    state
        .dispatch_guild(
            events::GUILD_DELETE,
            &GuildDeleteEvent { id: guild_id },
            guild_id,
        )
        .await;
    state.remove_guild(guild_id).await;

    Ok(())
}

pub async fn get_user_guilds(
    state: &AppState,
    user_id: &str,
    can_use_threads: bool,
    query: ListGuildsQuery,
) -> Result<Vec<Guild>, AppError> {
    crate::utils::snowflake::validate_snowflake_opt("before", query.before.as_deref())?;
    crate::utils::snowflake::validate_snowflake_opt("after", query.after.as_deref())?;

    let limit = query
        .limit
        .unwrap_or(MAX_GUILDS_PAGE_LIMIT)
        .clamp(1, MAX_GUILDS_PAGE_LIMIT);
    let include_permissions = limit <= GUILD_LIST_PERMISSION_LIMIT;
    let with_counts = query.with_counts.unwrap_or(false);

    let mut qb = QueryBuilder::<MySql>::new(
        "SELECT g.* FROM guilds g INNER JOIN guild_members gm ON gm.guild_id = g.id WHERE gm.user_id = ",
    );
    qb.push_bind(user_id);

    if let Some(before) = &query.before {
        qb.push(" AND CAST(g.id AS UNSIGNED) < CAST(");
        qb.push_bind(before);
        qb.push(" AS UNSIGNED)");
    }
    if let Some(after) = &query.after {
        qb.push(" AND CAST(g.id AS UNSIGNED) > CAST(");
        qb.push_bind(after);
        qb.push(" AS UNSIGNED)");
    }

    qb.push(" ORDER BY CAST(g.id AS UNSIGNED) ASC LIMIT ");
    qb.push_bind(limit);

    let rows = qb.build_query_as::<GuildRow>().fetch_all(&state.db).await?;
    if rows.is_empty() {
        return Ok(vec![]);
    }

    let mut perms_by_guild: HashMap<String, u64> = HashMap::new();
    if include_permissions {
        let non_owner_ids: Vec<&str> = rows
            .iter()
            .filter(|r| r.owner_id != user_id)
            .map(|r| r.id.as_str())
            .collect();

        if !non_owner_ids.is_empty() {
            let mut pqb = QueryBuilder::<MySql>::new(
                "SELECT r.guild_id, r.permissions FROM roles r LEFT JOIN guild_member_roles gmr ON gmr.role_id = r.id AND gmr.guild_id = r.guild_id AND gmr.user_id = ",
            );
            pqb.push_bind(user_id);
            pqb.push(" WHERE r.guild_id IN (");
            let mut sep = pqb.separated(", ");
            for gid in &non_owner_ids {
                sep.push_bind(*gid);
            }
            pqb.push(") AND (r.id = r.guild_id OR gmr.role_id IS NOT NULL)");

            let perm_rows: Vec<(String, u64)> = pqb.build_query_as().fetch_all(&state.db).await?;
            for (gid, p) in perm_rows {
                *perms_by_guild.entry(gid).or_insert(0) |= p;
            }
        }
    }

    let mut member_counts: HashMap<String, i64> = HashMap::new();
    if with_counts {
        let mut cqb = QueryBuilder::<MySql>::new(
            "SELECT guild_id, COUNT(*) AS cnt FROM guild_members WHERE guild_id IN (",
        );
        let mut sep = cqb.separated(", ");
        for r in &rows {
            sep.push_bind(&r.id);
        }
        cqb.push(") GROUP BY guild_id");

        let count_rows: Vec<(String, i64)> = cqb.build_query_as().fetch_all(&state.db).await?;
        for (gid, cnt) in count_rows {
            member_counts.insert(gid, cnt);
        }
    }

    let online_counts = if with_counts {
        let ids: Vec<String> = rows.iter().map(|r| r.id.clone()).collect();
        state.hub.count_guilds_online(&ids)
    } else {
        HashMap::new()
    };

    let settings = state.settings();
    let mut guilds = Vec::with_capacity(rows.len());
    for row in rows {
        let gid = row.id.clone();
        let is_owner = row.owner_id == user_id;
        let mut guild = Guild::from_row_with_settings(&settings, row);

        if include_permissions {
            let mut perms = if is_owner {
                PermissionFlags::all().bits()
            } else {
                let raw = perms_by_guild.get(&gid).copied().unwrap_or(0);
                if PermissionFlags::from_bits_truncate(raw).contains(PermissionFlags::ADMINISTRATOR)
                {
                    PermissionFlags::all().bits()
                } else {
                    raw
                }
            };
            if !can_use_threads {
                perms &= !PermissionFlags::THREAD_GATED_BITS.bits();
            }
            guild.permissions = Some(perms.to_string());
        }

        if with_counts {
            let cnt = member_counts.get(&gid).copied().unwrap_or(1).max(1) as u64;
            guild.approximate_member_count = Some(cnt);
            guild.approximate_presence_count = Some(online_counts.get(&gid).copied().unwrap_or(0));
        }

        guilds.push(guild);
    }

    Ok(guilds)
}

fn validate_guild_icon_upload(features: &[String], animated: bool) -> Result<(), AppError> {
    if animated && !features.iter().any(|f| f == FEATURE_ANIMATED_ICON) {
        return Err(AppError::validation(
            "icon",
            ValidationCode::InvalidImageFormat,
            "Animated community icon requires the ANIMATED_ICON feature.",
        ));
    }
    Ok(())
}

fn validate_guild_media_patches(
    features: &[String],
    icon_patch: &MediaPatch,
    banner_patch: &MediaPatch,
    splash_patch: &MediaPatch,
    embed_splash_patch: &MediaPatch,
) -> Result<(), AppError> {
    if let MediaPatch::Upload(decoded) = icon_patch {
        validate_guild_icon_upload(features, decoded.animated)?;
    }
    if let MediaPatch::Upload(decoded) = banner_patch {
        if !features.iter().any(|f| f == FEATURE_BANNER) {
            return Err(AppError::validation(
                "banner",
                ValidationCode::GuildBannerRequiresFeature,
                "Community banner requires the BANNER feature.",
            ));
        }
        if decoded.animated && !features.iter().any(|f| f == FEATURE_ANIMATED_BANNER) {
            return Err(AppError::validation(
                "banner",
                ValidationCode::AnimatedGuildBannerRequiresFeature,
                "Animated community banner requires the ANIMATED_BANNER feature.",
            ));
        }
    }
    for (field, patch) in [
        ("splash", splash_patch),
        ("embed_splash", embed_splash_patch),
    ] {
        if let MediaPatch::Upload(decoded) = patch {
            if !features.iter().any(|f| f == FEATURE_INVITE_SPLASH) {
                return Err(AppError::validation(
                    field,
                    ValidationCode::GuildSplashRequiresFeature,
                    "Community splash requires the INVITE_SPLASH feature.",
                ));
            }
            if decoded.animated && !features.iter().any(|f| f == FEATURE_ANIMATED_BANNER) {
                return Err(AppError::validation(
                    field,
                    ValidationCode::AnimatedGuildBannerRequiresFeature,
                    "Animated community splash requires the ANIMATED_BANNER feature.",
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::media_service::{DecodedMedia, MediaImageFormat};

    fn sample_media(animated: bool) -> DecodedMedia {
        DecodedMedia {
            bytes: Arc::from(vec![1u8, 2, 3]),
            format: if animated {
                MediaImageFormat::Gif
            } else {
                MediaImageFormat::Png
            },
            animated,
            width: 480,
            height: 270,
            asset_hash: if animated {
                "a_0123abcd".to_string()
            } else {
                "0123abcd".to_string()
            },
            storage_hash: "0123abcd".to_string(),
            dominant_color: 0,
        }
    }

    #[test]
    fn validates_splash_and_embed_splash_feature_gates() {
        let static_patch = MediaPatch::Upload(sample_media(false));
        let anim_patch = MediaPatch::Upload(sample_media(true));
        let unchanged = MediaPatch::Unchanged;

        assert!(
            validate_guild_media_patches(&[], &unchanged, &unchanged, &static_patch, &unchanged)
                .is_err()
        );
        assert!(
            validate_guild_media_patches(&[], &unchanged, &unchanged, &unchanged, &static_patch)
                .is_err()
        );

        let splash_only = vec![FEATURE_INVITE_SPLASH.to_string()];
        assert!(
            validate_guild_media_patches(
                &splash_only,
                &unchanged,
                &unchanged,
                &static_patch,
                &static_patch,
            )
            .is_ok()
        );
        assert!(
            validate_guild_media_patches(
                &splash_only,
                &unchanged,
                &unchanged,
                &anim_patch,
                &unchanged,
            )
            .is_err()
        );

        let splash_anim = vec![
            FEATURE_INVITE_SPLASH.to_string(),
            FEATURE_ANIMATED_BANNER.to_string(),
        ];
        assert!(
            validate_guild_media_patches(
                &splash_anim,
                &unchanged,
                &unchanged,
                &anim_patch,
                &anim_patch,
            )
            .is_ok()
        );
    }

    #[test]
    fn default_guild_list_limit_includes_permissions() {
        const {
            assert!(GUILD_LIST_PERMISSION_LIMIT >= MAX_GUILDS_PAGE_LIMIT);
        }
    }
}
