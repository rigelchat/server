use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::net::IpAddr;
use std::sync::{Arc, LazyLock, Mutex};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::Utc;
use sha2::{Digest, Sha256};
use sqlx::{MySql, QueryBuilder};
use uuid::Uuid;

use crate::AppState;
use crate::constants::audit_log::{AuditLogActionType, JoinSourceType};
use crate::constants::flags::{PermissionFlags, UserFlags};
use crate::constants::gateway::{close_codes, events};
use crate::constants::limits::{
    BOT_USERNAME_CHANGE_WINDOW_MS, MAX_APPLICATION_NAME_LENGTH,
    MAX_APPLICATION_REDIRECT_URI_LENGTH, MAX_APPLICATION_REDIRECT_URIS, MAX_APPLICATIONS_PER_USER,
    MAX_BOT_BIO_LENGTH, MAX_BOT_USERNAME_CHANGES_PER_WINDOW, MAX_GUILD_ROLES, MAX_PASSWORD_LENGTH,
    MAX_ROLE_NAME_LENGTH,
};
use crate::error::{AppError, ValidationCode};
use crate::models::application::{
    ApplicationResponse, ApplicationRow, BotProfileResponse, BotTokenResetResponse,
    CurrentBotApplicationResponse, PublicApplicationResponse, parse_redirect_uris,
    serialize_redirect_uris,
};
use crate::models::audit_log::AuditLogOptions;
use crate::models::gateway::events::{GuildRoleBulkEvent, GuildRoleEvent};
use crate::models::rest::applications::{
    AuthorizeConsentRequest, AuthorizeConsentResponse, CreateApplicationRequest,
    SudoMfaMethodsResponse, SudoVerificationRequest, UpdateApplicationRequest,
    UpdateBotProfileRequest,
};
use crate::models::role::{Role, RoleRow};
use crate::models::user::{PartialUser, UserRow};
use crate::services::media_service::{
    self, MediaPatch, MediaStorageTarget, MediaUploadKind, strip_animation_prefix,
};
use crate::services::{
    audit_log_service, auth_service, member_service, permission_service, storage_service, user,
};
use crate::utils::snowflake::{DISCORD_SNOWFLAKE, validate_snowflake};
use crate::utils::token;
use crate::utils::validation::{
    normalize_optional_text, percent_encode_path_segment, reject_control_chars,
    reject_multiline_control_chars,
};

static BOT_USERNAME_CHANGES: LazyLock<Mutex<HashMap<String, Vec<u64>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn check_bot_username_change_quota(bot_id: &str, now_ms: u64) -> bool {
    let mut map = BOT_USERNAME_CHANGES
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Some(stamps) = map.get_mut(bot_id) else {
        return true;
    };
    stamps.retain(|&ts| now_ms.saturating_sub(ts) < BOT_USERNAME_CHANGE_WINDOW_MS);
    stamps.len() < MAX_BOT_USERNAME_CHANGES_PER_WINDOW
}

fn record_bot_username_change(bot_id: &str, now_ms: u64) {
    let mut map = BOT_USERNAME_CHANGES
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if map.len() >= 4096 {
        map.retain(|_, stamps| {
            stamps.retain(|&ts| now_ms.saturating_sub(ts) < BOT_USERNAME_CHANGE_WINDOW_MS);
            !stamps.is_empty()
        });
    }
    let stamps = map.entry(bot_id.to_string()).or_default();
    stamps.retain(|&ts| now_ms.saturating_sub(ts) < BOT_USERNAME_CHANGE_WINDOW_MS);
    stamps.push(now_ms);
}

pub fn validate_application_name(raw: &str) -> Result<String, AppError> {
    let trimmed = raw.trim();
    let len = trimmed.chars().count();
    if len == 0 || len > MAX_APPLICATION_NAME_LENGTH {
        return Err(AppError::validation(
            "name",
            ValidationCode::StringLengthInvalid,
            format!(
                "Application name must be between 1 and {MAX_APPLICATION_NAME_LENGTH} characters."
            ),
        ));
    }
    reject_control_chars("name", trimmed)?;
    Ok(trimmed.to_string())
}

fn is_valid_http_host(host: &str) -> bool {
    let lower = host.to_ascii_lowercase();
    if lower == "localhost" {
        return true;
    }
    if let Some(prefix) = lower.strip_suffix(".localhost") {
        return !prefix.is_empty() && !prefix.starts_with('.') && !prefix.ends_with('.');
    }
    lower.parse::<IpAddr>().is_ok()
}

fn extract_uri_host(authority: &str) -> Option<&str> {
    if authority.is_empty() || authority.contains('@') || authority.contains('\\') {
        return None;
    }
    if let Some(rest) = authority.strip_prefix('[') {
        let end = rest.find(']')?;
        let ipv6 = &rest[..end];
        if ipv6.parse::<std::net::Ipv6Addr>().is_err() {
            return None;
        }
        let after = &rest[end + 1..];
        if !after.is_empty() {
            let port_str = after.strip_prefix(':')?;
            let port: u16 = port_str.parse().ok()?;
            if port == 0 {
                return None;
            }
        }
        return Some(ipv6);
    }
    let host = match authority.rsplit_once(':') {
        Some((h, port_str)) => {
            let port: u16 = port_str.parse().ok()?;
            if port == 0 {
                return None;
            }
            h
        }
        None => authority,
    };
    if host.is_empty() || host.starts_with('.') || host.ends_with('.') || host.contains(':') {
        return None;
    }
    Some(host)
}

pub fn is_valid_redirect_uri(uri: &str) -> bool {
    if uri.is_empty()
        || uri.chars().count() > MAX_APPLICATION_REDIRECT_URI_LENGTH
        || uri.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return false;
    }
    let Some((scheme, rest)) = uri.split_once("://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let Some(host) = extract_uri_host(authority) else {
        return false;
    };
    if scheme.eq_ignore_ascii_case("https") {
        return host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b':'));
    }
    if scheme.eq_ignore_ascii_case("http") {
        return is_valid_http_host(host);
    }
    false
}

pub fn validate_redirect_uris(raw: Option<Vec<String>>) -> Result<Vec<String>, AppError> {
    let Some(uris) = raw else {
        return Ok(Vec::new());
    };
    if uris.len() > MAX_APPLICATION_REDIRECT_URIS {
        return Err(AppError::validation(
            "redirect_uris",
            ValidationCode::InvalidFormat,
            format!("At most {MAX_APPLICATION_REDIRECT_URIS} redirect URIs are allowed."),
        ));
    }
    let mut seen = HashSet::with_capacity(uris.len());
    let mut out = Vec::with_capacity(uris.len());
    for (idx, raw_uri) in uris.into_iter().enumerate() {
        let trimmed = raw_uri.trim();
        if trimmed.chars().count() > MAX_APPLICATION_REDIRECT_URI_LENGTH {
            return Err(AppError::validation(
                format!("redirect_uris.{idx}"),
                ValidationCode::UrlLengthInvalid,
                format!(
                    "Redirect URI must not exceed {MAX_APPLICATION_REDIRECT_URI_LENGTH} characters."
                ),
            ));
        }
        if !is_valid_redirect_uri(trimmed) {
            return Err(AppError::validation(
                format!("redirect_uris.{idx}"),
                ValidationCode::InvalidUrlFormat,
                "Redirect URI must be an absolute HTTPS URL (or HTTP for localhost/IP literals).",
            ));
        }
        if seen.insert(trimmed.to_string()) {
            out.push(trimmed.to_string());
        }
    }
    Ok(out)
}

fn generate_client_secret() -> (String, String) {
    let a = Uuid::new_v4();
    let b = Uuid::new_v4();
    let mut raw = [0u8; 32];
    raw[..16].copy_from_slice(a.as_bytes());
    raw[16..].copy_from_slice(b.as_bytes());
    let secret = URL_SAFE_NO_PAD.encode(raw);

    let digest = Sha256::digest(secret.as_bytes());
    let mut hash_hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(hash_hex, "{byte:02x}");
    }
    (secret, hash_hex)
}

fn initial_bot_username_candidate(app_name: &str) -> String {
    let trimmed = app_name.trim();
    if auth_service::validate_username(trimmed).is_ok() {
        trimmed.to_string()
    } else {
        auth_service::suggest_username_from_display(trimmed)
    }
}

pub async fn list_user_applications(
    state: &AppState,
    owner_id: &str,
    is_bot: bool,
) -> Result<Vec<ApplicationResponse>, AppError> {
    if is_bot {
        return Err(AppError::access_denied());
    }
    let rows = sqlx::query_as::<_, ApplicationRow>(&format!(
        "{} WHERE a.owner_id = ? ORDER BY a.id_num ASC",
        ApplicationRow::SELECT_FROM
    ))
    .bind(owner_id)
    .fetch_all(&state.db)
    .await?;

    let settings = state.settings();
    Ok(rows
        .into_iter()
        .map(|r| r.into_application_response(&settings, None, None))
        .collect())
}

pub async fn get_application(
    state: &AppState,
    owner_id: &str,
    is_bot: bool,
    app_id: &str,
) -> Result<ApplicationResponse, AppError> {
    if is_bot {
        return Err(AppError::access_denied());
    }
    if validate_snowflake("application_id", app_id).is_err() {
        return Err(AppError::unknown_application());
    }

    let row = sqlx::query_as::<_, ApplicationRow>(&format!(
        "{} WHERE a.id = ? LIMIT 1",
        ApplicationRow::SELECT_FROM
    ))
    .bind(app_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(AppError::unknown_application)?;

    if row.owner_id != owner_id {
        return Err(AppError::access_denied());
    }

    let settings = state.settings();
    Ok(row.into_application_response(&settings, None, None))
}

pub async fn get_bot_application(
    state: &AppState,
    bot_id: &str,
    is_bot: bool,
    invalid_token_on_error: bool,
) -> Result<CurrentBotApplicationResponse, AppError> {
    if !is_bot {
        if invalid_token_on_error {
            return Err(AppError::invalid_token("Bot token required."));
        }
        return Err(AppError::access_denied());
    }

    let row = sqlx::query_as::<_, ApplicationRow>(&format!(
        "{} WHERE a.bot_user_id = ? OR a.id = ? LIMIT 1",
        ApplicationRow::SELECT_FROM
    ))
    .bind(bot_id)
    .bind(bot_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| {
        if invalid_token_on_error {
            AppError::invalid_token("Invalid or expired authorization token")
        } else {
            AppError::unknown_application()
        }
    })?;

    let settings = state.settings();
    let owner_row = sqlx::query_as::<_, UserRow>(&format!(
        "SELECT {} FROM users WHERE id = ? LIMIT 1",
        UserRow::SELECT_COLS
    ))
    .bind(&row.owner_id)
    .fetch_optional(&state.db)
    .await?;

    let owner = match owner_row {
        Some(u) => PartialUser::from_row_with_settings(&settings, &u),
        None => PartialUser::deleted(row.owner_id.clone()),
    };

    let redirect_uris = row.redirect_uris();
    let bot = row.into_bot_response(&settings, None);
    let icon = bot.as_ref().and_then(|b| b.avatar.clone());
    let description = bot.as_ref().and_then(|b| b.bio.clone());

    Ok(CurrentBotApplicationResponse {
        id: row.id,
        name: row.name,
        icon,
        description,
        bot_public: row.bot_public,
        bot_require_code_grant: row.bot_require_code_grant,
        verify_key: "0".repeat(64),
        owner,
        bot,
        redirect_uris: Some(redirect_uris),
    })
}

pub async fn create_application(
    state: &AppState,
    owner_id: &str,
    is_bot: bool,
    payload: CreateApplicationRequest,
) -> Result<ApplicationResponse, AppError> {
    if is_bot {
        return Err(AppError::access_denied());
    }

    let name = validate_application_name(&payload.name)?;
    let redirect_uris = validate_redirect_uris(payload.redirect_uris)?;
    let bot_public = payload.bot_public.unwrap_or(true);
    let bot_require_code_grant = payload.bot_require_code_grant.unwrap_or(false);

    let app_id = DISCORD_SNOWFLAKE.generate(None).to_string();
    let (client_secret, client_secret_hash) = generate_client_secret();
    let redirect_uris_json = serialize_redirect_uris(&redirect_uris);
    let now = Utc::now().timestamp_millis().max(0) as u64;
    let initial_username = initial_bot_username_candidate(&name);

    let mut tx = state.db.begin().await?;

    let owner_row: Option<(bool, bool, Option<String>, bool)> = sqlx::query_as(
        "SELECT bot, deleted, password_hash, verified FROM users WHERE id = ? FOR UPDATE",
    )
    .bind(owner_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((owner_is_bot, owner_deleted, owner_pw_hash, owner_verified)) = owner_row else {
        return Err(AppError::unauthorized());
    };
    if owner_deleted || owner_is_bot {
        return Err(AppError::access_denied());
    }
    if owner_pw_hash.is_none() {
        return Err(AppError::unclaimed_account_cannot_create_applications());
    }
    if !owner_verified {
        return Err(AppError::account_verification_required(
            "Account verification is required to create applications.",
        ));
    }

    let existing_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM applications WHERE owner_id = ?")
            .bind(owner_id)
            .fetch_one(&mut *tx)
            .await?;
    if existing_count >= MAX_APPLICATIONS_PER_USER {
        return Err(AppError::max_applications());
    }

    let mut bot_username = initial_username;
    let mut bot_discriminator =
        match auth_service::allocate_random_discriminator(&mut tx, &bot_username).await? {
            Some(disc) => disc,
            None => {
                let mut picked = None;
                for _ in 0..5 {
                    let candidate = format!("bot_{}", &Uuid::new_v4().simple().to_string()[..8]);
                    if let Some(disc) =
                        auth_service::allocate_random_discriminator(&mut tx, &candidate).await?
                    {
                        bot_username = candidate;
                        picked = Some(disc);
                        break;
                    }
                }
                picked.ok_or_else(AppError::bot_user_generation_failed)?
            }
        };

    let mut inserted = false;
    for attempt in 0..5 {
        let res = sqlx::query(
            r#"
            INSERT INTO users
                (id, created_at, bot, deleted, public_flags, username, email, verified, password_hash, discriminator)
            VALUES (?, ?, TRUE, FALSE, 0, ?, NULL, TRUE, NULL, ?)
            "#,
        )
        .bind(&app_id)
        .bind(now)
        .bind(&bot_username)
        .bind(&bot_discriminator)
        .execute(&mut *tx)
        .await;

        match res {
            Ok(_) => {
                inserted = true;
                break;
            }
            Err(sqlx::Error::Database(db_err))
                if db_err.is_unique_violation() && attempt + 1 < 5 =>
            {
                if let Some(next_disc) =
                    auth_service::allocate_random_discriminator(&mut tx, &bot_username).await?
                {
                    bot_discriminator = next_disc;
                } else {
                    bot_username = format!("bot_{}", &Uuid::new_v4().simple().to_string()[..8]);
                    bot_discriminator =
                        auth_service::allocate_random_discriminator(&mut tx, &bot_username)
                            .await?
                            .ok_or_else(AppError::bot_user_generation_failed)?;
                }
            }
            Err(err) => return Err(err.into()),
        }
    }
    if !inserted {
        return Err(AppError::bot_user_generation_failed());
    }

    sqlx::query("INSERT INTO user_settings (id) VALUES (?)")
        .bind(&app_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO user_profiles (id) VALUES (?)")
        .bind(&app_id)
        .execute(&mut *tx)
        .await?;

    sqlx::query(
        r#"
        INSERT INTO applications (
            id, owner_id, name, redirect_uris_json, bot_public, bot_require_code_grant,
            bot_user_id, client_secret_hash, created_at
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
        "#,
    )
    .bind(&app_id)
    .bind(owner_id)
    .bind(&name)
    .bind(&redirect_uris_json)
    .bind(bot_public)
    .bind(bot_require_code_grant)
    .bind(&app_id)
    .bind(&client_secret_hash)
    .bind(now)
    .execute(&mut *tx)
    .await?;

    let signed = token::sign(&app_id, &state.config.auth_secret).map_err(AppError::internal)?;
    sqlx::query(
        "INSERT INTO user_sessions (id, user_id, created_at, os, platform) VALUES (?, ?, ?, 'bot', 'application')",
    )
    .bind(&signed.session_id)
    .bind(&app_id)
    .bind(signed.created_at)
    .execute(&mut *tx)
    .await?;

    let row = sqlx::query_as::<_, ApplicationRow>(&format!(
        "{} WHERE a.id = ? LIMIT 1",
        ApplicationRow::SELECT_FROM
    ))
    .bind(&app_id)
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;

    let settings = state.settings();
    Ok(row.into_application_response(&settings, Some(client_secret), Some(signed.token)))
}

pub async fn get_sudo_mfa_methods(
    state: &AppState,
    user_id: &str,
    is_bot: bool,
) -> Result<SudoMfaMethodsResponse, AppError> {
    if is_bot {
        return Err(AppError::access_denied());
    }
    let row: Option<(Option<String>, bool)> =
        sqlx::query_as("SELECT password_hash, deleted FROM users WHERE id = ? LIMIT 1")
            .bind(user_id)
            .fetch_optional(&state.db)
            .await?;
    let Some((pw_hash, deleted)) = row else {
        return Err(AppError::unauthorized());
    };
    if deleted {
        return Err(AppError::unauthorized());
    }
    Ok(SudoMfaMethodsResponse {
        totp: false,
        webauthn: false,
        backup_codes: false,
        has_mfa: false,
        email_code: false,
        password: pw_hash.is_some(),
    })
}

async fn verify_sudo_password(
    state: &AppState,
    user_id: &str,
    password_opt: Option<&str>,
) -> Result<(), AppError> {
    let row: Option<(Option<String>, bool)> =
        sqlx::query_as("SELECT password_hash, deleted FROM users WHERE id = ? LIMIT 1")
            .bind(user_id)
            .fetch_optional(&state.db)
            .await?;
    let Some((pw_hash_opt, deleted)) = row else {
        return Err(AppError::unauthorized());
    };
    if deleted {
        return Err(AppError::unauthorized());
    }

    let Some(pw_hash) = pw_hash_opt else {
        return Ok(());
    };

    let Some(raw_pw) = password_opt.filter(|s| !s.is_empty()) else {
        return Err(AppError::sudo_mode_required(true));
    };

    if raw_pw.len() > MAX_PASSWORD_LENGTH * 4 || raw_pw.chars().count() > MAX_PASSWORD_LENGTH {
        return Err(AppError::validation(
            "password",
            ValidationCode::InvalidPassword,
            "Invalid password.",
        ));
    }

    let valid = auth_service::verify_password_against_hash(raw_pw.to_string(), pw_hash).await?;
    if !valid {
        return Err(AppError::validation(
            "password",
            ValidationCode::InvalidPassword,
            "Invalid password.",
        ));
    }
    Ok(())
}

pub async fn reset_bot_token(
    state: &AppState,
    owner_id: &str,
    is_bot: bool,
    app_id: &str,
    payload: SudoVerificationRequest,
) -> Result<BotTokenResetResponse, AppError> {
    if is_bot {
        return Err(AppError::access_denied());
    }
    if validate_snowflake("application_id", app_id).is_err() {
        return Err(AppError::unknown_application());
    }

    let pre: Option<(String, Option<String>)> =
        sqlx::query_as("SELECT owner_id, bot_user_id FROM applications WHERE id = ? LIMIT 1")
            .bind(app_id)
            .fetch_optional(&state.db)
            .await?;
    let Some((pre_owner_id, pre_bot_id)) = pre else {
        return Err(AppError::unknown_application());
    };
    if pre_owner_id != owner_id {
        return Err(AppError::access_denied());
    }
    if pre_bot_id.is_none() {
        return Err(AppError::bot_user_not_found());
    }

    verify_sudo_password(state, owner_id, payload.password.as_deref()).await?;

    let mut tx = state.db.begin().await?;

    let locked: Option<(String, Option<String>)> =
        sqlx::query_as("SELECT owner_id, bot_user_id FROM applications WHERE id = ? FOR UPDATE")
            .bind(app_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some((locked_owner_id, locked_bot_id)) = locked else {
        return Err(AppError::unknown_application());
    };
    if locked_owner_id != owner_id {
        return Err(AppError::access_denied());
    }
    let Some(bot_id) = locked_bot_id else {
        return Err(AppError::bot_user_not_found());
    };

    let bot_state: Option<(bool,)> =
        sqlx::query_as("SELECT deleted FROM users WHERE id = ? FOR UPDATE")
            .bind(&bot_id)
            .fetch_optional(&mut *tx)
            .await?;
    if !bot_state.is_some_and(|(deleted,)| !deleted) {
        return Err(AppError::bot_user_not_found());
    }

    sqlx::query("DELETE FROM user_sessions WHERE user_id = ?")
        .bind(&bot_id)
        .execute(&mut *tx)
        .await?;

    let signed = token::sign(&bot_id, &state.config.auth_secret).map_err(AppError::internal)?;
    sqlx::query(
        "INSERT INTO user_sessions (id, user_id, created_at, os, platform) VALUES (?, ?, ?, 'bot', 'application')",
    )
    .bind(&signed.session_id)
    .bind(&bot_id)
    .bind(signed.created_at)
    .execute(&mut *tx)
    .await?;

    let row = sqlx::query_as::<_, ApplicationRow>(&format!(
        "{} WHERE a.id = ? LIMIT 1",
        ApplicationRow::SELECT_FROM
    ))
    .bind(app_id)
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;

    state.caches.sessions.invalidate_user(&bot_id);
    for session in state.hub.sessions_for_user(&bot_id) {
        session.close(close_codes::AUTHENTICATION_FAILED);
    }

    let settings = state.settings();
    let bot = row
        .into_bot_response(&settings, None)
        .ok_or_else(AppError::bot_user_not_found)?;

    Ok(BotTokenResetResponse {
        token: signed.token,
        bot,
    })
}

pub async fn delete_application(
    state: &AppState,
    owner_id: &str,
    is_bot: bool,
    app_id: &str,
    payload: SudoVerificationRequest,
) -> Result<(), AppError> {
    if is_bot {
        return Err(AppError::access_denied());
    }
    if validate_snowflake("application_id", app_id).is_err() {
        return Err(AppError::unknown_application());
    }

    let pre_owner_id: Option<String> =
        sqlx::query_scalar("SELECT owner_id FROM applications WHERE id = ? LIMIT 1")
            .bind(app_id)
            .fetch_optional(&state.db)
            .await?;
    let Some(pre_owner) = pre_owner_id else {
        return Err(AppError::unknown_application());
    };
    if pre_owner != owner_id {
        return Err(AppError::access_denied());
    }

    verify_sudo_password(state, owner_id, payload.password.as_deref()).await?;

    let mut tx = state.db.begin().await?;

    let locked: Option<(String, Option<String>)> =
        sqlx::query_as("SELECT owner_id, bot_user_id FROM applications WHERE id = ? FOR UPDATE")
            .bind(app_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some((locked_owner_id, locked_bot_id)) = locked else {
        return Err(AppError::unknown_application());
    };
    if locked_owner_id != owner_id {
        return Err(AppError::access_denied());
    }

    sqlx::query("DELETE FROM applications WHERE id = ?")
        .bind(app_id)
        .execute(&mut *tx)
        .await?;

    let deleted_targets = if let Some(bot_id) = locked_bot_id {
        let bot_active: Option<(bool,)> =
            sqlx::query_as("SELECT deleted FROM users WHERE id = ? LIMIT 1")
                .bind(&bot_id)
                .fetch_optional(&mut *tx)
                .await?;
        if bot_active.is_some_and(|(deleted,)| !deleted) {
            member_service::soft_delete_user_tx(&mut tx, &bot_id).await?
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };

    tx.commit().await?;

    for target in deleted_targets {
        state.caches.sessions.invalidate_user(&target.user_id);
        for session in state.hub.sessions_for_user(&target.user_id) {
            session.close(close_codes::AUTHENTICATION_FAILED);
        }
        let removed_stats = media_service::delete_user_media_dir(
            &state.config.media_dir,
            &target.user_id,
            Vec::new(),
        )
        .await;
        state.storage.apply_removed(removed_stats);
        for (guild_id, removed_threads) in target.guild_removals {
            member_service::after_member_removed(
                state,
                &guild_id,
                &target.user_id,
                removed_threads,
            )
            .await;
        }
    }

    Ok(())
}

pub async fn update_application(
    state: &AppState,
    owner_id: &str,
    is_bot: bool,
    app_id: &str,
    payload: UpdateApplicationRequest,
) -> Result<ApplicationResponse, AppError> {
    if is_bot {
        return Err(AppError::access_denied());
    }
    if validate_snowflake("application_id", app_id).is_err() {
        return Err(AppError::unknown_application());
    }

    let validated_name = payload
        .name
        .as_deref()
        .map(validate_application_name)
        .transpose()?;
    let validated_redirect_uris = match payload.redirect_uris {
        None => None,
        Some(None) => Some(Vec::new()),
        Some(Some(uris)) => Some(validate_redirect_uris(Some(uris))?),
    };

    let mut tx = state.db.begin().await?;
    let locked: Option<(String, String, Option<String>, bool, bool)> = sqlx::query_as(
        "SELECT owner_id, name, redirect_uris_json, bot_public, bot_require_code_grant FROM applications WHERE id = ? FOR UPDATE",
    )
    .bind(app_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((locked_owner, cur_name, cur_uris_json, cur_public, cur_code_grant)) = locked else {
        return Err(AppError::unknown_application());
    };
    if locked_owner != owner_id {
        return Err(AppError::access_denied());
    }

    let mut qb = QueryBuilder::<MySql>::new("UPDATE applications SET ");
    let mut sep = qb.separated(", ");
    let mut has_updates = false;

    if let Some(ref name) = validated_name
        && name != &cur_name
    {
        sep.push("name = ");
        sep.push_bind_unseparated(name.as_str());
        has_updates = true;
    }

    if let Some(ref uris) = validated_redirect_uris {
        let next_json = serialize_redirect_uris(uris);
        if next_json != cur_uris_json {
            sep.push("redirect_uris_json = ");
            sep.push_bind_unseparated(next_json);
            has_updates = true;
        }
    }

    if let Some(bot_public) = payload.bot_public
        && bot_public != cur_public
    {
        sep.push("bot_public = ");
        sep.push_bind_unseparated(bot_public);
        has_updates = true;
    }

    if let Some(code_grant) = payload.bot_require_code_grant
        && code_grant != cur_code_grant
    {
        sep.push("bot_require_code_grant = ");
        sep.push_bind_unseparated(code_grant);
        has_updates = true;
    }

    if has_updates {
        qb.push(" WHERE id = ");
        qb.push_bind(app_id);
        qb.build().execute(&mut *tx).await?;
    }

    let row = sqlx::query_as::<_, ApplicationRow>(&format!(
        "{} WHERE a.id = ? LIMIT 1",
        ApplicationRow::SELECT_FROM
    ))
    .bind(app_id)
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;

    let settings = state.settings();
    Ok(row.into_application_response(&settings, None, None))
}

fn normalize_bot_discriminator_input(raw: &str) -> Result<String, AppError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 4 || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Err(AppError::bot_discriminator_cannot_be_changed());
    }
    let num: u16 = trimmed
        .parse()
        .map_err(|_| AppError::bot_discriminator_cannot_be_changed())?;
    Ok(format!("{num:04}"))
}

pub async fn update_bot_profile(
    state: &AppState,
    owner_id: &str,
    is_bot: bool,
    app_id: &str,
    payload: UpdateBotProfileRequest,
) -> Result<BotProfileResponse, AppError> {
    if is_bot {
        return Err(AppError::access_denied());
    }
    if validate_snowflake("application_id", app_id).is_err() {
        return Err(AppError::unknown_application());
    }

    let settings = state.settings();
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

    let validated_username = if let Some(ref raw_username) = payload.username {
        let trimmed = raw_username.trim();
        auth_service::validate_username(trimmed)?;
        Some(trimmed.to_string())
    } else {
        None
    };

    let validated_discriminator = match payload.discriminator.as_deref() {
        Some(raw) => Some(normalize_bot_discriminator_input(raw)?),
        None => None,
    };

    let validated_bio = if let Some(ref bio_opt) = payload.bio {
        let value = normalize_optional_text("bio", bio_opt.as_deref(), MAX_BOT_BIO_LENGTH)?;
        if let Some(ref text) = value {
            reject_multiline_control_chars("bio", text)?;
        }
        Some(value)
    } else {
        None
    };

    let pre: Option<(String, Option<String>)> =
        sqlx::query_as("SELECT owner_id, bot_user_id FROM applications WHERE id = ? LIMIT 1")
            .bind(app_id)
            .fetch_optional(&state.db)
            .await?;
    let Some((pre_owner, pre_bot_id)) = pre else {
        return Err(AppError::unknown_application());
    };
    if pre_owner != owner_id {
        return Err(AppError::access_denied());
    }
    let Some(bot_id) = pre_bot_id else {
        return Err(AppError::bot_user_not_found());
    };

    let pre_bot: Option<(String, String, bool)> =
        sqlx::query_as("SELECT username, discriminator, deleted FROM users WHERE id = ? LIMIT 1")
            .bind(&bot_id)
            .fetch_optional(&state.db)
            .await?;
    let Some((pre_username, pre_disc, pre_deleted)) = pre_bot else {
        return Err(AppError::bot_user_not_found());
    };
    if pre_deleted {
        return Err(AppError::bot_user_not_found());
    }

    if let Some(ref disc) = validated_discriminator
        && disc != &pre_disc
    {
        return Err(AppError::bot_discriminator_cannot_be_changed());
    }

    let now_ms = Utc::now().timestamp_millis().max(0) as u64;
    if let Some(ref next_name) = validated_username
        && !next_name.eq_ignore_ascii_case(&pre_username)
        && !check_bot_username_change_quota(&bot_id, now_ms)
    {
        return Err(AppError::username_changed_too_many_times());
    }

    let avatar_patch =
        MediaPatch::parse("avatar", &payload.avatar, MediaUploadKind::Avatar).await?;
    let banner_patch =
        MediaPatch::parse("banner", &payload.banner, MediaUploadKind::UserBanner).await?;

    let mut avatar_written = false;
    if let MediaPatch::Upload(ref decoded) = avatar_patch {
        let target = MediaStorageTarget::Avatar {
            user_id: &bot_id,
            storage_hash: &decoded.storage_hash,
        };
        avatar_written =
            storage_service::write_media_tracked(state, &target, Arc::clone(&decoded.bytes))
                .await?;
    }

    let mut banner_written = false;
    if let MediaPatch::Upload(ref decoded) = banner_patch {
        let target = MediaStorageTarget::Banner {
            owner_id: &bot_id,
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
                            user_id: &bot_id,
                            storage_hash: &av.storage_hash,
                        },
                    )
                    .await;
                }
                return Err(err);
            }
        }
    }

    #[derive(sqlx::FromRow)]
    struct BotUpdateLockRow {
        username: String,
        discriminator: String,
        avatar: Option<String>,
        banner: Option<String>,
        global_name: Option<String>,
        public_flags: u32,
        deleted: bool,
    }

    struct BotUpdateTxOutcome {
        old_avatar: Option<String>,
        old_banner: Option<String>,
        has_user_updates: bool,
        has_profile_updates: bool,
        username_changed_beyond_case: bool,
        row: ApplicationRow,
    }

    let res: Result<BotUpdateTxOutcome, AppError> = async {
            let mut tx = state.db.begin().await?;

            let app_lock: Option<(String, Option<String>)> = sqlx::query_as(
                "SELECT owner_id, bot_user_id FROM applications WHERE id = ? FOR UPDATE",
            )
            .bind(app_id)
            .fetch_optional(&mut *tx)
            .await?;
            let Some((locked_owner, locked_bot)) = app_lock else {
                return Err(AppError::unknown_application());
            };
            if locked_owner != owner_id {
                return Err(AppError::access_denied());
            }
            if locked_bot.as_deref() != Some(bot_id.as_str()) {
                return Err(AppError::bot_user_not_found());
            }

            let current = sqlx::query_as::<_, BotUpdateLockRow>(
                "SELECT username, discriminator, avatar, banner, global_name, public_flags, deleted FROM users WHERE id = ? FOR UPDATE",
            )
            .bind(&bot_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(AppError::bot_user_not_found)?;

            if current.deleted {
                return Err(AppError::bot_user_not_found());
            }

            if let Some(ref disc) = validated_discriminator
                && disc != &current.discriminator
            {
                return Err(AppError::bot_discriminator_cannot_be_changed());
            }

            let mut user_qb = QueryBuilder::<MySql>::new("UPDATE users SET ");
            let mut sep = user_qb.separated(", ");
            let mut has_user_updates = false;
            let mut username_changed_beyond_case = false;

            if let Some(ref new_name) = validated_username {
                if !new_name.eq_ignore_ascii_case(&current.username) {
                    if !check_bot_username_change_quota(&bot_id, now_ms) {
                        return Err(AppError::username_changed_too_many_times());
                    }
                    let new_disc =
                        auth_service::allocate_random_discriminator(&mut tx, new_name)
                            .await?
                            .ok_or_else(AppError::username_not_available)?;
                    sep.push("username = ");
                    sep.push_bind_unseparated(new_name.as_str());
                    sep.push("discriminator = ");
                    sep.push_bind_unseparated(new_disc);
                    has_user_updates = true;
                    username_changed_beyond_case = true;
                } else if new_name != &current.username {
                    sep.push("username = ");
                    sep.push_bind_unseparated(new_name.as_str());
                    has_user_updates = true;
                }
            }

            if current.global_name.is_some() {
                sep.push("global_name = ");
                sep.push_bind_unseparated(Option::<String>::None);
                has_user_updates = true;
            }

            match &avatar_patch {
                MediaPatch::Unchanged => {}
                MediaPatch::Clear => {
                    sep.push("avatar = ");
                    sep.push_bind_unseparated(Option::<String>::None);
                    sep.push("avatar_color = ");
                    sep.push_bind_unseparated(Option::<u32>::None);
                    has_user_updates = true;
                }
                MediaPatch::Upload(decoded) => {
                    sep.push("avatar = ");
                    sep.push_bind_unseparated(Some(decoded.asset_hash.as_str()));
                    sep.push("avatar_color = ");
                    sep.push_bind_unseparated(Some(decoded.dominant_color));
                    has_user_updates = true;
                }
            }

            match &banner_patch {
                MediaPatch::Unchanged => {}
                MediaPatch::Clear => {
                    sep.push("banner = ");
                    sep.push_bind_unseparated(Option::<String>::None);
                    sep.push("banner_color = ");
                    sep.push_bind_unseparated(Option::<u32>::None);
                    has_user_updates = true;
                }
                MediaPatch::Upload(decoded) => {
                    sep.push("banner = ");
                    sep.push_bind_unseparated(Some(decoded.asset_hash.as_str()));
                    sep.push("banner_color = ");
                    sep.push_bind_unseparated(Some(decoded.dominant_color));
                    has_user_updates = true;
                }
            }

            if let Some(raw_flags) = payload.bot_flags {
                let bot_flag_mask =
                    (UserFlags::FRIENDLY_BOT | UserFlags::FRIENDLY_BOT_MANUAL_APPROVAL).bits();
                let next_flags =
                    (current.public_flags & !bot_flag_mask) | (raw_flags & bot_flag_mask);
                if next_flags != current.public_flags {
                    sep.push("public_flags = ");
                    sep.push_bind_unseparated(next_flags);
                    has_user_updates = true;
                }
            }

            if has_user_updates {
                user_qb.push(" WHERE id = ");
                user_qb.push_bind(&bot_id);
                if let Err(err) = user_qb.build().execute(&mut *tx).await {
                    if let sqlx::Error::Database(db_err) = &err
                        && db_err.is_unique_violation()
                    {
                        return Err(AppError::username_not_available());
                    }
                    return Err(err.into());
                }
            }

            let mut has_profile_updates = false;
            if let Some(ref bio_val) = validated_bio {
                sqlx::query("INSERT IGNORE INTO user_profiles (id) VALUES (?)")
                    .bind(&bot_id)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("UPDATE user_profiles SET bio = ? WHERE id = ?")
                    .bind(bio_val.as_deref())
                    .bind(&bot_id)
                    .execute(&mut *tx)
                    .await?;
                has_profile_updates = true;
            }

            let row = sqlx::query_as::<_, ApplicationRow>(&format!(
                "{} WHERE a.id = ? LIMIT 1",
                ApplicationRow::SELECT_FROM
            ))
            .bind(app_id)
            .fetch_one(&mut *tx)
            .await?;

            tx.commit().await?;
            Ok(BotUpdateTxOutcome {
                old_avatar: current.avatar,
                old_banner: current.banner,
                has_user_updates,
                has_profile_updates,
                username_changed_beyond_case,
                row,
            })
        }
        .await;

    let BotUpdateTxOutcome {
        old_avatar,
        old_banner,
        has_user_updates,
        has_profile_updates,
        username_changed_beyond_case,
        row,
    } = match res {
        Ok(val) => val,
        Err(err) => {
            if avatar_written && let MediaPatch::Upload(ref decoded) = avatar_patch {
                storage_service::remove_media_tracked(
                    state,
                    &MediaStorageTarget::Avatar {
                        user_id: &bot_id,
                        storage_hash: &decoded.storage_hash,
                    },
                )
                .await;
            }
            if banner_written && let MediaPatch::Upload(ref decoded) = banner_patch {
                storage_service::remove_media_tracked(
                    state,
                    &MediaStorageTarget::Banner {
                        owner_id: &bot_id,
                        storage_hash: &decoded.storage_hash,
                    },
                )
                .await;
            }
            return Err(err);
        }
    };

    if username_changed_beyond_case {
        record_bot_username_change(&bot_id, now_ms);
    }

    if !matches!(avatar_patch, MediaPatch::Unchanged) {
        let old_target =
            old_avatar
                .as_deref()
                .map(strip_animation_prefix)
                .map(|h| MediaStorageTarget::Avatar {
                    user_id: &bot_id,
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
                    owner_id: &bot_id,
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

    if (has_user_updates || has_profile_updates)
        && let Ok(current_bot_user) = user::get_current_user(state, &bot_id).await
    {
        let partial = PartialUser::from(&current_bot_user);
        if has_user_updates {
            state.hub.update_partial_user(&partial);
        }
        state
            .dispatch_user(events::USER_UPDATE, &current_bot_user, &bot_id)
            .await;
        if has_user_updates {
            user::propagate_partial_user_to_guilds(state, &bot_id, &partial).await;
        }
    }

    row.into_bot_profile_response(&settings)
        .ok_or_else(AppError::bot_user_not_found)
}

pub async fn get_public_application(
    state: &AppState,
    viewer: Option<(&str, bool)>,
    app_id: &str,
) -> Result<PublicApplicationResponse, AppError> {
    if validate_snowflake("application_id", app_id).is_err() {
        return Err(AppError::unknown_application());
    }

    let row = sqlx::query_as::<_, ApplicationRow>(&format!(
        "{} WHERE a.id = ? LIMIT 1",
        ApplicationRow::SELECT_FROM
    ))
    .bind(app_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(AppError::unknown_application)?;

    let settings = state.settings();
    let current_user = if let Some((uid, _)) = viewer {
        let u_row = sqlx::query_as::<_, UserRow>(&format!(
            "SELECT {} FROM users WHERE id = ? AND deleted = FALSE LIMIT 1",
            UserRow::SELECT_COLS
        ))
        .bind(uid)
        .fetch_optional(&state.db)
        .await?;
        u_row.map(|u| PartialUser::from_row_with_settings(&settings, &u))
    } else {
        None
    };

    let is_owner = viewer.is_some_and(|(uid, is_bot)| !is_bot && uid == row.owner_id);
    let bot_public = is_owner || row.bot_public;
    let redirect_uris = row.redirect_uris();
    let bot = row.into_public_bot_response(&settings);
    let icon = bot.as_ref().and_then(|b| b.avatar.clone());
    let description = bot.as_ref().and_then(|b| b.bio.clone());

    Ok(PublicApplicationResponse {
        id: row.id,
        name: row.name,
        icon,
        description,
        redirect_uris,
        scopes: vec!["bot".to_string()],
        bot_public,
        bot,
        current_user,
    })
}

fn redirect_uri_matches_registered(registered: &[String], candidate: &str) -> bool {
    let normalize = |raw: &str| -> String {
        let trimmed = raw.trim();
        if let Some((scheme_rest, _)) = trimmed.split_once("://") {
            let suffix_start = scheme_rest.len() + 3;
            let path_part = &trimmed[suffix_start..];
            if !path_part.contains('/') {
                return format!("{trimmed}/");
            }
            if path_part.ends_with('/') && path_part.matches('/').count() == 1 {
                return trimmed.to_string();
            }
        }
        trimmed.to_string()
    };
    let norm_cand = normalize(candidate);
    registered.iter().any(|r| normalize(r) == norm_cand)
}

fn build_consent_redirect_to(
    redirect_uri: Option<&str>,
    guild_id: &str,
    permissions: u64,
    state_param: Option<&str>,
) -> String {
    let Some(base) = redirect_uri.map(str::trim).filter(|s| !s.is_empty()) else {
        return String::new();
    };
    let sep = if base.contains('?') { '&' } else { '?' };
    let mut url = format!(
        "{base}{sep}guild_id={}",
        percent_encode_path_segment(guild_id)
    );
    if permissions > 0 {
        let _ = write!(url, "&permissions={permissions}");
    }
    if let Some(st) = state_param.map(str::trim).filter(|s| !s.is_empty()) {
        let _ = write!(url, "&state={}", percent_encode_path_segment(st));
    }
    url
}

pub async fn authorize_consent(
    state: &AppState,
    actor_id: &str,
    is_bot: bool,
    can_use_threads: bool,
    payload: AuthorizeConsentRequest,
) -> Result<AuthorizeConsentResponse, AppError> {
    if is_bot {
        return Err(AppError::access_denied());
    }

    if validate_snowflake("client_id", payload.client_id.trim()).is_err() {
        return Err(AppError::unknown_application());
    }
    let client_id = payload.client_id.trim().to_string();

    let scopes: Vec<&str> = payload.scope.split_whitespace().collect();
    if scopes.is_empty() {
        return Err(AppError::oauth2_invalid_scope(
            "At least one scope is required.",
        ));
    }
    for s in &scopes {
        if !matches!(*s, "identify" | "email" | "guilds" | "connections" | "bot") {
            return Err(AppError::oauth2_invalid_scope(
                "Unknown OAuth2 scope requested.",
            ));
        }
    }
    if scopes.iter().any(|&s| s != "bot") {
        return Err(AppError::oauth2_invalid_scope(
            "Only the 'bot' scope is supported on this instance.",
        ));
    }

    if payload.channel_id.is_some() {
        return Err(AppError::invalid_channel_type());
    }

    let Some(guild_id) = payload
        .guild_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
    else {
        return Err(AppError::oauth2_invalid_request(
            "guild_id is required to install a bot.",
        ));
    };
    if validate_snowflake("guild_id", &guild_id).is_err() {
        return Err(AppError::unknown_guild());
    }

    let code_challenge = payload
        .code_challenge
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let code_challenge_method = payload
        .code_challenge_method
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    match (code_challenge, code_challenge_method) {
        (Some(_), Some("S256")) | (None, None) => {}
        _ => {
            return Err(AppError::oauth2_invalid_request(
                "Invalid PKCE challenge parameters.",
            ));
        }
    }

    if let Some(ref rt) = payload.response_type
        && rt.trim() != "code"
        && !rt.trim().is_empty()
    {
        return Err(AppError::oauth2_invalid_request(
            "Unsupported response_type.",
        ));
    }

    let requested_perms = PermissionFlags::from_bits_truncate(payload.permissions.unwrap_or(0));
    if !can_use_threads && requested_perms.intersects(PermissionFlags::THREAD_GATED_BITS) {
        return Err(AppError::oauth2_invalid_request(
            "Thread permissions require the channel_threads client capability.",
        ));
    }

    let actor_perms =
        permission_service::compute_guild_permissions(state, &guild_id, actor_id).await?;
    if !actor_perms.intersects(PermissionFlags::MANAGE_GUILD | PermissionFlags::ADMINISTRATOR)
        || !actor_perms.contains(requested_perms)
    {
        return Err(AppError::missing_permissions());
    }

    let mut tx = state.db.begin().await?;

    let guild_exists: Option<(String,)> =
        sqlx::query_as("SELECT id FROM guilds WHERE id = ? FOR UPDATE")
            .bind(&guild_id)
            .fetch_optional(&mut *tx)
            .await?;
    if guild_exists.is_none() {
        return Err(AppError::unknown_guild());
    }

    #[derive(sqlx::FromRow)]
    struct AppConsentLockRow {
        owner_id: String,
        name: String,
        redirect_uris_json: Option<String>,
        bot_public: bool,
        bot_require_code_grant: bool,
        bot_user_id: Option<String>,
    }

    let app = sqlx::query_as::<_, AppConsentLockRow>(
        "SELECT owner_id, name, redirect_uris_json, bot_public, bot_require_code_grant, bot_user_id FROM applications WHERE id = ? FOR UPDATE",
    )
    .bind(&client_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(AppError::unknown_application)?;

    if !app.bot_public && app.owner_id != actor_id {
        return Err(AppError::bot_is_private());
    }

    let Some(bot_id) = app.bot_user_id else {
        return Err(AppError::not_a_bot_application());
    };

    let registered_uris = parse_redirect_uris(app.redirect_uris_json.as_deref());
    let req_redirect_uri = payload
        .redirect_uri
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(uri) = req_redirect_uri {
        if !redirect_uri_matches_registered(&registered_uris, uri) {
            return Err(AppError::oauth2_invalid_request(
                "redirect_uri is not registered for this application.",
            ));
        }
    } else if app.bot_require_code_grant {
        return Err(AppError::oauth2_invalid_request(
            "redirect_uri is required for this application.",
        ));
    }

    let already_in_guild: Option<(i32,)> =
        sqlx::query_as("SELECT 1 FROM guild_members WHERE guild_id = ? AND user_id = ? LIMIT 1")
            .bind(&guild_id)
            .bind(&bot_id)
            .fetch_optional(&mut *tx)
            .await?;
    if already_in_guild.is_some() {
        return Err(AppError::bot_already_in_guild());
    }

    let inserted = member_service::insert_member_tx_with_source(
        &mut tx,
        &bot_id,
        &guild_id,
        Some(member_service::JoinSource {
            kind: JoinSourceType::BotInvite,
            invite_code: None,
            inviter_id: Some(actor_id),
        }),
        state.settings().community.premium_everyone,
    )
    .await?;
    if !inserted {
        return Err(AppError::bot_already_in_guild());
    }

    let mut shifted_roles: Vec<Role> = Vec::new();
    let mut created_role: Option<Role> = None;

    if !requested_perms.is_empty() {
        let role_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM roles WHERE guild_id = ?")
            .bind(&guild_id)
            .fetch_one(&mut *tx)
            .await?;
        if role_count >= MAX_GUILD_ROLES {
            return Err(AppError::max_guild_roles());
        }

        let existing_rows = sqlx::query_as::<_, RoleRow>(&format!(
            "SELECT {} FROM roles WHERE guild_id = ? AND id != ? ORDER BY position ASC, CAST(id AS UNSIGNED) ASC FOR UPDATE",
            RoleRow::SELECT_COLS
        ))
        .bind(&guild_id)
        .bind(&guild_id)
        .fetch_all(&mut *tx)
        .await?;

        for (idx, mut r) in existing_rows.into_iter().enumerate() {
            let new_pos = (idx + 2) as u32;
            if r.position != new_pos {
                sqlx::query("UPDATE roles SET position = ? WHERE id = ? AND guild_id = ?")
                    .bind(new_pos)
                    .bind(&r.id)
                    .bind(&guild_id)
                    .execute(&mut *tx)
                    .await?;
                r.position = new_pos;
                shifted_roles.push(Role::from(r));
            }
        }
        shifted_roles.reverse();

        let role_id = DISCORD_SNOWFLAKE.generate(None).to_string();
        let trimmed_role_name: String =
            app.name.trim().chars().take(MAX_ROLE_NAME_LENGTH).collect();
        let role_name = if trimmed_role_name.is_empty() {
            "bot".to_string()
        } else {
            trimmed_role_name
        };

        sqlx::query(
            "INSERT INTO roles (id, guild_id, position, name, color, icon, unicode_emoji, hoist, mentionable, permissions) VALUES (?, ?, 1, ?, 0, NULL, NULL, FALSE, FALSE, ?)",
        )
        .bind(&role_id)
        .bind(&guild_id)
        .bind(&role_name)
        .bind(requested_perms.bits())
        .execute(&mut *tx)
        .await?;

        sqlx::query("INSERT INTO guild_member_roles (guild_id, user_id, role_id) VALUES (?, ?, ?)")
            .bind(&guild_id)
            .bind(&bot_id)
            .bind(&role_id)
            .execute(&mut *tx)
            .await?;

        let created_row = sqlx::query_as::<_, RoleRow>(&format!(
            "SELECT {} FROM roles WHERE id = ? AND guild_id = ?",
            RoleRow::SELECT_COLS
        ))
        .bind(&role_id)
        .bind(&guild_id)
        .fetch_one(&mut *tx)
        .await?;
        created_role = Some(Role::from(created_row));
    }

    tx.commit().await?;

    if !shifted_roles.is_empty() {
        state
            .dispatch_guild(
                events::GUILD_ROLE_UPDATE_BULK,
                &GuildRoleBulkEvent {
                    guild_id: &guild_id,
                    roles: &shifted_roles,
                },
                &guild_id,
            )
            .await;
    }
    if let Some(ref role) = created_role {
        state
            .dispatch_guild(
                events::GUILD_ROLE_CREATE,
                &GuildRoleEvent {
                    guild_id: &guild_id,
                    role,
                },
                &guild_id,
            )
            .await;
    }

    member_service::on_member_joined(state, &bot_id, &guild_id).await?;

    audit_log_service::record_best_effort(
        state,
        audit_log_service::RecordAuditLog {
            guild_id: &guild_id,
            actor_id,
            action: AuditLogActionType::BotAdd,
            target_id: Some(&bot_id),
            reason: None,
            options: AuditLogOptions {
                integration_type: Some(0),
                ..Default::default()
            },
            changes: Vec::new(),
        },
    )
    .await;

    let redirect_to = build_consent_redirect_to(
        req_redirect_uri,
        &guild_id,
        requested_perms.bits(),
        payload.state.as_deref(),
    );

    Ok(AuthorizeConsentResponse { redirect_to })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_application_name_and_redirect_uris() {
        assert_eq!(validate_application_name("  Parrot ").unwrap(), "Parrot");
        assert!(validate_application_name("   ").is_err());
        assert!(validate_application_name(&"a".repeat(101)).is_err());
        assert!(validate_application_name("bad\nname").is_err());

        assert!(is_valid_redirect_uri("https://example.com/callback"));
        assert!(is_valid_redirect_uri("http://localhost:3000/callback"));
        assert!(is_valid_redirect_uri("http://dev.localhost/cb"));
        assert!(is_valid_redirect_uri("http://127.0.0.1:8080/cb"));
        assert!(is_valid_redirect_uri("http://[::1]:8080/cb"));
        assert!(!is_valid_redirect_uri("http://example.com/callback"));
        assert!(!is_valid_redirect_uri("https://user:pass@example.com/cb"));
        assert!(!is_valid_redirect_uri("javascript:alert(1)"));
        assert!(!is_valid_redirect_uri("https://example.com/with space"));

        let deduped = validate_redirect_uris(Some(vec![
            " https://a.example/cb ".to_string(),
            "https://a.example/cb".to_string(),
            "http://localhost/cb".to_string(),
        ]))
        .unwrap();
        assert_eq!(deduped, vec!["https://a.example/cb", "http://localhost/cb"]);

        let too_many: Vec<String> = (0..11)
            .map(|i| format!("https://example.com/cb/{i}"))
            .collect();
        assert!(validate_redirect_uris(Some(too_many)).is_err());
    }

    #[test]
    fn derives_initial_bot_username_safely() {
        assert_eq!(initial_bot_username_candidate("MyBot_1"), "MyBot_1");
        assert_eq!(
            initial_bot_username_candidate("Party Parrot!"),
            "party_parrot"
        );
        assert!(initial_bot_username_candidate("everyone").starts_with("user_"));
    }

    #[test]
    fn validates_bot_discriminator_redirect_matching_and_consent_url() {
        assert_eq!(normalize_bot_discriminator_input("42").unwrap(), "0042");
        assert!(normalize_bot_discriminator_input("abcd").is_err());

        let registered = vec!["https://example.com".to_string()];
        assert!(redirect_uri_matches_registered(
            &registered,
            "https://example.com/"
        ));
        assert!(!redirect_uri_matches_registered(
            &registered,
            "https://evil.com/"
        ));

        assert_eq!(
            build_consent_redirect_to(None, "123", 1024, Some("xyz")),
            ""
        );
        assert_eq!(
            build_consent_redirect_to(Some("https://example.com/cb"), "123", 1024, Some("a b")),
            "https://example.com/cb?guild_id=123&permissions=1024&state=a%20b"
        );
    }
}
