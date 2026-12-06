use chrono::Utc;
use serde_json::Value;
use sqlx::FromRow;
use uuid::Uuid;

use crate::AppState;
use crate::constants::audit_log::AuditLogActionType;
use crate::constants::channel::ChannelType;
use crate::constants::flags::PermissionFlags;
use crate::constants::guild::effective_guild_features;
use crate::constants::invite::InviteType;
use crate::constants::limits::{
    INVITE_CODE_LENGTH, MAX_INVITE_AGE_SECONDS, MAX_INVITE_CODE_LENGTH, MAX_INVITE_USES,
    MAX_INVITES_PER_GUILD,
};
use crate::error::AppError;
use crate::models::audit_log::AuditLogOptions;
use crate::models::invite::{InviteChannel, InviteGuild, InviteMetadata, InviteResponse};
use crate::models::rest::invites::CreateInviteRequest;
use crate::models::serde_helpers::millis_to_iso;
use crate::models::user::PartialUser;
use crate::services::entitlement_service::{
    visible_guild_banner, visible_guild_embed_splash, visible_guild_icon, visible_guild_splash,
};
use crate::services::{audit_log_service, member_service, permission_service, thread};
use crate::settings::RuntimeSettings;

const SELECT_INVITE_COLS: &str = r#"
    SELECT
        i.code, i.guild_id, i.channel_id,
        i.uses, i.max_uses, i.created_at, i.expires_at,
        g.name AS guild_name, g.icon AS guild_icon, g.banner AS guild_banner,
        g.banner_width AS guild_banner_width, g.banner_height AS guild_banner_height,
        g.splash AS guild_splash, g.splash_width AS guild_splash_width,
        g.splash_height AS guild_splash_height, g.splash_card_alignment AS guild_splash_card_alignment,
        g.embed_splash AS guild_embed_splash, g.embed_splash_width AS guild_embed_splash_width,
        g.embed_splash_height AS guild_embed_splash_height,
        g.description AS guild_description, g.discoverable AS guild_discoverable,
        g.feature_flags AS guild_feature_flags,
        c.name AS channel_name, c.type AS channel_type,
        u.id AS inviter_id, u.username AS inviter_username,
        u.discriminator AS inviter_discriminator, u.global_name AS inviter_global_name,
        u.avatar AS inviter_avatar, u.avatar_color AS inviter_avatar_color,
        u.bot AS inviter_bot, u.public_flags AS inviter_public_flags,
        u.premium_flags AS inviter_premium_flags
    FROM invites i
    INNER JOIN guilds g ON g.id = i.guild_id
    INNER JOIN channels c ON c.id = i.channel_id
    INNER JOIN users u ON u.id = i.inviter_id
"#;

#[derive(FromRow)]
struct InviteRow {
    code: String,
    guild_id: String,
    channel_id: String,
    uses: u32,
    max_uses: u32,
    created_at: u64,
    expires_at: Option<u64>,
    guild_name: String,
    guild_icon: Option<String>,
    guild_banner: Option<String>,
    guild_banner_width: Option<u32>,
    guild_banner_height: Option<u32>,
    guild_splash: Option<String>,
    guild_splash_width: Option<u32>,
    guild_splash_height: Option<u32>,
    guild_splash_card_alignment: u8,
    guild_embed_splash: Option<String>,
    guild_embed_splash_width: Option<u32>,
    guild_embed_splash_height: Option<u32>,
    guild_description: Option<String>,
    guild_discoverable: bool,
    guild_feature_flags: u32,
    channel_name: String,
    channel_type: u32,
    inviter_id: String,
    inviter_username: String,
    inviter_discriminator: String,
    inviter_global_name: Option<String>,
    inviter_avatar: Option<String>,
    inviter_avatar_color: Option<u32>,
    inviter_bot: bool,
    inviter_public_flags: u32,
    inviter_premium_flags: u32,
}

impl InviteRow {
    fn into_invite_response(
        self,
        settings: &RuntimeSettings,
        member_count: i64,
        presence_count: usize,
    ) -> InviteResponse {
        let features = effective_guild_features(
            self.guild_discoverable,
            self.guild_feature_flags,
            settings.community.premium_everyone,
        );
        let guild_icon = visible_guild_icon(self.guild_icon.as_deref(), &features);
        let (guild_banner, guild_banner_width, guild_banner_height) = visible_guild_banner(
            self.guild_banner.as_deref(),
            self.guild_banner_width,
            self.guild_banner_height,
            &features,
        );
        let (guild_splash, guild_splash_width, guild_splash_height) = visible_guild_splash(
            self.guild_splash.as_deref(),
            self.guild_splash_width,
            self.guild_splash_height,
            &features,
        );
        let (guild_embed_splash, guild_embed_splash_width, guild_embed_splash_height) =
            visible_guild_embed_splash(
                self.guild_embed_splash.as_deref(),
                self.guild_embed_splash_width,
                self.guild_embed_splash_height,
                &features,
            );
        InviteResponse {
            code: self.code,
            kind: InviteType::Guild,
            guild: InviteGuild {
                id: self.guild_id,
                name: self.guild_name,
                icon: guild_icon,
                banner: guild_banner,
                banner_width: guild_banner_width,
                banner_height: guild_banner_height,
                splash: guild_splash,
                splash_width: guild_splash_width,
                splash_height: guild_splash_height,
                splash_card_alignment: self.guild_splash_card_alignment,
                embed_splash: guild_embed_splash,
                embed_splash_width: guild_embed_splash_width,
                embed_splash_height: guild_embed_splash_height,
                features,
                badge_ids: vec![],
                description: self.guild_description,
            },
            channel: InviteChannel {
                id: self.channel_id,
                name: Some(self.channel_name),
                kind: self.channel_type,
            },
            inviter: Some(
                PartialUser {
                    id: self.inviter_id,
                    username: self.inviter_username,
                    discriminator: self.inviter_discriminator,
                    global_name: self.inviter_global_name,
                    avatar: self.inviter_avatar,
                    avatar_color: self.inviter_avatar_color,
                    bot: self.inviter_bot,
                    flags: self.inviter_public_flags,
                }
                .with_visible_avatar(settings, self.inviter_premium_flags),
            ),
            member_count: Some(member_count),
            presence_count: Some(presence_count),
            expires_at: self.expires_at.map(millis_to_iso),
            temporary: false,
        }
    }

    fn into_invite_metadata(
        self,
        settings: &RuntimeSettings,
        member_count: i64,
        presence_count: usize,
    ) -> InviteMetadata {
        let created_at = self.created_at;
        let uses = self.uses;
        let max_uses = self.max_uses;
        let max_age = compute_max_age(created_at, self.expires_at);
        InviteMetadata {
            invite: self.into_invite_response(settings, member_count, presence_count),
            created_at,
            uses,
            max_uses,
            max_age,
        }
    }
}

#[derive(FromRow)]
struct InviteDeleteRow {
    guild_id: String,
    channel_id: String,
    inviter_id: String,
    owner_id: String,
    uses: u32,
    max_uses: u32,
    max_age: u32,
    created_at: u64,
}

fn compute_max_age(created_at: u64, expires_at: Option<u64>) -> u32 {
    let Some(exp) = expires_at else {
        return 0;
    };
    let secs = exp.saturating_sub(created_at) / 1000;
    u32::try_from(secs).unwrap_or(MAX_INVITE_AGE_SECONDS)
}

fn validate_invite_code(code: &str) -> Result<(), AppError> {
    if code.is_empty()
        || code.len() > MAX_INVITE_CODE_LENGTH
        || !code.chars().all(|c| c.is_ascii_alphanumeric())
    {
        return Err(AppError::unknown_invite());
    }
    Ok(())
}

async fn hydrate_guild_invite_rows(
    state: &AppState,
    guild_id: &str,
    rows: Vec<InviteRow>,
) -> Result<Vec<InviteMetadata>, AppError> {
    if rows.is_empty() {
        return Ok(Vec::new());
    }

    let member_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM guild_members WHERE guild_id = ?")
            .bind(guild_id)
            .fetch_one(&state.db)
            .await?;

    let presence_count = state.count_guild_online(guild_id).await as usize;

    let settings = state.settings();
    Ok(rows
        .into_iter()
        .map(|row| row.into_invite_metadata(&settings, member_count, presence_count))
        .collect())
}

async fn fetch_invite_details(
    state: &AppState,
    code: &str,
) -> Result<(String, InviteResponse), AppError> {
    let row = sqlx::query_as::<_, InviteRow>(&format!("{SELECT_INVITE_COLS} WHERE i.code = ?"))
        .bind(code)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(AppError::unknown_invite)?;

    let now = Utc::now().timestamp_millis().max(0) as u64;
    if row.expires_at.is_some_and(|exp| now > exp) || (row.max_uses > 0 && row.uses >= row.max_uses)
    {
        return Err(AppError::unknown_invite());
    }

    let guild_id = row.guild_id.clone();
    let member_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM guild_members WHERE guild_id = ?")
            .bind(&guild_id)
            .fetch_one(&state.db)
            .await?;

    let online_count = state.count_guild_online(&guild_id).await as usize;
    let settings = state.settings();
    let invite = row.into_invite_response(&settings, member_count, online_count);

    Ok((guild_id, invite))
}

pub async fn list_guild_invites(
    state: &AppState,
    guild_id: &str,
    user_id: &str,
    can_use_threads: bool,
) -> Result<Vec<InviteMetadata>, AppError> {
    let perms = permission_service::compute_guild_permissions(state, guild_id, user_id).await?;
    if !perms.contains(PermissionFlags::MANAGE_GUILD) {
        return Err(AppError::missing_permissions());
    }

    let now = Utc::now().timestamp_millis().max(0) as u64;
    let mut rows = sqlx::query_as::<_, InviteRow>(&format!(
        r#"
        {SELECT_INVITE_COLS}
        WHERE i.guild_id = ?
          AND (i.expires_at IS NULL OR i.expires_at >= ?)
          AND (i.max_uses = 0 OR i.uses < i.max_uses)
        ORDER BY i.created_at DESC, i.code ASC
        "#
    ))
    .bind(guild_id)
    .bind(now)
    .fetch_all(&state.db)
    .await?;

    if !can_use_threads {
        rows.retain(|row| !ChannelType::requires_channel_threads_capability(row.channel_type));
    }

    hydrate_guild_invite_rows(state, guild_id, rows).await
}

pub async fn list_channel_invites(
    state: &AppState,
    channel_id: &str,
    user_id: &str,
    can_use_threads: bool,
) -> Result<Vec<InviteMetadata>, AppError> {
    let (guild_id, channel_type): (String, u32) =
        sqlx::query_as("SELECT guild_id, type FROM channels WHERE id = ?")
            .bind(channel_id)
            .fetch_optional(&state.db)
            .await?
            .ok_or_else(AppError::unknown_channel)?;

    if !can_use_threads && ChannelType::requires_channel_threads_capability(channel_type) {
        return Err(AppError::unknown_channel());
    }

    if ChannelType::is_thread(channel_type) {
        let ctx = thread::require_thread_message_access(state, channel_id, user_id).await?;
        if !ctx.parent_perms.contains(PermissionFlags::MANAGE_CHANNELS) {
            return Err(AppError::missing_permissions());
        }
        return Err(AppError::invalid_channel_type());
    }

    permission_service::require_channel_permission(
        state,
        &guild_id,
        channel_id,
        user_id,
        PermissionFlags::VIEW_CHANNEL | PermissionFlags::MANAGE_CHANNELS,
    )
    .await?;

    let now = Utc::now().timestamp_millis().max(0) as u64;
    let rows = sqlx::query_as::<_, InviteRow>(&format!(
        r#"
        {SELECT_INVITE_COLS}
        WHERE i.channel_id = ?
          AND (i.expires_at IS NULL OR i.expires_at >= ?)
          AND (i.max_uses = 0 OR i.uses < i.max_uses)
        ORDER BY i.created_at DESC, i.code ASC
        "#
    ))
    .bind(channel_id)
    .bind(now)
    .fetch_all(&state.db)
    .await?;

    hydrate_guild_invite_rows(state, &guild_id, rows).await
}

pub async fn create_channel_invite(
    state: &AppState,
    channel_id: &str,
    user_id: &str,
    can_use_threads: bool,
    payload: CreateInviteRequest,
    audit_reason: Option<&str>,
) -> Result<InviteMetadata, AppError> {
    let (guild_id, channel_type): (String, u32) =
        sqlx::query_as("SELECT guild_id, type FROM channels WHERE id = ?")
            .bind(channel_id)
            .fetch_optional(&state.db)
            .await?
            .ok_or_else(AppError::unknown_channel)?;

    if !can_use_threads && ChannelType::requires_channel_threads_capability(channel_type) {
        return Err(AppError::unknown_channel());
    }

    // Check channel visibility before channel type so outsiders cannot probe channel kinds.
    let perms = permission_service::require_channel_permission(
        state,
        &guild_id,
        channel_id,
        user_id,
        PermissionFlags::VIEW_CHANNEL,
    )
    .await?;

    if channel_type == ChannelType::GuildCategory as u32
        || channel_type == ChannelType::GuildLink as u32
        || ChannelType::is_thread(channel_type)
        || ChannelType::is_forum_like(channel_type)
    {
        return Err(AppError::invalid_channel_type());
    }

    if !perms.contains(PermissionFlags::CREATE_INSTANT_INVITE) {
        return Err(AppError::missing_permissions());
    }
    member_service::ensure_not_timed_out(state, &guild_id, user_id, perms).await?;

    let mut tx = state.db.begin().await?;

    let _: Option<(String,)> = sqlx::query_as("SELECT id FROM guilds WHERE id = ? FOR UPDATE")
        .bind(&guild_id)
        .fetch_optional(&mut *tx)
        .await?;

    let created_at = Utc::now().timestamp_millis().max(0) as u64;

    sqlx::query(
        r#"
        DELETE FROM invites
        WHERE guild_id = ?
          AND ((expires_at IS NOT NULL AND expires_at < ?) OR (max_uses > 0 AND uses >= max_uses))
        "#,
    )
    .bind(&guild_id)
    .bind(created_at)
    .execute(&mut *tx)
    .await?;

    let invite_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM invites WHERE guild_id = ?")
        .bind(&guild_id)
        .fetch_one(&mut *tx)
        .await?;
    if invite_count as u64 >= MAX_INVITES_PER_GUILD {
        return Err(AppError::max_invites());
    }

    let max_uses = payload.max_uses.unwrap_or(0).min(MAX_INVITE_USES);
    let max_age = payload.max_age.unwrap_or(0).min(MAX_INVITE_AGE_SECONDS);
    let expires_at = (max_age > 0).then(|| created_at + (max_age as u64) * 1000);

    let mut code = String::new();
    for attempt in 0..5 {
        let candidate = generate_invite_code();
        let res = sqlx::query(
            "INSERT INTO invites (code, guild_id, channel_id, inviter_id, max_uses, created_at, expires_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&candidate)
        .bind(&guild_id)
        .bind(channel_id)
        .bind(user_id)
        .bind(max_uses)
        .bind(created_at)
        .bind(expires_at)
        .execute(&mut *tx)
        .await;
        match res {
            Ok(_) => {
                code = candidate;
                break;
            }
            Err(sqlx::Error::Database(db_err))
                if db_err.is_unique_violation() && attempt + 1 < 5 =>
            {
                continue;
            }
            Err(err) => return Err(err.into()),
        }
    }

    tx.commit().await?;

    let (_, mut invite) = fetch_invite_details(state, &code).await?;
    invite.temporary = payload.temporary.unwrap_or(false);

    let snap = invite_audit_snapshot(
        &code,
        channel_id,
        &guild_id,
        user_id,
        0,
        max_uses,
        max_age,
        invite.temporary,
        created_at,
    );
    audit_log_service::record_best_effort(
        state,
        audit_log_service::RecordAuditLog {
            guild_id: &guild_id,
            actor_id: user_id,
            action: AuditLogActionType::InviteCreate,
            target_id: Some(&code),
            reason: audit_reason,
            options: AuditLogOptions {
                channel_id: Some(channel_id.to_string()),
                inviter_id: Some(user_id.to_string()),
                max_age: Some(max_age),
                max_uses: Some(max_uses),
                temporary: Some(invite.temporary),
                ..Default::default()
            },
            changes: audit_log_service::compute_snapshot_changes(None, Some(&snap)),
        },
    )
    .await;

    Ok(InviteMetadata {
        invite,
        created_at,
        uses: 0,
        max_uses,
        max_age,
    })
}

pub async fn get_invite(state: &AppState, code: &str) -> Result<InviteResponse, AppError> {
    validate_invite_code(code)?;
    let (_, invite) = fetch_invite_details(state, code).await?;
    Ok(invite)
}

pub async fn accept_invite(
    state: &AppState,
    code: &str,
    user_id: &str,
) -> Result<InviteResponse, AppError> {
    validate_invite_code(code)?;
    let (guild_id, mut invite) = fetch_invite_details(state, code).await?;

    let mut tx = state.db.begin().await?;
    let now = Utc::now().timestamp_millis().max(0) as u64;
    let updated = sqlx::query(
        r#"
        UPDATE invites
        SET uses = uses + 1
        WHERE code = ?
          AND (max_uses = 0 OR uses < max_uses)
          AND (expires_at IS NULL OR expires_at >= ?)
        "#,
    )
    .bind(code)
    .bind(now)
    .execute(&mut *tx)
    .await?;

    if updated.rows_affected() == 0 {
        return Err(AppError::unknown_invite());
    }

    let source = member_service::JoinSource {
        kind: crate::constants::audit_log::JoinSourceType::InstantInvite,
        invite_code: Some(code),
        inviter_id: invite.inviter.as_ref().map(|u| u.id.as_str()),
    };
    let inserted = member_service::insert_member_tx_with_source(
        &mut tx,
        user_id,
        &guild_id,
        Some(source),
        state.settings().community.premium_everyone,
    )
    .await?;
    if !inserted {
        tx.rollback().await?;
        return Ok(invite);
    }

    sqlx::query("DELETE FROM invites WHERE code = ? AND max_uses > 0 AND uses >= max_uses")
        .bind(code)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;

    member_service::on_member_joined(state, user_id, &guild_id).await?;
    if let Some(count) = invite.member_count.as_mut() {
        *count += 1;
    }

    Ok(invite)
}

pub async fn delete_invite(
    state: &AppState,
    code: &str,
    user_id: &str,
    audit_reason: Option<&str>,
) -> Result<(), AppError> {
    validate_invite_code(code)?;
    let row = sqlx::query_as::<_, InviteDeleteRow>(
        r#"
        SELECT i.guild_id, i.channel_id, i.inviter_id, g.owner_id,
               i.uses, i.max_uses, i.created_at,
               IF(i.expires_at IS NULL OR i.expires_at <= i.created_at, 0, CAST((i.expires_at - i.created_at) / 1000 AS UNSIGNED)) AS max_age
        FROM invites i
        INNER JOIN guilds g ON g.id = i.guild_id
        WHERE i.code = ?
        "#,
    )
    .bind(code)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(AppError::unknown_invite)?;

    if row.owner_id != user_id {
        member_service::require_member(state, &row.guild_id, user_id).await?;
        let guild_perms =
            permission_service::compute_guild_permissions(state, &row.guild_id, user_id).await?;
        let effective_perms = if guild_perms
            .intersects(PermissionFlags::MANAGE_GUILD | PermissionFlags::ADMINISTRATOR)
        {
            guild_perms
        } else {
            let ch_perms = permission_service::compute_user_channel_permissions(
                state,
                &row.guild_id,
                &row.channel_id,
                user_id,
            )
            .await?;
            let can_manage = ch_perms.contains(PermissionFlags::MANAGE_CHANNELS);
            let is_active_inviter =
                row.inviter_id == user_id && ch_perms.contains(PermissionFlags::VIEW_CHANNEL);
            if !can_manage && !is_active_inviter {
                return Err(AppError::missing_permissions());
            }
            ch_perms
        };
        member_service::ensure_not_timed_out(state, &row.guild_id, user_id, effective_perms)
            .await?;
    }

    let del_res = sqlx::query("DELETE FROM invites WHERE code = ?")
        .bind(code)
        .execute(&state.db)
        .await?;
    if del_res.rows_affected() == 0 {
        return Err(AppError::unknown_invite());
    }

    let snap = invite_audit_snapshot(
        code,
        &row.channel_id,
        &row.guild_id,
        &row.inviter_id,
        row.uses,
        row.max_uses,
        row.max_age,
        false,
        row.created_at,
    );
    audit_log_service::record_best_effort(
        state,
        audit_log_service::RecordAuditLog {
            guild_id: &row.guild_id,
            actor_id: user_id,
            action: AuditLogActionType::InviteDelete,
            target_id: Some(code),
            reason: audit_reason,
            options: AuditLogOptions {
                channel_id: Some(row.channel_id),
                inviter_id: Some(row.inviter_id),
                max_age: Some(row.max_age),
                max_uses: Some(row.max_uses),
                temporary: Some(false),
                ..Default::default()
            },
            changes: audit_log_service::compute_snapshot_changes(Some(&snap), None),
        },
    )
    .await;

    Ok(())
}

pub(crate) fn generate_invite_code() -> String {
    const ALPHABET: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let mut val = u128::from_le_bytes(*Uuid::new_v4().as_bytes());
    let len = INVITE_CODE_LENGTH.max(10);
    let mut out = String::with_capacity(len);
    for _ in 0..len {
        out.push(ALPHABET[(val % 62) as usize] as char);
        val /= 62;
    }
    out
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn invite_audit_snapshot(
    code: &str,
    channel_id: &str,
    guild_id: &str,
    inviter_id: &str,
    uses: u32,
    max_uses: u32,
    max_age: u32,
    temporary: bool,
    created_at: u64,
) -> Vec<(&'static str, Value)> {
    vec![
        ("code", Value::String(code.to_string())),
        ("channel_id", Value::String(channel_id.to_string())),
        ("guild_id", Value::String(guild_id.to_string())),
        ("inviter_id", Value::String(inviter_id.to_string())),
        ("uses", Value::from(uses)),
        ("max_uses", Value::from(max_uses)),
        ("max_age", Value::from(max_age)),
        ("temporary", Value::Bool(temporary)),
        ("created_at", Value::String(millis_to_iso(created_at))),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_invite_code_format() {
        assert!(validate_invite_code("a1b2c3d4").is_ok());
        assert!(validate_invite_code("").is_err());
        assert!(validate_invite_code("bad-code!").is_err());
        assert!(validate_invite_code(&"x".repeat(MAX_INVITE_CODE_LENGTH + 1)).is_err());
    }

    #[test]
    fn computes_max_age_from_timestamps() {
        let created = 1_700_000_000_000u64;
        assert_eq!(compute_max_age(created, None), 0);
        assert_eq!(compute_max_age(created, Some(created + 86_400_000)), 86_400);
        assert_eq!(compute_max_age(created, Some(created - 1_000)), 0);
        assert_eq!(
            compute_max_age(created, Some(u64::MAX)),
            MAX_INVITE_AGE_SECONDS
        );
    }
}
