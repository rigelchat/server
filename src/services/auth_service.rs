use std::sync::{Arc, LazyLock};
use std::time::Duration;

use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use chrono::Utc;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use uuid::Uuid;

use crate::AppState;
use crate::constants::flags::UserFlags;
use crate::constants::limits::{
    MAX_GLOBAL_NAME_LENGTH, MAX_PASSWORD_LENGTH, MAX_USERNAME_LENGTH,
    MAX_USERNAME_SUGGESTION_SEED_LENGTH, MIN_PASSWORD_LENGTH, SESSION_TOUCH_INTERVAL_MS,
    SESSION_TTL_MS,
};
use crate::constants::user::{DEFAULT_DISCRIMINATOR, DEFAULT_THEME, VALID_THEMES};
use crate::error::{AppError, ValidationCode};
use crate::models::rest::auth::{LoginRequest, LoginResponse, RegisterRequest};
use crate::models::user::{PartialUser, UserRow};
use crate::settings::{LoginMode, RegistrationMode, TagStyle};
use crate::utils::validation::{is_valid_email, reject_control_chars};
use crate::utils::{snowflake::DISCORD_SNOWFLAKE, token};

static DUMMY_PASSWORD_HASH: LazyLock<String> = LazyLock::new(|| {
    Argon2::default()
        .hash_password(b"rigel-dummy-timing-check")
        .map(|h| h.to_string())
        .unwrap_or_default()
});

const ARGON2_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(5);

static ARGON2_SEMAPHORE: LazyLock<Arc<Semaphore>> = LazyLock::new(|| {
    let permits = std::thread::available_parallelism()
        .map(|n| n.get().clamp(2, 16))
        .unwrap_or(4);
    Arc::new(Semaphore::new(permits))
});

async fn acquire_argon2_permit() -> Result<OwnedSemaphorePermit, AppError> {
    match tokio::time::timeout(
        ARGON2_ACQUIRE_TIMEOUT,
        Arc::clone(&ARGON2_SEMAPHORE).acquire_owned(),
    )
    .await
    {
        Ok(Ok(permit)) => Ok(permit),
        Ok(Err(e)) => Err(AppError::internal(format!("Argon2 semaphore closed: {e}"))),
        Err(_) => Err(AppError::service_unavailable(
            "Authentication service is temporarily busy. Please try again.",
        )),
    }
}

fn parse_login_identifier(raw: &str, login_mode: LoginMode) -> (String, Option<String>) {
    let trimmed = raw.trim();
    if let Some((name, tag)) = trimmed.rsplit_once('#')
        && !name.is_empty()
        && (1..=4).contains(&tag.len())
        && tag.bytes().all(|b| b.is_ascii_digit())
        && let Ok(num) = tag.parse::<u16>()
        && num <= 9999
    {
        return (name.to_string(), Some(format!("{num:04}")));
    }
    if login_mode == LoginMode::Username
        && let Some((local, _host)) = trimmed.split_once('@')
        && !local.is_empty()
    {
        return (local.to_string(), None);
    }
    (trimmed.to_string(), None)
}

/// Pick an unused 4-digit discriminator (`"0001".."=9999"`) for `username` inside `tx`.
pub(crate) async fn allocate_random_discriminator(
    tx: &mut sqlx::MySqlConnection,
    username: &str,
) -> Result<Option<String>, AppError> {
    let rows: Vec<(String,)> = sqlx::query_as("SELECT discriminator FROM users WHERE username = ?")
        .bind(username)
        .fetch_all(&mut *tx)
        .await?;

    let mut used = [false; 10_000];
    let mut non_zero_taken = 0usize;
    for (disc,) in rows {
        if let Ok(num) = disc.parse::<usize>()
            && (1..=9999).contains(&num)
            && !used[num]
        {
            used[num] = true;
            non_zero_taken += 1;
        }
    }
    if non_zero_taken >= 9999 {
        return Ok(None);
    }

    let bytes = Uuid::new_v4();
    let seed = u32::from_le_bytes([
        bytes.as_bytes()[0],
        bytes.as_bytes()[1],
        bytes.as_bytes()[2],
        bytes.as_bytes()[3],
    ]) as usize;
    let start = (seed % 9999) + 1;
    for offset in 0..9999 {
        let candidate = ((start - 1 + offset) % 9999) + 1;
        if !used[candidate] {
            return Ok(Some(format!("{candidate:04}")));
        }
    }
    Ok(None)
}

pub fn validate_password(password: &str) -> Result<(), AppError> {
    let len = password.chars().count();
    if !(MIN_PASSWORD_LENGTH..=MAX_PASSWORD_LENGTH).contains(&len)
        || password.len() > MAX_PASSWORD_LENGTH * 4
        || password.trim().is_empty()
    {
        return Err(AppError::validation(
            "password",
            ValidationCode::PasswordLengthInvalid,
            format!(
                "Password must be between {MIN_PASSWORD_LENGTH} and {MAX_PASSWORD_LENGTH} characters."
            ),
        ));
    }
    Ok(())
}

pub fn validate_username(username: &str) -> Result<(), AppError> {
    if username.is_empty() || username.len() > MAX_USERNAME_LENGTH {
        return Err(AppError::validation(
            "username",
            ValidationCode::UsernameLengthInvalid,
            "Username must be between 1 and 32 characters.",
        ));
    }
    if !username
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return Err(AppError::validation(
            "username",
            ValidationCode::UsernameInvalidCharacters,
            "Username can only contain Latin letters, numbers, and underscores.",
        ));
    }

    let lower = username.to_ascii_lowercase();
    if lower == "everyone" || lower == "here" {
        return Err(AppError::validation(
            "username",
            ValidationCode::UsernameReservedValue,
            "Username can't be \"everyone\" or \"here\".",
        ));
    }
    if lower.contains("fluxer") || lower.contains("system message") {
        return Err(AppError::validation(
            "username",
            ValidationCode::UsernameCannotContainReservedTerms,
            "Username can't contain reserved terms.",
        ));
    }

    Ok(())
}

pub fn suggest_username_from_display(global_name: &str) -> String {
    let bounded: String = global_name
        .trim()
        .chars()
        .take(MAX_USERNAME_SUGGESTION_SEED_LENGTH)
        .collect();
    let sanitized: String = bounded
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = sanitized.trim_matches('_').to_string();
    let candidate = if trimmed.is_empty() {
        format!("user_{}", &Uuid::new_v4().simple().to_string()[..8])
    } else {
        trimmed.chars().take(28).collect()
    };

    if validate_username(&candidate).is_ok() {
        candidate
    } else {
        format!("user_{}", &Uuid::new_v4().simple().to_string()[..8])
    }
}

fn spawn_session_touch(db: sqlx::MySqlPool, session_id: String, user_id: String, now_ms: u64) {
    tokio::spawn(async move {
        let _ =
            sqlx::query("UPDATE user_sessions SET last_used_at = ? WHERE id = ? AND user_id = ?")
                .bind(now_ms)
                .bind(&session_id)
                .bind(&user_id)
                .execute(&db)
                .await;
    });
}

pub async fn is_session_active(
    state: &AppState,
    session_id: &str,
    user_id: &str,
) -> Result<Option<bool>, AppError> {
    if let Some((is_bot, last_active_ms)) = state.caches.sessions.get(session_id, user_id) {
        let now_ms = Utc::now().timestamp_millis().max(0) as u64;
        let elapsed = now_ms.saturating_sub(last_active_ms);
        if !is_bot && elapsed > SESSION_TTL_MS {
            state.caches.sessions.invalidate_session(session_id);
            let _ = sqlx::query("DELETE FROM user_sessions WHERE id = ? AND user_id = ?")
                .bind(session_id)
                .bind(user_id)
                .execute(&state.db)
                .await;
            return Ok(None);
        }
        if elapsed > SESSION_TOUCH_INTERVAL_MS {
            state.caches.sessions.mark_touched(session_id, now_ms);
            spawn_session_touch(
                state.db.clone(),
                session_id.to_string(),
                user_id.to_string(),
                now_ms,
            );
        }
        return Ok(Some(is_bot));
    }

    is_session_active_fresh(state, session_id, user_id).await
}

pub async fn is_session_active_fresh(
    state: &AppState,
    session_id: &str,
    user_id: &str,
) -> Result<Option<bool>, AppError> {
    let row: Option<(u64, Option<u64>, bool, bool)> = sqlx::query_as(
        r#"
        SELECT us.created_at, us.last_used_at, u.bot, u.deleted
        FROM user_sessions us
        INNER JOIN users u ON u.id = us.user_id
        WHERE us.id = ? AND us.user_id = ?
        LIMIT 1
        "#,
    )
    .bind(session_id)
    .bind(user_id)
    .fetch_optional(&state.db)
    .await?;

    let Some((created_at, last_used_at, is_bot, is_deleted)) = row else {
        state.caches.sessions.invalidate_session(session_id);
        return Ok(None);
    };
    if is_deleted {
        state.caches.sessions.invalidate_session(session_id);
        let _ = sqlx::query("DELETE FROM user_sessions WHERE id = ? AND user_id = ?")
            .bind(session_id)
            .bind(user_id)
            .execute(&state.db)
            .await;
        return Ok(None);
    }

    let last_active_ms = last_used_at.unwrap_or(created_at);
    let now_ms = Utc::now().timestamp_millis().max(0) as u64;
    let elapsed = now_ms.saturating_sub(last_active_ms);

    if !is_bot && elapsed > SESSION_TTL_MS {
        state.caches.sessions.invalidate_session(session_id);
        let _ = sqlx::query("DELETE FROM user_sessions WHERE id = ? AND user_id = ?")
            .bind(session_id)
            .bind(user_id)
            .execute(&state.db)
            .await;
        return Ok(None);
    }

    let cached_active_ms = if elapsed > SESSION_TOUCH_INTERVAL_MS {
        spawn_session_touch(
            state.db.clone(),
            session_id.to_string(),
            user_id.to_string(),
            now_ms,
        );
        now_ms
    } else {
        last_active_ms
    };

    state.caches.sessions.insert(
        session_id.to_string(),
        user_id.to_string(),
        is_bot,
        cached_active_ms,
    );

    Ok(Some(is_bot))
}

pub(crate) async fn verify_password_against_hash(
    password: String,
    hash_owned: String,
) -> Result<bool, AppError> {
    let permit = acquire_argon2_permit().await?;
    Ok(tokio::task::spawn_blocking(move || {
        let _permit = permit;
        PasswordHash::new(&hash_owned)
            .map(|parsed| {
                Argon2::default()
                    .verify_password(password.as_bytes(), &parsed)
                    .is_ok()
            })
            .unwrap_or(false)
    })
    .await
    .unwrap_or(false))
}

pub async fn is_username_available(state: &AppState, username: &str) -> Result<bool, AppError> {
    let trimmed = username.trim();
    validate_username(trimmed)?;
    let settings = state.settings();

    match settings.auth.tag_style {
        TagStyle::None => {
            let existing: Option<(String,)> = sqlx::query_as(
                "SELECT id FROM users WHERE username = ? AND discriminator = ? AND deleted = FALSE LIMIT 1",
            )
            .bind(trimmed)
            .bind(DEFAULT_DISCRIMINATOR)
            .fetch_optional(&state.db)
            .await?;
            Ok(existing.is_none())
        }
        TagStyle::Random => {
            let taken_count: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM users WHERE username = ? AND discriminator != ? AND deleted = FALSE",
            )
            .bind(trimmed)
            .bind(DEFAULT_DISCRIMINATOR)
            .fetch_one(&state.db)
            .await?;
            Ok(taken_count < 9999)
        }
    }
}

pub async fn logout(state: &AppState, user_id: &str, session_id: &str) -> Result<(), AppError> {
    sqlx::query("DELETE FROM user_sessions WHERE id = ?")
        .bind(session_id)
        .execute(&state.db)
        .await?;

    state.caches.sessions.invalidate_session(session_id);
    state.hub.close_auth_session(user_id, session_id);
    Ok(())
}

pub async fn login(state: &AppState, payload: LoginRequest) -> Result<LoginResponse, AppError> {
    if payload.password.is_empty()
        || payload.password.len() > MAX_PASSWORD_LENGTH * 4
        || payload.password.chars().count() > MAX_PASSWORD_LENGTH
    {
        return Err(AppError::validation(
            "login",
            ValidationCode::InvalidLoginOrPassword,
            "Invalid username or password.",
        ));
    }

    let raw_identifier = payload.identifier().ok_or_else(|| {
        AppError::validation(
            "login",
            ValidationCode::InvalidLoginOrPassword,
            "Invalid username or password.",
        )
    })?;
    let settings = state.settings();
    let (normalized, explicit_tag) =
        parse_login_identifier(raw_identifier, settings.auth.login_mode);

    let user = if let Some(ref tag) = explicit_tag {
        sqlx::query_as::<_, UserRow>(&format!(
            "SELECT {} FROM users WHERE username = ? AND discriminator = ? AND deleted = FALSE LIMIT 1",
            UserRow::SELECT_COLS
        ))
        .bind(&normalized)
        .bind(tag)
        .fetch_optional(&state.db)
        .await?
    } else {
        match settings.auth.login_mode {
            LoginMode::Email => {
                let by_email = sqlx::query_as::<_, UserRow>(&format!(
                    "SELECT {} FROM users WHERE email = ? AND deleted = FALSE LIMIT 1",
                    UserRow::SELECT_COLS
                ))
                .bind(raw_identifier)
                .fetch_optional(&state.db)
                .await?;
                if by_email.is_some() {
                    by_email
                } else {
                    let rows = sqlx::query_as::<_, UserRow>(&format!(
                        "SELECT {} FROM users WHERE username = ? AND deleted = FALSE LIMIT 2",
                        UserRow::SELECT_COLS
                    ))
                    .bind(&normalized)
                    .fetch_all(&state.db)
                    .await?;
                    if rows.len() == 1 {
                        rows.into_iter().next()
                    } else {
                        None
                    }
                }
            }
            LoginMode::Username => {
                let rows = sqlx::query_as::<_, UserRow>(&format!(
                    "SELECT {} FROM users WHERE (username = ? OR username = ?) AND deleted = FALSE LIMIT 2",
                    UserRow::SELECT_COLS
                ))
                .bind(raw_identifier)
                .bind(&normalized)
                .fetch_all(&state.db)
                .await?;
                if rows.len() == 1 {
                    rows.into_iter().next()
                } else {
                    None
                }
            }
        }
    };

    let (user, hash_owned) = match user.and_then(|mut u| u.password_hash.take().map(|h| (u, h))) {
        Some(pair) => pair,
        None => {
            let password_owned = payload.password;
            let permit = acquire_argon2_permit().await?;
            let _ = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                if let Ok(parsed) = PasswordHash::new(&DUMMY_PASSWORD_HASH) {
                    let _ = Argon2::default().verify_password(password_owned.as_bytes(), &parsed);
                }
            })
            .await;
            return Err(AppError::validation(
                "login",
                ValidationCode::InvalidLoginOrPassword,
                "Invalid username or password.",
            ));
        }
    };

    let password_owned = payload.password;
    let valid = verify_password_against_hash(password_owned, hash_owned).await?;

    if !valid {
        return Err(AppError::validation(
            "login",
            ValidationCode::InvalidLoginOrPassword,
            "Invalid username or password.",
        ));
    }

    let mut tx = state.db.begin().await?;

    sqlx::query("INSERT IGNORE INTO user_settings (id) VALUES (?)")
        .bind(&user.id)
        .execute(&mut *tx)
        .await?;

    sqlx::query("INSERT IGNORE INTO user_profiles (id) VALUES (?)")
        .bind(&user.id)
        .execute(&mut *tx)
        .await?;

    let signed = token::sign(&user.id, &state.config.auth_secret).map_err(AppError::internal)?;

    sqlx::query("INSERT INTO user_sessions (id, user_id, created_at) VALUES (?, ?, ?)")
        .bind(&signed.session_id)
        .bind(&user.id)
        .bind(signed.created_at)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;

    let partial = PartialUser::from_row_with_settings(&settings, &user);
    if let Some(code) = payload
        .invite_code
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())
    {
        let _ = crate::services::invite_service::accept_invite(state, code, &partial.id).await;
    }

    Ok(LoginResponse {
        token: signed.token,
        user_id: user.id,
        user: partial,
    })
}

pub async fn register(
    state: &AppState,
    payload: RegisterRequest,
) -> Result<LoginResponse, AppError> {
    let settings = state.settings();
    if settings.auth.registration_mode == RegistrationMode::Closed {
        return Err(AppError::registration_closed(
            "Registration is closed on this instance.",
        ));
    }

    let email_to_store: Option<String> = match settings.auth.login_mode {
        LoginMode::Email => {
            let raw = payload.email.as_deref().map(str::trim).unwrap_or("");
            if raw.is_empty() {
                return Err(AppError::validation(
                    "email",
                    ValidationCode::EmailIsRequired,
                    "Email is required.",
                ));
            }
            if !is_valid_email(raw) {
                return Err(AppError::validation(
                    "email",
                    ValidationCode::InvalidEmailFormat,
                    "Invalid email address format.",
                ));
            }
            let lower = raw.to_ascii_lowercase();
            let exists: Option<(String,)> =
                sqlx::query_as("SELECT id FROM users WHERE email = ? LIMIT 1")
                    .bind(&lower)
                    .fetch_optional(&state.db)
                    .await?;
            if exists.is_some() {
                return Err(AppError::validation(
                    "email",
                    ValidationCode::EmailAlreadyInUse,
                    "Email is already in use.",
                ));
            }
            Some(lower)
        }
        LoginMode::Username => None,
    };

    let global_name = payload
        .global_name
        .map(|g| g.trim().to_string())
        .filter(|g| !g.is_empty());

    if let Some(ref g) = global_name {
        if g.chars().count() > MAX_GLOBAL_NAME_LENGTH {
            return Err(AppError::validation(
                "global_name",
                ValidationCode::GlobalNameLengthInvalid,
                "Display name must be at most 32 characters.",
            ));
        }
        reject_control_chars("global_name", g)?;
    }

    let explicit_username = payload
        .username
        .as_deref()
        .map(|u| u.trim().to_string())
        .filter(|u| !u.is_empty());

    let has_explicit_username = explicit_username.is_some();
    let mut username = match explicit_username {
        Some(u) => {
            validate_username(&u)?;
            u
        }
        None => {
            let legacy_local = payload
                .email
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .and_then(|e| e.split_once('@').map(|(l, _)| l))
                .unwrap_or("");
            let seed = global_name.as_deref().unwrap_or(legacy_local);
            suggest_username_from_display(seed)
        }
    };

    let password = payload.password.as_deref().unwrap_or("");
    validate_password(password)?;

    let theme = payload
        .theme
        .as_deref()
        .filter(|t| VALID_THEMES.contains(t))
        .unwrap_or(DEFAULT_THEME);

    let password_owned = password.to_string();
    let password_hash = {
        let permit = acquire_argon2_permit().await?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            Argon2::default()
                .hash_password(password_owned.as_bytes())
                .map(|h| h.to_string())
                .map_err(|err| format!("Password hashing failed: {err}"))
        })
        .await
        .map_err(|err| AppError::internal(format!("Password hashing task failed: {err}")))?
        .map_err(AppError::internal)?
    };

    let mut tx = state.db.begin().await?;

    let mut discriminator = match settings.auth.tag_style {
        TagStyle::None => {
            let existing: Option<(String,)> = sqlx::query_as(
                "SELECT id FROM users WHERE username = ? AND discriminator = ? LIMIT 1",
            )
            .bind(&username)
            .bind(DEFAULT_DISCRIMINATOR)
            .fetch_optional(&mut *tx)
            .await?;

            if existing.is_some() {
                if has_explicit_username {
                    return Err(AppError::validation(
                        "username",
                        ValidationCode::UsernameAlreadyTaken,
                        "This username is already taken.",
                    ));
                }
                let base: String = username.chars().take(27).collect();
                for _ in 0..5 {
                    let suffix = &Uuid::new_v4().simple().to_string()[..4];
                    let candidate = format!("{base}_{suffix}");
                    let taken: Option<(String,)> = sqlx::query_as(
                        "SELECT id FROM users WHERE username = ? AND discriminator = ? LIMIT 1",
                    )
                    .bind(&candidate)
                    .bind(DEFAULT_DISCRIMINATOR)
                    .fetch_optional(&mut *tx)
                    .await?;
                    username = candidate;
                    if taken.is_none() {
                        break;
                    }
                }
            }
            DEFAULT_DISCRIMINATOR.to_string()
        }
        TagStyle::Random => {
            if let Some(disc) = allocate_random_discriminator(&mut tx, &username).await? {
                disc
            } else if has_explicit_username {
                return Err(AppError::validation(
                    "username",
                    ValidationCode::TooManyUsersWithUsername,
                    "Too many users have this username. Please try another.",
                ));
            } else {
                let base: String = username.chars().take(27).collect();
                let mut assigned = None;
                for _ in 0..5 {
                    let suffix = &Uuid::new_v4().simple().to_string()[..4];
                    let candidate = format!("{base}_{suffix}");
                    if let Some(disc) = allocate_random_discriminator(&mut tx, &candidate).await? {
                        username = candidate;
                        assigned = Some(disc);
                        break;
                    }
                }
                assigned.ok_or_else(|| {
                    AppError::validation(
                        "username",
                        ValidationCode::TooManyUsersWithUsername,
                        "Too many users have this username. Please try another.",
                    )
                })?
            }
        }
    };

    let any_human: Option<(i32,)> = sqlx::query_as("SELECT 1 FROM users WHERE bot = FALSE LIMIT 1")
        .fetch_optional(&mut *tx)
        .await?;

    let public_flags = if any_human.is_none() {
        let lock_row: Option<(String,)> = sqlx::query_as(
            "SELECT setting_key FROM instance_settings WHERE setting_key = '_version' FOR UPDATE",
        )
        .fetch_optional(&mut *tx)
        .await?;
        if lock_row.is_none() {
            sqlx::query(
                "INSERT IGNORE INTO instance_settings (setting_key, setting_value, updated_at) VALUES ('_version', '1', 0)",
            )
            .execute(&mut *tx)
            .await?;
            let _: Option<(String,)> = sqlx::query_as(
                "SELECT setting_key FROM instance_settings WHERE setting_key = '_version' FOR UPDATE",
            )
            .fetch_optional(&mut *tx)
            .await?;
        }

        let recheck: Option<(i32,)> =
            sqlx::query_as("SELECT 1 FROM users WHERE bot = FALSE LIMIT 1 FOR UPDATE")
                .fetch_optional(&mut *tx)
                .await?;
        if recheck.is_none() {
            UserFlags::STAFF.bits()
        } else {
            0
        }
    } else {
        0
    };

    let user_id = DISCORD_SNOWFLAKE.generate(None).to_string();
    let created_at = Utc::now().timestamp_millis() as u64;

    let max_insert_attempts = if has_explicit_username && settings.auth.tag_style == TagStyle::None
    {
        1
    } else {
        4
    };
    let base_for_retry: String = username.chars().take(27).collect();
    for attempt in 0..max_insert_attempts {
        let insert_res = sqlx::query(
            r#"
            INSERT INTO users
                (id, created_at, bot, public_flags, username, email, verified, password_hash, global_name, discriminator)
            VALUES (?, ?, FALSE, ?, ?, ?, TRUE, ?, ?, ?)
            "#,
        )
        .bind(&user_id)
        .bind(created_at)
        .bind(public_flags)
        .bind(&username)
        .bind(&email_to_store)
        .bind(&password_hash)
        .bind(&global_name)
        .bind(&discriminator)
        .execute(&mut *tx)
        .await;

        match insert_res {
            Ok(_) => break,
            Err(err) => {
                if let sqlx::Error::Database(db_err) = &err
                    && db_err.is_unique_violation()
                {
                    let msg = db_err.message();
                    if msg.contains("'email'") || msg.contains(".email'") {
                        return Err(AppError::validation(
                            "email",
                            ValidationCode::EmailAlreadyInUse,
                            "Email is already in use.",
                        ));
                    }
                    if attempt + 1 < max_insert_attempts {
                        if settings.auth.tag_style == TagStyle::Random
                            && let Some(next_disc) =
                                allocate_random_discriminator(&mut tx, &username).await?
                        {
                            discriminator = next_disc;
                            continue;
                        }
                        if !has_explicit_username {
                            let suffix = &Uuid::new_v4().simple().to_string()[..4];
                            username = format!("{base_for_retry}_{suffix}");
                            continue;
                        }
                    }
                    return Err(AppError::validation(
                        "username",
                        if settings.auth.tag_style == TagStyle::Random {
                            ValidationCode::TooManyUsersWithUsername
                        } else {
                            ValidationCode::UsernameAlreadyTaken
                        },
                        if settings.auth.tag_style == TagStyle::Random {
                            "Too many users have this username. Please try another."
                        } else {
                            "This username is already taken."
                        },
                    ));
                }
                return Err(err.into());
            }
        }
    }

    sqlx::query("INSERT INTO user_settings (id, theme) VALUES (?, ?)")
        .bind(&user_id)
        .bind(theme)
        .execute(&mut *tx)
        .await?;

    sqlx::query("INSERT INTO user_profiles (id) VALUES (?)")
        .bind(&user_id)
        .execute(&mut *tx)
        .await?;

    let signed = token::sign(&user_id, &state.config.auth_secret).map_err(AppError::internal)?;

    sqlx::query("INSERT INTO user_sessions (id, user_id, created_at) VALUES (?, ?, ?)")
        .bind(&signed.session_id)
        .bind(&user_id)
        .bind(signed.created_at)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;

    if let Some(code) = payload
        .invite_code
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())
    {
        let _ = crate::services::invite_service::accept_invite(state, code, &user_id).await;
    }

    Ok(LoginResponse {
        token: signed.token,
        user_id: user_id.clone(),
        user: PartialUser {
            id: user_id,
            username,
            discriminator,
            global_name,
            avatar: None,
            avatar_color: None,
            bot: false,
            flags: public_flags,
        },
    })
}

pub(crate) async fn verify_sudo_password(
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

    let valid = verify_password_against_hash(raw_pw.to_string(), pw_hash).await?;
    if !valid {
        return Err(AppError::validation(
            "password",
            ValidationCode::InvalidPassword,
            "Invalid password.",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_username_rules() {
        assert!(validate_username("alice_01").is_ok());
        assert!(validate_username("").is_err());
        assert!(validate_username(&"a".repeat(MAX_USERNAME_LENGTH + 1)).is_err());
        assert!(validate_username("bad-name").is_err());
        assert!(validate_username("everyone").is_err());
        assert!(validate_username("HERE").is_err());
        assert!(validate_username("my_fluxer_bot").is_err());
        assert!(validate_username("system message").is_err());
    }

    #[test]
    fn validate_password_rules() {
        assert!(validate_password("12345678").is_ok());
        assert!(validate_password("").is_err());
        assert!(validate_password("1234567").is_err());
        assert!(validate_password(&"a".repeat(MAX_PASSWORD_LENGTH + 1)).is_err());
    }

    #[test]
    fn parse_login_identifier_respects_mode_and_tag() {
        assert_eq!(
            parse_login_identifier("alice#0000", LoginMode::Username),
            ("alice".to_string(), Some("0000".to_string()))
        );
        assert_eq!(
            parse_login_identifier("alice#7", LoginMode::Username),
            ("alice".to_string(), Some("0007".to_string()))
        );
        assert_eq!(
            parse_login_identifier("alice@inst.local", LoginMode::Username),
            ("alice".to_string(), None)
        );
        assert_eq!(
            parse_login_identifier("alice@example.com", LoginMode::Email),
            ("alice@example.com".to_string(), None)
        );
    }

    #[test]
    fn suggest_username_sanitizes_input() {
        assert_eq!(suggest_username_from_display("Jean Dupont!"), "jean_dupont");
        assert!(suggest_username_from_display("!!!").starts_with("user_"));
    }
}
