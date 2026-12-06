use std::collections::HashMap;
use std::sync::Arc;

use sqlx::{FromRow, MySql, QueryBuilder};

use crate::AppState;
use crate::constants::flags::UserFlags;
use crate::constants::gateway::events;
use crate::constants::limits::{
    MAX_BIO_LENGTH, MAX_GLOBAL_NAME_LENGTH, MAX_PRONOUNS_LENGTH, MAX_THEME_COLORS,
};
use crate::constants::user::DEFAULT_DISCRIMINATOR;
use crate::error::{AppError, ValidationCode};
use crate::models::gateway::events::GuildMemberUpdateEvent;
use crate::models::guild_member::{GuildMemberFields, GuildMemberResponse};
use crate::models::rest::users::{
    CheckTagQuery, CheckTagResponse, GetProfileQuery, MutualGuild, ProfileBadgePreviewRequest,
    ProfileBadgePreviewResponse, UpdateProfileRequest, UpdateUserRequest, UserProfileResponse,
};
use crate::models::user::{CurrentUser, PartialUser, UserProfileData, UserProfileRow, UserRow};
use crate::services::auth_service;
use crate::services::entitlement_service::{
    BadgeBuildInput, UserEntitlement, apply_badge_flag_settings, apply_legacy_premium_badge_hidden,
    build_profile_badges, parse_hidden_profile_badges, serialize_hidden_profile_badges,
    validate_and_normalize_hidden_badges,
};
use crate::services::media_service::{
    self, MediaPatch, MediaStorageTarget, MediaUploadKind, strip_animation_prefix,
};
use crate::services::storage_service;
use crate::settings::TagStyle;
use crate::utils::snowflake::validate_snowflake;
use crate::utils::validation::{
    normalize_optional_text, reject_control_chars, reject_multiline_control_chars,
    validate_color_opt,
};

#[derive(FromRow)]
struct MutualGuildRow {
    id: String,
    nick: Option<String>,
}

#[derive(FromRow)]
struct UserUpdateStateRow {
    bot: bool,
    username: String,
    discriminator: String,
    avatar: Option<String>,
    banner: Option<String>,
    premium_flags: u32,
    hidden_profile_badges: Option<String>,
}

fn validate_discriminator_change(
    tag_style: TagStyle,
    custom_discriminator_unlocked: bool,
    current: &str,
    candidate: &str,
) -> Result<(), AppError> {
    if candidate == current {
        return Ok(());
    }
    if tag_style == TagStyle::None {
        return Err(AppError::validation(
            "discriminator",
            ValidationCode::DiscriminatorNotSupportedOnInstance,
            "Discriminators cannot be changed when tag style is 'none'.",
        ));
    }
    if candidate == DEFAULT_DISCRIMINATOR {
        return Err(AppError::validation(
            "discriminator",
            ValidationCode::InvalidFormat,
            "Discriminator must be between 0001 and 9999.",
        ));
    }
    if !custom_discriminator_unlocked {
        return Err(AppError::validation(
            "discriminator",
            ValidationCode::CustomDiscriminatorRequiresPremium,
            "Custom discriminators require premium.",
        ));
    }
    Ok(())
}

fn normalize_discriminator_input(field: &'static str, raw: &str) -> Result<String, AppError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 4 || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Err(AppError::validation(
            field,
            ValidationCode::InvalidFormat,
            "Discriminator must be a number between 0000 and 9999.",
        ));
    }
    let num: u16 = trimmed.parse().map_err(|_| {
        AppError::validation(
            field,
            ValidationCode::InvalidFormat,
            "Discriminator must be a number between 0000 and 9999.",
        )
    })?;
    Ok(format!("{num:04}"))
}

pub async fn get_current_user(state: &AppState, user_id: &str) -> Result<CurrentUser, AppError> {
    let settings = state.settings();
    let user = sqlx::query_as::<_, UserRow>(&format!(
        "SELECT {} FROM users WHERE id = ?",
        UserRow::SELECT_COLS
    ))
    .bind(user_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(AppError::unknown_user)?;

    if user.deleted {
        return Err(AppError::unknown_user());
    }

    let profile = sqlx::query_as::<_, UserProfileRow>(
        "SELECT bio, pronouns, accent_color, theme_color_primary, theme_color_secondary FROM user_profiles WHERE id = ?",
    )
    .bind(user_id)
    .fetch_optional(&state.db)
    .await?;

    Ok(CurrentUser::from_row_with_settings(
        &settings, user, profile,
    ))
}

pub async fn get_partial_user(state: &AppState, user_id: &str) -> Result<PartialUser, AppError> {
    if validate_snowflake("user_id", user_id).is_err() {
        return Err(AppError::unknown_user());
    }
    let settings = state.settings();
    let user = sqlx::query_as::<_, UserRow>(&format!(
        "SELECT {} FROM users WHERE id = ?",
        UserRow::SELECT_COLS
    ))
    .bind(user_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(AppError::unknown_user)?;

    Ok(PartialUser::from_row_with_settings(&settings, &user))
}

pub async fn check_tag(
    state: &AppState,
    viewer_id: &str,
    query: CheckTagQuery,
) -> Result<CheckTagResponse, AppError> {
    let username = query.username.trim();
    auth_service::validate_username(username)?;
    let settings = state.settings();

    let target_discriminator = match query.discriminator {
        Some(ref disc) => normalize_discriminator_input("discriminator", disc)?,
        None => match settings.auth.tag_style {
            TagStyle::None => DEFAULT_DISCRIMINATOR.to_string(),
            TagStyle::Random => sqlx::query_scalar::<_, String>(
                "SELECT discriminator FROM users WHERE id = ? LIMIT 1",
            )
            .bind(viewer_id)
            .fetch_optional(&state.db)
            .await?
            .unwrap_or_else(|| DEFAULT_DISCRIMINATOR.to_string()),
        },
    };

    let existing: Option<(String,)> = sqlx::query_as(
        "SELECT id FROM users WHERE username = ? AND discriminator = ? AND id != ? AND deleted = FALSE LIMIT 1",
    )
    .bind(username)
    .bind(&target_discriminator)
    .bind(viewer_id)
    .fetch_optional(&state.db)
    .await?;

    Ok(CheckTagResponse {
        taken: existing.is_some(),
    })
}

pub async fn preview_profile_badges(
    state: &AppState,
    user_id: &str,
    payload: ProfileBadgePreviewRequest,
) -> Result<ProfileBadgePreviewResponse, AppError> {
    let settings = state.settings();
    let user = sqlx::query_as::<_, UserRow>(&format!(
        "SELECT {} FROM users WHERE id = ?",
        UserRow::SELECT_COLS
    ))
    .bind(user_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(AppError::unknown_user)?;

    let stored_hidden = parse_hidden_profile_badges(user.hidden_profile_badges.as_deref());
    let hidden_badges = match payload.hidden_profile_badges {
        Some(ref keys) => validate_and_normalize_hidden_badges(keys)?,
        None => match payload.premium_badge_hidden {
            Some(hide) => apply_legacy_premium_badge_hidden(&stored_hidden, hide),
            None => stored_hidden,
        },
    };
    let preview_flags = apply_badge_flag_settings(
        user.premium_flags,
        payload.premium_badge_masked,
        payload.premium_badge_timestamp_hidden,
    );
    let restrict_public =
        UserFlags::from_bits_truncate(user.public_flags).contains(UserFlags::PROFILE_HIDDEN);

    let (profile_badges, own_badges) = build_profile_badges(&BadgeBuildInput {
        brand_name: &settings.branding.name,
        public_flags: user.public_flags,
        premium_flags: preview_flags,
        premium_since: user.premium_since,
        bot: user.bot,
        hidden_badges: &hidden_badges,
        restrict_public,
        premium_everyone: settings.community.premium_everyone,
    });

    Ok(ProfileBadgePreviewResponse {
        profile_badges,
        own_badges,
    })
}

pub async fn update_user(
    state: &AppState,
    user_id: &str,
    payload: UpdateUserRequest,
) -> Result<CurrentUser, AppError> {
    let settings = state.settings();

    let pre = sqlx::query_as::<_, UserUpdateStateRow>(
        "SELECT bot, username, discriminator, avatar, banner, premium_flags, hidden_profile_badges FROM users WHERE id = ? LIMIT 1",
    )
    .bind(user_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(AppError::unknown_user)?;
    let pre_entitlement = UserEntitlement::resolve(&settings, pre.bot, pre.premium_flags);

    media_service::ensure_patch_upload_allowed(
        settings.media.uploads_enabled,
        "avatar",
        &payload.avatar,
    )?;
    media_service::ensure_patch_upload_allowed(
        settings.media.uploads_enabled,
        "banner",
        &payload.banner,
    )?;

    let validated_username = if let Some(raw_username) = &payload.username {
        let username = raw_username.trim();
        auth_service::validate_username(username)?;
        Some(username.to_string())
    } else {
        None
    };

    let validated_discriminator = if let Some(raw_disc) = &payload.discriminator {
        let disc = normalize_discriminator_input("discriminator", raw_disc)?;
        validate_discriminator_change(
            settings.auth.tag_style,
            pre_entitlement.custom_discriminator,
            &pre.discriminator,
            &disc,
        )?;
        Some(disc)
    } else {
        None
    };

    let explicit_hidden_badges = payload
        .hidden_profile_badges
        .as_deref()
        .map(validate_and_normalize_hidden_badges)
        .transpose()?;

    let validated_global_name = if let Some(global_name) = &payload.global_name {
        match global_name {
            Some(name) => {
                let trimmed = name.trim();
                if trimmed.is_empty() {
                    Some(None)
                } else if trimmed.chars().count() > MAX_GLOBAL_NAME_LENGTH {
                    return Err(AppError::validation(
                        "global_name",
                        ValidationCode::GlobalNameLengthInvalid,
                        "Global name must be between 1 and 32 characters.",
                    ));
                } else {
                    reject_control_chars("global_name", trimmed)?;
                    Some(Some(trimmed.to_string()))
                }
            }
            None => Some(None),
        }
    } else {
        None
    };

    let validated_bio = if let Some(bio) = &payload.bio {
        let value = normalize_optional_text("bio", bio.as_deref(), MAX_BIO_LENGTH)?;
        if let Some(ref text) = value {
            reject_multiline_control_chars("bio", text)?;
        }
        Some(value)
    } else {
        None
    };

    let validated_pronouns = if let Some(pronouns) = &payload.pronouns {
        let value = normalize_optional_text("pronouns", pronouns.as_deref(), MAX_PRONOUNS_LENGTH)?;
        if let Some(ref text) = value {
            reject_control_chars("pronouns", text)?;
        }
        Some(value)
    } else {
        None
    };

    if let Some(accent_color) = payload.accent_color {
        validate_color_opt("accent_color", accent_color)?;
    }

    let avatar_patch =
        MediaPatch::parse("avatar", &payload.avatar, MediaUploadKind::Avatar).await?;
    if let MediaPatch::Upload(ref decoded) = avatar_patch
        && decoded.animated
        && !pre_entitlement.animated_avatar
    {
        return Err(AppError::validation(
            "avatar",
            ValidationCode::AnimatedAvatarsRequirePremium,
            "Animated avatars require premium.",
        ));
    }

    let banner_patch =
        MediaPatch::parse("banner", &payload.banner, MediaUploadKind::UserBanner).await?;
    if matches!(banner_patch, MediaPatch::Upload(_)) && !pre_entitlement.animated_banner {
        return Err(AppError::validation(
            "banner",
            ValidationCode::BannersRequirePremium,
            "Profile banners require premium.",
        ));
    }

    let mut avatar_written = false;
    if let MediaPatch::Upload(ref decoded) = avatar_patch {
        let target = MediaStorageTarget::Avatar {
            user_id,
            storage_hash: &decoded.storage_hash,
        };
        avatar_written =
            storage_service::write_media_tracked(state, &target, Arc::clone(&decoded.bytes))
                .await?;
    }

    let mut banner_written = false;
    if let MediaPatch::Upload(ref decoded) = banner_patch {
        let target = MediaStorageTarget::Banner {
            owner_id: user_id,
            storage_hash: &decoded.storage_hash,
        };
        match storage_service::write_media_tracked(state, &target, Arc::clone(&decoded.bytes)).await
        {
            Ok(written) => banner_written = written,
            Err(err) => {
                if avatar_written && let MediaPatch::Upload(ref av) = avatar_patch {
                    storage_service::remove_media_tracked(
                        state,
                        &MediaStorageTarget::Avatar {
                            user_id,
                            storage_hash: &av.storage_hash,
                        },
                    )
                    .await;
                }
                return Err(err);
            }
        }
    }

    let res: Result<(Option<String>, Option<String>, bool, bool), AppError> = async {
        let mut tx = state.db.begin().await?;

        let current = sqlx::query_as::<_, UserUpdateStateRow>(
            "SELECT bot, username, discriminator, avatar, banner, premium_flags, hidden_profile_badges FROM users WHERE id = ? FOR UPDATE",
        )
        .bind(user_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(AppError::unknown_user)?;

        let tx_entitlement = UserEntitlement::resolve(&settings, current.bot, current.premium_flags);

        if let MediaPatch::Upload(ref decoded) = avatar_patch
            && decoded.animated
            && !tx_entitlement.animated_avatar
        {
            return Err(AppError::validation(
                "avatar",
                ValidationCode::AnimatedAvatarsRequirePremium,
                "Animated avatars require premium.",
            ));
        }
        if matches!(banner_patch, MediaPatch::Upload(_)) && !tx_entitlement.animated_banner {
            return Err(AppError::validation(
                "banner",
                ValidationCode::BannersRequirePremium,
                "Profile banners require premium.",
            ));
        }

        let mut user_query = QueryBuilder::<MySql>::new("UPDATE users SET ");
        let mut user_sep = user_query.separated(", ");
        let mut has_user_updates = false;

        let target_username = validated_username
            .as_deref()
            .unwrap_or(current.username.as_str());
        let mut next_discriminator: Option<String> = None;

        if let Some(ref disc) = validated_discriminator
            && disc != &current.discriminator
        {
            validate_discriminator_change(
                settings.auth.tag_style,
                tx_entitlement.custom_discriminator,
                &current.discriminator,
                disc,
            )?;
            let taken: Option<(String,)> = sqlx::query_as(
                "SELECT id FROM users WHERE username = ? AND discriminator = ? AND id != ? LIMIT 1",
            )
            .bind(target_username)
            .bind(disc)
            .bind(user_id)
            .fetch_optional(&mut *tx)
            .await?;
            if taken.is_some() {
                return Err(AppError::validation(
                    "discriminator",
                    ValidationCode::UsernameAlreadyTaken,
                    "This username and discriminator combination is already taken.",
                ));
            }
            next_discriminator = Some(disc.clone());
        }

        if let Some(ref username) = validated_username {
            let check_disc = next_discriminator
                .as_deref()
                .unwrap_or(current.discriminator.as_str());
            let taken_by_other: Option<(String,)> = sqlx::query_as(
                "SELECT id FROM users WHERE username = ? AND discriminator = ? AND id != ? LIMIT 1",
            )
            .bind(username)
            .bind(check_disc)
            .bind(user_id)
            .fetch_optional(&mut *tx)
            .await?;

            if taken_by_other.is_some() {
                if validated_discriminator.is_none()
                    && settings.auth.tag_style == TagStyle::Random
                {
                    let rolled = auth_service::allocate_random_discriminator(&mut tx, username)
                        .await?
                        .ok_or_else(|| {
                            AppError::validation(
                                "username",
                                ValidationCode::TooManyUsersWithUsername,
                                "Too many users have this username. Please try another.",
                            )
                        })?;
                    next_discriminator = Some(rolled);
                } else {
                    return Err(AppError::validation(
                        "username",
                        ValidationCode::UsernameAlreadyTaken,
                        "This username is already taken.",
                    ));
                }
            }
            user_sep.push("username = ");
            user_sep.push_bind_unseparated(username);
            has_user_updates = true;
        }

        if let Some(ref next_disc) = next_discriminator {
            user_sep.push("discriminator = ");
            user_sep.push_bind_unseparated(next_disc.as_str());
            has_user_updates = true;
        }

        let next_flags = apply_badge_flag_settings(
            current.premium_flags,
            payload.premium_badge_masked,
            payload.premium_badge_timestamp_hidden,
        );
        if next_flags != current.premium_flags {
            user_sep.push("premium_flags = ");
            user_sep.push_bind_unseparated(next_flags);
            has_user_updates = true;
        }

        let stored_hidden = parse_hidden_profile_badges(current.hidden_profile_badges.as_deref());
        let next_hidden = match &explicit_hidden_badges {
            Some(keys) => Some(keys.clone()),
            None => payload
                .premium_badge_hidden
                .map(|hide| apply_legacy_premium_badge_hidden(&stored_hidden, hide)),
        };
        if let Some(ref keys) = next_hidden
            && keys != &stored_hidden
        {
            user_sep.push("hidden_profile_badges = ");
            user_sep.push_bind_unseparated(serialize_hidden_profile_badges(keys));
            has_user_updates = true;
        }

        if let Some(ref global_name_opt) = validated_global_name {
            user_sep.push("global_name = ");
            user_sep.push_bind_unseparated(global_name_opt.as_deref());
            has_user_updates = true;
        }

        match &avatar_patch {
            MediaPatch::Unchanged => {}
            MediaPatch::Clear => {
                user_sep.push("avatar = ");
                user_sep.push_bind_unseparated(Option::<String>::None);
                user_sep.push("avatar_color = ");
                user_sep.push_bind_unseparated(Option::<u32>::None);
                has_user_updates = true;
            }
            MediaPatch::Upload(decoded) => {
                user_sep.push("avatar = ");
                user_sep.push_bind_unseparated(Some(decoded.asset_hash.as_str()));
                user_sep.push("avatar_color = ");
                user_sep.push_bind_unseparated(Some(decoded.dominant_color));
                has_user_updates = true;
            }
        }

        match &banner_patch {
            MediaPatch::Unchanged => {}
            MediaPatch::Clear => {
                user_sep.push("banner = ");
                user_sep.push_bind_unseparated(Option::<String>::None);
                user_sep.push("banner_color = ");
                user_sep.push_bind_unseparated(Option::<u32>::None);
                has_user_updates = true;
            }
            MediaPatch::Upload(decoded) => {
                user_sep.push("banner = ");
                user_sep.push_bind_unseparated(Some(decoded.asset_hash.as_str()));
                user_sep.push("banner_color = ");
                user_sep.push_bind_unseparated(Some(decoded.dominant_color));
                has_user_updates = true;
            }
        }

        if has_user_updates {
            user_query.push(" WHERE id = ");
            user_query.push_bind(user_id);
            if let Err(err) = user_query.build().execute(&mut *tx).await {
                if let sqlx::Error::Database(db_err) = &err
                    && db_err.is_unique_violation()
                {
                    let field = if next_discriminator.is_some() && validated_username.is_none() {
                        "discriminator"
                    } else {
                        "username"
                    };
                    return Err(AppError::validation(
                        field,
                        ValidationCode::UsernameAlreadyTaken,
                        "This username and discriminator combination is already taken.",
                    ));
                }
                return Err(err.into());
            }
        }

        let mut profile_query = QueryBuilder::<MySql>::new("UPDATE user_profiles SET ");
        let mut profile_sep = profile_query.separated(", ");
        let mut has_profile_updates = false;

        if let Some(ref value) = validated_bio {
            profile_sep.push("bio = ");
            profile_sep.push_bind_unseparated(value.as_deref());
            has_profile_updates = true;
        }

        if let Some(ref value) = validated_pronouns {
            profile_sep.push("pronouns = ");
            profile_sep.push_bind_unseparated(value.as_deref());
            has_profile_updates = true;
        }

        if let Some(accent_color) = payload.accent_color {
            profile_sep.push("accent_color = ");
            profile_sep.push_bind_unseparated(accent_color);
            has_profile_updates = true;
        }

        if has_profile_updates {
            sqlx::query("INSERT IGNORE INTO user_profiles (id) VALUES (?)")
                .bind(user_id)
                .execute(&mut *tx)
                .await?;

            profile_query.push(" WHERE id = ");
            profile_query.push_bind(user_id);
            profile_query.build().execute(&mut *tx).await?;
        }

        tx.commit().await?;
        Ok((
            current.avatar,
            current.banner,
            has_user_updates,
            has_profile_updates,
        ))
    }
    .await;

    let (old_avatar, old_banner, has_user_updates, has_profile_updates) = match res {
        Ok(tuple) => tuple,
        Err(err) => {
            if avatar_written && let MediaPatch::Upload(ref decoded) = avatar_patch {
                storage_service::remove_media_tracked(
                    state,
                    &MediaStorageTarget::Avatar {
                        user_id,
                        storage_hash: &decoded.storage_hash,
                    },
                )
                .await;
            }
            if banner_written && let MediaPatch::Upload(ref decoded) = banner_patch {
                storage_service::remove_media_tracked(
                    state,
                    &MediaStorageTarget::Banner {
                        owner_id: user_id,
                        storage_hash: &decoded.storage_hash,
                    },
                )
                .await;
            }
            return Err(err);
        }
    };

    if !matches!(avatar_patch, MediaPatch::Unchanged) {
        let old_target =
            old_avatar
                .as_deref()
                .map(strip_animation_prefix)
                .map(|h| MediaStorageTarget::Avatar {
                    user_id,
                    storage_hash: h,
                });
        storage_service::delete_replaced_asset_tracked(
            state,
            old_target,
            old_avatar.as_deref(),
            avatar_patch.new_hash(),
        )
        .await;
    }

    if !matches!(banner_patch, MediaPatch::Unchanged) {
        let old_target =
            old_banner
                .as_deref()
                .map(strip_animation_prefix)
                .map(|h| MediaStorageTarget::Banner {
                    owner_id: user_id,
                    storage_hash: h,
                });
        storage_service::delete_replaced_asset_tracked(
            state,
            old_target,
            old_banner.as_deref(),
            banner_patch.new_hash(),
        )
        .await;
    }

    let updated = get_current_user(state, user_id).await?;
    let partial_user = PartialUser::from(&updated);
    if has_user_updates {
        state.hub.update_partial_user(&partial_user);
    }
    if has_user_updates || has_profile_updates {
        state
            .dispatch_user(events::USER_UPDATE, &updated, user_id)
            .await;
        if has_user_updates {
            propagate_partial_user_to_guilds(state, user_id, &partial_user).await;
        }
    }

    Ok(updated)
}

pub(crate) async fn propagate_partial_user_to_guilds(
    state: &AppState,
    user_id: &str,
    partial: &PartialUser,
) {
    #[derive(FromRow)]
    struct MembershipRow {
        guild_id: String,
        joined_at: u64,
        nick: Option<String>,
        avatar: Option<String>,
        banner: Option<String>,
        accent_color: Option<u32>,
        communication_disabled_until: Option<u64>,
    }

    let memberships: Vec<MembershipRow> = sqlx::query_as(
        "SELECT guild_id, joined_at, nick, avatar, banner, accent_color, communication_disabled_until FROM guild_members WHERE user_id = ?",
    )
    .bind(user_id)
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();

    if memberships.is_empty() {
        return;
    }

    let settings = state.settings();
    let entitlement =
        crate::services::entitlement_service::fetch_user_entitlement(&state.db, &settings, user_id)
            .await
            .ok()
            .flatten();

    let role_rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT guild_id, role_id FROM guild_member_roles WHERE user_id = ? AND role_id != guild_id",
    )
    .bind(user_id)
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();

    let mut roles_by_guild: HashMap<String, Vec<String>> = HashMap::new();
    for (gid, rid) in role_rows {
        roles_by_guild.entry(gid).or_default().push(rid);
    }

    for m in memberships {
        let roles = roles_by_guild.remove(&m.guild_id).unwrap_or_default();
        let (avatar, banner, accent_color) = entitlement
            .map(|ent| {
                ent.visible_guild_profile(m.avatar.as_deref(), m.banner.as_deref(), m.accent_color)
            })
            .unwrap_or((None, None, None));
        let evt = GuildMemberUpdateEvent {
            guild_id: m.guild_id.clone(),
            member: GuildMemberResponse {
                user: partial.clone(),
                member: GuildMemberFields::new(
                    m.nick,
                    roles,
                    m.joined_at,
                    m.communication_disabled_until,
                )
                .with_guild_profile(avatar, banner, accent_color),
            },
        };
        state
            .dispatch_guild(events::GUILD_MEMBER_UPDATE, &evt, &m.guild_id)
            .await;
        crate::gateway::handlers::lazy_request::refresh_guild_member_lists(state, &m.guild_id)
            .await;
    }
}

pub async fn get_profile(
    state: &AppState,
    viewer_id: &str,
    target_id: &str,
    query: GetProfileQuery,
) -> Result<UserProfileResponse, AppError> {
    if validate_snowflake("user_id", target_id).is_err() {
        return Err(AppError::unknown_user());
    }
    let settings = state.settings();
    let target_row = sqlx::query_as::<_, UserRow>(&format!(
        "SELECT {} FROM users WHERE id = ?",
        UserRow::SELECT_COLS
    ))
    .bind(target_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(AppError::unknown_user)?;

    if target_row.deleted {
        return Err(AppError::unknown_user());
    }

    let ent = UserEntitlement::resolve(&settings, target_row.bot, target_row.premium_flags);
    let hidden_badges = parse_hidden_profile_badges(target_row.hidden_profile_badges.as_deref());
    let user = PartialUser::from_row_with_settings(&settings, &target_row);
    let is_self = viewer_id == target_id;

    let mutual_guild_rows = if !is_self {
        sqlx::query_as::<_, MutualGuildRow>(
            r#"
            SELECT gm_target.guild_id AS id, gm_target.nick
            FROM guild_members gm_target
            INNER JOIN guild_members gm_viewer
                ON gm_viewer.guild_id = gm_target.guild_id AND gm_viewer.user_id = ?
            WHERE gm_target.user_id = ?
            "#,
        )
        .bind(viewer_id)
        .bind(target_id)
        .fetch_all(&state.db)
        .await?
    } else {
        Vec::new()
    };

    let profile_hidden =
        UserFlags::from_bits_truncate(target_row.public_flags).contains(UserFlags::PROFILE_HIDDEN);
    let can_view_profile_details = is_self || (!profile_hidden && !mutual_guild_rows.is_empty());

    let profile = if can_view_profile_details {
        let mut data = sqlx::query_as::<_, UserProfileRow>(
            "SELECT bio, pronouns, accent_color, theme_color_primary, theme_color_secondary FROM user_profiles WHERE id = ?",
        )
        .bind(target_id)
        .fetch_optional(&state.db)
        .await?
        .map(UserProfileData::from)
        .unwrap_or(UserProfileData {
            bio: None,
            pronouns: None,
            banner: None,
            banner_color: None,
            accent_color: None,
            theme_colors: None,
        });
        let (banner, banner_color) =
            ent.visible_banner(target_row.banner.as_deref(), target_row.banner_color);
        data.banner = banner;
        data.banner_color = banner_color;
        data
    } else {
        UserProfileData {
            bio: None,
            pronouns: None,
            banner: None,
            banner_color: None,
            accent_color: None,
            theme_colors: None,
        }
    };

    let (profile_badges, _) = build_profile_badges(&BadgeBuildInput {
        brand_name: &settings.branding.name,
        public_flags: target_row.public_flags,
        premium_flags: target_row.premium_flags,
        premium_since: target_row.premium_since,
        bot: target_row.bot,
        hidden_badges: &hidden_badges,
        restrict_public: profile_hidden,
        premium_everyone: settings.community.premium_everyone,
    });

    let mutual_friends = if query.with_mutual_friends.unwrap_or(false) && !is_self {
        Some(vec![])
    } else {
        None
    };

    let mutual_guilds = if query.with_mutual_guilds.unwrap_or(false) && !is_self {
        Some(
            mutual_guild_rows
                .into_iter()
                .map(|r| MutualGuild {
                    id: r.id,
                    nick: r.nick,
                })
                .collect(),
        )
    } else {
        None
    };

    Ok(UserProfileResponse {
        user,
        user_profile: profile,
        profile_badges,
        mutual_friends,
        mutual_guilds,
        connected_accounts: vec![],
        timezone_offset: None,
    })
}

pub async fn update_profile(
    state: &AppState,
    user_id: &str,
    payload: UpdateProfileRequest,
) -> Result<UserProfileResponse, AppError> {
    let mut query = QueryBuilder::<MySql>::new("UPDATE user_profiles SET ");
    let mut separated = query.separated(", ");
    let mut has_updates = false;

    if let Some(bio) = &payload.bio {
        let value = normalize_optional_text("bio", bio.as_deref(), MAX_BIO_LENGTH)?;
        if let Some(ref text) = value {
            reject_multiline_control_chars("bio", text)?;
        }
        separated.push("bio = ");
        separated.push_bind_unseparated(value);
        has_updates = true;
    }

    if let Some(pronouns) = &payload.pronouns {
        let value = normalize_optional_text("pronouns", pronouns.as_deref(), MAX_PRONOUNS_LENGTH)?;
        if let Some(ref text) = value {
            reject_control_chars("pronouns", text)?;
        }
        separated.push("pronouns = ");
        separated.push_bind_unseparated(value);
        has_updates = true;
    }

    if let Some(accent_color) = payload.accent_color {
        validate_color_opt("accent_color", accent_color)?;
        separated.push("accent_color = ");
        separated.push_bind_unseparated(accent_color);
        has_updates = true;
    }

    if let Some(theme_colors) = &payload.theme_colors {
        if theme_colors.len() > MAX_THEME_COLORS {
            return Err(AppError::validation(
                "theme_colors",
                ValidationCode::InvalidFormat,
                "theme_colors must contain at most 2 colors.",
            ));
        }
        let primary = theme_colors.first().copied().flatten();
        let secondary = theme_colors.get(1).copied().flatten();
        validate_color_opt("theme_colors", primary)?;
        validate_color_opt("theme_colors", secondary)?;
        separated.push("theme_color_primary = ");
        separated.push_bind_unseparated(primary);
        separated.push("theme_color_secondary = ");
        separated.push_bind_unseparated(secondary);
        has_updates = true;
    }

    if has_updates {
        sqlx::query("INSERT IGNORE INTO user_profiles (id) VALUES (?)")
            .bind(user_id)
            .execute(&state.db)
            .await?;

        query.push(" WHERE id = ");
        query.push_bind(user_id);
        query.build().execute(&state.db).await?;

        if let Ok(current) = get_current_user(state, user_id).await {
            state
                .dispatch_user(events::USER_UPDATE, &current, user_id)
                .await;
        }
    }

    get_profile(
        state,
        user_id,
        user_id,
        GetProfileQuery {
            with_mutual_friends: None,
            with_mutual_guilds: None,
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_numeric_discriminator_inputs() {
        assert_eq!(
            normalize_discriminator_input("discriminator", "7").unwrap(),
            "0007"
        );
        assert_eq!(
            normalize_discriminator_input("discriminator", " 0042 ").unwrap(),
            "0042"
        );
        assert!(normalize_discriminator_input("discriminator", "").is_err());
        assert!(normalize_discriminator_input("discriminator", "10000").is_err());
        assert!(normalize_discriminator_input("discriminator", "abcd").is_err());
    }

    #[test]
    fn enforces_tag_style_and_entitlement_on_discriminator_change() {
        assert!(validate_discriminator_change(TagStyle::None, false, "0000", "0000").is_ok());
        assert!(validate_discriminator_change(TagStyle::None, true, "0000", "1337").is_err());
        assert!(validate_discriminator_change(TagStyle::Random, false, "0042", "1337").is_err());
        assert!(validate_discriminator_change(TagStyle::Random, true, "0042", "0000").is_err());
        assert!(validate_discriminator_change(TagStyle::Random, true, "0042", "1337").is_ok());
    }
}
