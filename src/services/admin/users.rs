use argon2::{Argon2, PasswordHasher};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::Utc;
use sqlx::{FromRow, MySql, QueryBuilder, mysql::MySqlPool};
use uuid::Uuid;

use crate::constants::flags::{PremiumFlags, UserFlags};
use crate::constants::limits::SESSION_TTL_MS;
use crate::constants::user::DEFAULT_DISCRIMINATOR;
use crate::error::{AppError, ValidationCode};
use crate::services::auth_service;
use crate::settings::{LoginMode, SettingsStore, TagStyle};
use crate::utils::snowflake::DISCORD_SNOWFLAKE;
use crate::utils::validation::is_valid_email;

use super::escape_like;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UserFilter {
    #[default]
    All,
    Staff,
    Bots,
    Spammer,
    Premium,
    ActiveSessions,
}

impl UserFilter {
    pub const fn next(self) -> Self {
        match self {
            Self::All => Self::Staff,
            Self::Staff => Self::Bots,
            Self::Bots => Self::Spammer,
            Self::Spammer => Self::Premium,
            Self::Premium => Self::ActiveSessions,
            Self::ActiveSessions => Self::All,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Staff => "Staff",
            Self::Bots => "Bots",
            Self::Spammer => "Spammer",
            Self::Premium => "Premium",
            Self::ActiveSessions => "Active Sessions",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UserSort {
    #[default]
    Newest,
    Username,
    Guilds,
    Sessions,
}

impl UserSort {
    pub const fn next(self) -> Self {
        match self {
            Self::Newest => Self::Username,
            Self::Username => Self::Guilds,
            Self::Guilds => Self::Sessions,
            Self::Sessions => Self::Newest,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Newest => "Newest",
            Self::Username => "Username",
            Self::Guilds => "Guilds",
            Self::Sessions => "Sessions",
        }
    }
}

#[derive(Debug, Clone, FromRow)]
pub struct AdminUserItem {
    pub id: String,
    pub username: String,
    pub email: Option<String>,
    pub verified: bool,
    pub global_name: Option<String>,
    pub discriminator: String,
    pub bot: bool,
    pub public_flags: u32,
    pub premium_flags: u32,
    pub premium_since: Option<u64>,
    pub created_at: u64,
    pub session_count: i64,
    pub guild_count: i64,
}

impl AdminUserItem {
    pub fn flags(&self) -> UserFlags {
        UserFlags::from_bits_truncate(self.public_flags)
    }

    pub fn premium_flags(&self) -> PremiumFlags {
        PremiumFlags::from_bits_truncate(self.premium_flags)
    }

    pub fn has_premium_override(&self) -> bool {
        let pf = self.premium_flags();
        pf.contains(PremiumFlags::ENABLED_OVERRIDE) && !pf.contains(PremiumFlags::PERKS_DISABLED)
    }

    pub fn is_staff(&self) -> bool {
        self.flags().contains(UserFlags::STAFF)
    }

    pub fn premium_summary(&self, premium_everyone: bool) -> String {
        let pf = self.premium_flags();
        if pf.contains(PremiumFlags::PERKS_DISABLED) {
            return "Disabled (PERKS_DISABLED)".to_string();
        }
        if self.bot {
            return "Bot (perks unlocked)".to_string();
        }
        let mut details = Vec::new();
        if pf.contains(PremiumFlags::ENABLED_OVERRIDE) {
            details.push("override");
        }
        if pf.contains(PremiumFlags::DISCRIMINATOR) {
            details.push("custom-tag");
        }
        if pf.contains(PremiumFlags::BADGE_MASKED) {
            details.push("badge-hidden");
        } else if pf.contains(PremiumFlags::BADGE_TIMESTAMP_HIDDEN) {
            details.push("since-hidden");
        }
        if premium_everyone {
            if details.is_empty() {
                "Global (everyone)".to_string()
            } else {
                format!("Global (everyone; {})", details.join(", "))
            }
        } else if pf.contains(PremiumFlags::ENABLED_OVERRIDE) {
            format!("Targeted ({})", details.join(", "))
        } else if details.is_empty() {
            "Standard".to_string()
        } else {
            format!("Standard ({})", details.join(", "))
        }
    }

    pub fn flag_summary(&self) -> String {
        let flags = self.flags();
        let mut names = Vec::new();
        if flags.contains(UserFlags::STAFF) {
            names.push("STAFF");
        }
        if flags.contains(UserFlags::PARTNER) {
            names.push("PARTNER");
        }
        if flags.contains(UserFlags::BUG_HUNTER) {
            names.push("BUG_HUNTER");
        }
        if flags.contains(UserFlags::FRIENDLY_BOT) {
            names.push("FRIENDLY_BOT");
        }
        if flags.contains(UserFlags::FRIENDLY_BOT_MANUAL_APPROVAL) {
            names.push("BOT_APPROVAL");
        }
        if flags.contains(UserFlags::SPAMMER) {
            names.push("SPAMMER");
        }
        if flags.contains(UserFlags::PROFILE_HIDDEN) {
            names.push("PROFILE_HIDDEN");
        }
        if names.is_empty() {
            "none".to_string()
        } else {
            names.join(", ")
        }
    }
}

#[derive(Debug, Clone)]
pub struct UserListPage {
    pub items: Vec<AdminUserItem>,
    pub total: u64,
}

#[derive(Debug, Clone, FromRow)]
struct UserExtraProfileRow {
    avatar: Option<String>,
    banner: Option<String>,
    password_hash: Option<String>,
    bio: Option<String>,
    pronouns: Option<String>,
}

#[derive(Debug, Clone, FromRow)]
pub struct UserSessionPreview {
    pub id: String,
    pub created_at: u64,
    pub last_used_at: Option<u64>,
    pub os: Option<String>,
    pub platform: Option<String>,
}

#[derive(Debug, Clone, FromRow)]
struct UserGuildPreviewRow {
    guild_id: String,
    guild_name: String,
    owner_id: String,
    nick: Option<String>,
    joined_at: u64,
}

#[derive(Debug, Clone)]
pub struct UserGuildPreview {
    pub guild_id: String,
    pub guild_name: String,
    pub nick: Option<String>,
    pub is_owner: bool,
    pub joined_at: u64,
}

#[derive(Debug, Clone, FromRow)]
pub struct AdminApplicationPreview {
    pub id: String,
    pub name: String,
    pub owner_id: String,
    pub owner_username: String,
    pub bot_user_id: Option<String>,
    pub bot_username: Option<String>,
    pub bot_discriminator: Option<String>,
    pub bot_public: bool,
    pub bot_require_code_grant: bool,
    pub guild_count: i64,
    pub created_at: u64,
}

#[derive(Debug, Clone)]
pub struct UserSnapshot {
    pub user_id: String,
    pub bio: Option<String>,
    pub pronouns: Option<String>,
    pub avatar: Option<String>,
    pub banner: Option<String>,
    pub has_password: bool,
    pub sessions: Vec<UserSessionPreview>,
    pub guilds: Vec<UserGuildPreview>,
    pub owned_applications: Vec<AdminApplicationPreview>,
    pub bot_application: Option<AdminApplicationPreview>,
}

fn push_user_filters<'a>(
    qb: &mut QueryBuilder<'a, MySql>,
    pattern: &'a Option<String>,
    exact: &'a Option<String>,
    filter: UserFilter,
    cutoff: u64,
) {
    qb.push(" WHERE u.deleted = FALSE");

    match filter {
        UserFilter::All => {}
        UserFilter::Staff => {
            qb.push(" AND (u.public_flags & ");
            qb.push_bind(UserFlags::STAFF.bits());
            qb.push(") != 0");
        }
        UserFilter::Bots => {
            qb.push(" AND u.bot = TRUE");
        }
        UserFilter::Spammer => {
            qb.push(" AND (u.public_flags & ");
            qb.push_bind(UserFlags::SPAMMER.bits());
            qb.push(") != 0");
        }
        UserFilter::Premium => {
            qb.push(" AND (u.premium_flags & ");
            qb.push_bind(PremiumFlags::ENABLED_OVERRIDE.bits());
            qb.push(") != 0 AND (u.premium_flags & ");
            qb.push_bind(PremiumFlags::PERKS_DISABLED.bits());
            qb.push(") = 0");
        }
        UserFilter::ActiveSessions => {
            qb.push(
                " AND EXISTS (SELECT 1 FROM user_sessions us WHERE us.user_id = u.id AND (u.bot = TRUE OR COALESCE(us.last_used_at, us.created_at) >= ",
            );
            qb.push_bind(cutoff);
            qb.push("))");
        }
    }

    if let (Some(pat), Some(raw)) = (pattern, exact) {
        qb.push(" AND (LOWER(u.username) LIKE ");
        qb.push_bind(pat);
        qb.push(" ESCAPE '!' OR u.discriminator LIKE ");
        qb.push_bind(pat);
        qb.push(" ESCAPE '!' OR LOWER(COALESCE(u.global_name, '')) LIKE ");
        qb.push_bind(pat);
        qb.push(" ESCAPE '!' OR LOWER(COALESCE(u.email, '')) LIKE ");
        qb.push_bind(pat);
        qb.push(" ESCAPE '!' OR u.id = ");
        qb.push_bind(raw);
        qb.push(")");
    }
}

pub async fn list_users_page(
    db: &MySqlPool,
    search: Option<&str>,
    filter: UserFilter,
    sort: UserSort,
    limit: u32,
    offset: u32,
) -> Result<UserListPage, AppError> {
    let limit = limit.clamp(1, 200);
    let cutoff = (Utc::now().timestamp_millis().max(0) as u64).saturating_sub(SESSION_TTL_MS);

    let (pattern, exact) = match search.map(str::trim).filter(|s| !s.is_empty()) {
        Some(trimmed) => (
            Some(format!("%{}%", escape_like(&trimmed.to_lowercase()))),
            Some(trimmed.to_string()),
        ),
        None => (None, None),
    };

    let mut count_qb = QueryBuilder::<MySql>::new("SELECT COUNT(*) FROM users u");
    push_user_filters(&mut count_qb, &pattern, &exact, filter, cutoff);
    let total_raw: i64 = count_qb.build_query_scalar().fetch_one(db).await?;
    let total = total_raw.max(0) as u64;

    if total == 0 || u64::from(offset) >= total {
        return Ok(UserListPage {
            items: Vec::new(),
            total,
        });
    }

    let mut qb = QueryBuilder::<MySql>::new(
        r#"
        SELECT
            u.id, u.username, u.email, u.verified, u.global_name, u.discriminator,
            u.bot, u.public_flags, u.premium_flags, u.premium_since, u.created_at,
            (SELECT COUNT(*) FROM user_sessions us WHERE us.user_id = u.id AND (u.bot = TRUE OR COALESCE(us.last_used_at, us.created_at) >= 
        "#,
    );
    qb.push_bind(cutoff);
    qb.push(
        r#")) AS session_count,
            (SELECT COUNT(*) FROM guild_members gm WHERE gm.user_id = u.id) AS guild_count
        FROM users u
        "#,
    );
    push_user_filters(&mut qb, &pattern, &exact, filter, cutoff);

    match sort {
        UserSort::Newest => qb.push(" ORDER BY u.created_at DESC, u.id DESC"),
        UserSort::Username => qb.push(" ORDER BY LOWER(u.username) ASC, u.id ASC"),
        UserSort::Guilds => qb.push(" ORDER BY guild_count DESC, u.created_at DESC"),
        UserSort::Sessions => qb.push(" ORDER BY session_count DESC, u.created_at DESC"),
    };

    qb.push(" LIMIT ");
    qb.push_bind(limit);
    qb.push(" OFFSET ");
    qb.push_bind(offset);

    let items = qb.build_query_as::<AdminUserItem>().fetch_all(db).await?;
    Ok(UserListPage { items, total })
}

pub async fn fetch_user_snapshot(db: &MySqlPool, user_id: &str) -> Result<UserSnapshot, AppError> {
    let extra = sqlx::query_as::<_, UserExtraProfileRow>(
        r#"
        SELECT u.avatar, u.banner, u.password_hash, up.bio, up.pronouns
        FROM users u
        LEFT JOIN user_profiles up ON up.id = u.id
        WHERE u.id = ? AND u.deleted = FALSE
        LIMIT 1
        "#,
    )
    .bind(user_id)
    .fetch_optional(db)
    .await?
    .ok_or_else(AppError::unknown_user)?;

    let cutoff = (Utc::now().timestamp_millis().max(0) as u64).saturating_sub(SESSION_TTL_MS);
    let sessions = sqlx::query_as::<_, UserSessionPreview>(
        r#"
        SELECT us.id, us.created_at, us.last_used_at, us.os, us.platform
        FROM user_sessions us
        INNER JOIN users u ON u.id = us.user_id
        WHERE us.user_id = ? AND (u.bot = TRUE OR COALESCE(us.last_used_at, us.created_at) >= ?)
        ORDER BY COALESCE(us.last_used_at, us.created_at) DESC
        LIMIT 50
        "#,
    )
    .bind(user_id)
    .bind(cutoff)
    .fetch_all(db)
    .await?;

    let guild_rows = sqlx::query_as::<_, UserGuildPreviewRow>(
        r#"
        SELECT gm.guild_id, g.name AS guild_name, g.owner_id, gm.nick, gm.joined_at
        FROM guild_members gm
        INNER JOIN guilds g ON g.id = gm.guild_id
        WHERE gm.user_id = ?
        ORDER BY (CASE WHEN g.owner_id = gm.user_id THEN 0 ELSE 1 END) ASC, gm.joined_at ASC
        LIMIT 50
        "#,
    )
    .bind(user_id)
    .fetch_all(db)
    .await?;

    let guilds = guild_rows
        .into_iter()
        .map(|r| UserGuildPreview {
            guild_id: r.guild_id,
            guild_name: r.guild_name,
            nick: r.nick,
            is_owner: r.owner_id == user_id,
            joined_at: r.joined_at,
        })
        .collect();

    let owned_applications = sqlx::query_as::<_, AdminApplicationPreview>(
        r#"
        SELECT
            a.id, a.name, a.owner_id,
            COALESCE(uo.username, a.owner_id) AS owner_username,
            a.bot_user_id,
            ub.username AS bot_username,
            ub.discriminator AS bot_discriminator,
            a.bot_public, a.bot_require_code_grant,
            (SELECT COUNT(*) FROM guild_members gm WHERE gm.user_id = a.bot_user_id) AS guild_count,
            a.created_at
        FROM applications a
        LEFT JOIN users uo ON uo.id = a.owner_id
        LEFT JOIN users ub ON ub.id = a.bot_user_id AND ub.deleted = FALSE
        WHERE a.owner_id = ?
        ORDER BY a.id_num ASC
        LIMIT 50
        "#,
    )
    .bind(user_id)
    .fetch_all(db)
    .await?;

    let bot_application = sqlx::query_as::<_, AdminApplicationPreview>(
        r#"
        SELECT
            a.id, a.name, a.owner_id,
            COALESCE(uo.username, a.owner_id) AS owner_username,
            a.bot_user_id,
            ub.username AS bot_username,
            ub.discriminator AS bot_discriminator,
            a.bot_public, a.bot_require_code_grant,
            (SELECT COUNT(*) FROM guild_members gm WHERE gm.user_id = a.bot_user_id) AS guild_count,
            a.created_at
        FROM applications a
        LEFT JOIN users uo ON uo.id = a.owner_id
        LEFT JOIN users ub ON ub.id = a.bot_user_id AND ub.deleted = FALSE
        WHERE a.bot_user_id = ? OR a.id = ?
        LIMIT 1
        "#,
    )
    .bind(user_id)
    .bind(user_id)
    .fetch_optional(db)
    .await?;

    Ok(UserSnapshot {
        user_id: user_id.to_string(),
        bio: extra.bio,
        pronouns: extra.pronouns,
        avatar: extra.avatar,
        banner: extra.banner,
        has_password: extra.password_hash.is_some(),
        sessions,
        guilds,
        owned_applications,
        bot_application,
    })
}

pub fn generate_temp_password() -> String {
    let raw = Uuid::new_v4();
    URL_SAFE_NO_PAD.encode(&raw.as_bytes()[..12])
}

async fn hash_password_blocking(password: String) -> Result<String, AppError> {
    tokio::task::spawn_blocking(move || {
        Argon2::default()
            .hash_password(password.as_bytes())
            .map(|h| h.to_string())
            .map_err(|err| format!("Password hashing failed: {err}"))
    })
    .await
    .map_err(|err| AppError::internal(format!("Password hashing task failed: {err}")))?
    .map_err(AppError::internal)
}

pub async fn create_user(
    db: &MySqlPool,
    store: &SettingsStore,
    raw_username: &str,
    raw_email: Option<&str>,
    raw_password: Option<&str>,
    is_bot: bool,
    is_staff: bool,
) -> Result<(String, Option<String>), AppError> {
    let username = raw_username.trim();
    auth_service::validate_username(username)?;

    let settings = store.get();
    let email_opt = raw_email.map(str::trim).filter(|s| !s.is_empty());
    let email_to_store = match email_opt {
        Some(email) => {
            if !is_valid_email(email) {
                return Err(AppError::validation(
                    "email",
                    ValidationCode::InvalidEmailFormat,
                    "Invalid email address format.",
                ));
            }
            Some(email.to_ascii_lowercase())
        }
        None if !is_bot && settings.auth.login_mode == LoginMode::Email => {
            return Err(AppError::validation(
                "email",
                ValidationCode::EmailIsRequired,
                "Email is required when login_mode is 'email'.",
            ));
        }
        None => None,
    };

    let (plain_password, password_hash) = if is_bot {
        (None, None)
    } else {
        let pw = match raw_password.map(str::trim).filter(|s| !s.is_empty()) {
            Some(p) => {
                auth_service::validate_password(p)?;
                p.to_string()
            }
            None => generate_temp_password(),
        };
        let hash = hash_password_blocking(pw.clone()).await?;
        (Some(pw), Some(hash))
    };

    let public_flags = if is_staff && !is_bot {
        UserFlags::STAFF.bits()
    } else {
        0
    };
    let user_id = DISCORD_SNOWFLAKE.generate(None).to_string();
    let created_at = Utc::now().timestamp_millis().max(0) as u64;

    let mut tx = db.begin().await?;
    let mut discriminator = match settings.auth.tag_style {
        TagStyle::None => DEFAULT_DISCRIMINATOR.to_string(),
        TagStyle::Random => auth_service::allocate_random_discriminator(&mut tx, username)
            .await?
            .ok_or_else(|| {
                AppError::validation(
                    "username",
                    ValidationCode::TooManyUsersWithUsername,
                    "Too many users have this username.",
                )
            })?,
    };

    let max_attempts = if settings.auth.tag_style == TagStyle::Random {
        4
    } else {
        1
    };
    for attempt in 0..max_attempts {
        let insert_res = sqlx::query(
            r#"
            INSERT INTO users
                (id, created_at, bot, public_flags, username, email, verified, password_hash, discriminator)
            VALUES (?, ?, ?, ?, ?, ?, TRUE, ?, ?)
            "#,
        )
        .bind(&user_id)
        .bind(created_at)
        .bind(is_bot)
        .bind(public_flags)
        .bind(username)
        .bind(&email_to_store)
        .bind(&password_hash)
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
                    if settings.auth.tag_style == TagStyle::Random
                        && attempt + 1 < max_attempts
                        && let Some(next_disc) =
                            auth_service::allocate_random_discriminator(&mut tx, username).await?
                    {
                        discriminator = next_disc;
                        continue;
                    }
                    return Err(AppError::validation(
                        "username",
                        if settings.auth.tag_style == TagStyle::Random {
                            ValidationCode::TooManyUsersWithUsername
                        } else {
                            ValidationCode::UsernameAlreadyTaken
                        },
                        if settings.auth.tag_style == TagStyle::Random {
                            "Too many users have this username."
                        } else {
                            "This username is already taken."
                        },
                    ));
                }
                return Err(err.into());
            }
        }
    }

    sqlx::query("INSERT INTO user_settings (id) VALUES (?)")
        .bind(&user_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO user_profiles (id) VALUES (?)")
        .bind(&user_id)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;
    Ok((username.to_string(), plain_password))
}

pub async fn default_bot_owner_hint(db: &MySqlPool) -> Option<String> {
    let staff: Option<String> = sqlx::query_scalar(
        "SELECT username FROM users WHERE bot = FALSE AND deleted = FALSE AND (public_flags & ?) != 0 ORDER BY created_at ASC LIMIT 1",
    )
    .bind(UserFlags::STAFF.bits())
    .fetch_optional(db)
    .await
    .ok()
    .flatten();
    if staff.is_some() {
        return staff;
    }
    sqlx::query_scalar(
        "SELECT username FROM users WHERE bot = FALSE AND deleted = FALSE ORDER BY created_at ASC LIMIT 1",
    )
    .fetch_optional(db)
    .await
    .ok()
    .flatten()
}

pub async fn create_bot_application(
    db: &MySqlPool,
    auth_secret: &str,
    raw_username: &str,
    raw_owner: Option<&str>,
) -> Result<(String, String, Option<String>), AppError> {
    let username = raw_username.trim();
    auth_service::validate_username(username)?;

    let owner_query = raw_owner.map(str::trim).filter(|s| !s.is_empty());
    let mut tx = db.begin().await?;

    let owner: Option<(String, String)> = match owner_query {
        Some(q) => {
            let row: Option<(String, String, bool)> = sqlx::query_as(
                "SELECT id, username, bot FROM users WHERE (id = ? OR LOWER(username) = LOWER(?)) AND deleted = FALSE LIMIT 1 FOR UPDATE",
            )
            .bind(q)
            .bind(q)
            .fetch_optional(&mut *tx)
            .await?;
            let Some((oid, ouname, is_bot)) = row else {
                return Err(AppError::validation(
                    "owner",
                    ValidationCode::InvalidFormat,
                    "Owner user not found.",
                ));
            };
            if is_bot {
                return Err(AppError::validation(
                    "owner",
                    ValidationCode::InvalidFormat,
                    "Bot accounts cannot own applications.",
                ));
            }
            Some((oid, ouname))
        }
        None => sqlx::query_as(
            "SELECT id, username FROM users WHERE bot = FALSE AND deleted = FALSE ORDER BY (CASE WHEN (public_flags & ?) != 0 THEN 0 ELSE 1 END) ASC, created_at ASC LIMIT 1 FOR UPDATE",
        )
        .bind(UserFlags::STAFF.bits())
        .fetch_optional(&mut *tx)
        .await?,
    };

    let bot_id = DISCORD_SNOWFLAKE.generate(None).to_string();
    let created_at = Utc::now().timestamp_millis().max(0) as u64;
    let mut discriminator = auth_service::allocate_random_discriminator(&mut tx, username)
        .await?
        .ok_or_else(|| {
            AppError::validation(
                "username",
                ValidationCode::TooManyUsersWithUsername,
                "Too many users have this username.",
            )
        })?;

    for attempt in 0..4 {
        let res = sqlx::query(
            r#"
            INSERT INTO users
                (id, created_at, bot, deleted, public_flags, username, email, verified, password_hash, discriminator)
            VALUES (?, ?, TRUE, FALSE, 0, ?, NULL, TRUE, NULL, ?)
            "#,
        )
        .bind(&bot_id)
        .bind(created_at)
        .bind(username)
        .bind(&discriminator)
        .execute(&mut *tx)
        .await;

        match res {
            Ok(_) => break,
            Err(sqlx::Error::Database(db_err))
                if db_err.is_unique_violation() && attempt + 1 < 4 =>
            {
                discriminator = auth_service::allocate_random_discriminator(&mut tx, username)
                    .await?
                    .ok_or_else(|| {
                        AppError::validation(
                            "username",
                            ValidationCode::TooManyUsersWithUsername,
                            "Too many users have this username.",
                        )
                    })?;
            }
            Err(err) => return Err(err.into()),
        }
    }

    sqlx::query("INSERT INTO user_settings (id) VALUES (?)")
        .bind(&bot_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO user_profiles (id) VALUES (?)")
        .bind(&bot_id)
        .execute(&mut *tx)
        .await?;

    let owner_username = if let Some((owner_id, owner_uname)) = owner {
        sqlx::query(
            r#"
            INSERT INTO applications (
                id, owner_id, name, redirect_uris_json, bot_public, bot_require_code_grant,
                bot_user_id, client_secret_hash, created_at
            ) VALUES (?, ?, ?, NULL, TRUE, FALSE, ?, NULL, ?)
            "#,
        )
        .bind(&bot_id)
        .bind(&owner_id)
        .bind(username)
        .bind(&bot_id)
        .bind(created_at)
        .execute(&mut *tx)
        .await?;
        Some(owner_uname)
    } else {
        None
    };

    let signed = crate::utils::token::sign(&bot_id, auth_secret).map_err(AppError::internal)?;
    sqlx::query(
        "INSERT INTO user_sessions (id, user_id, created_at, os, platform) VALUES (?, ?, ?, 'bot', 'application')",
    )
    .bind(&signed.session_id)
    .bind(&bot_id)
    .bind(signed.created_at)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok((
        format!("{username}#{discriminator}"),
        signed.token,
        owner_username,
    ))
}

pub async fn reset_bot_token(
    db: &MySqlPool,
    auth_secret: &str,
    bot_user_id: &str,
) -> Result<String, AppError> {
    let mut tx = db.begin().await?;
    let row: Option<(bool, bool)> =
        sqlx::query_as("SELECT bot, deleted FROM users WHERE id = ? LIMIT 1 FOR UPDATE")
            .bind(bot_user_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some((is_bot, is_deleted)) = row else {
        return Err(AppError::unknown_user());
    };
    if is_deleted {
        return Err(AppError::unknown_user());
    }
    if !is_bot {
        return Err(AppError::validation(
            "user_id",
            ValidationCode::InvalidFormat,
            "Selected user is not a bot account.",
        ));
    }

    sqlx::query("DELETE FROM user_sessions WHERE user_id = ?")
        .bind(bot_user_id)
        .execute(&mut *tx)
        .await?;

    let signed = crate::utils::token::sign(bot_user_id, auth_secret).map_err(AppError::internal)?;
    sqlx::query(
        "INSERT INTO user_sessions (id, user_id, created_at, os, platform) VALUES (?, ?, ?, 'bot', 'application')",
    )
    .bind(&signed.session_id)
    .bind(bot_user_id)
    .bind(signed.created_at)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(signed.token)
}

pub async fn toggle_bot_public(db: &MySqlPool, app_id: &str) -> Result<bool, AppError> {
    let mut tx = db.begin().await?;
    let current: Option<bool> =
        sqlx::query_scalar("SELECT bot_public FROM applications WHERE id = ? LIMIT 1 FOR UPDATE")
            .bind(app_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some(bot_public) = current else {
        return Err(AppError::unknown_application());
    };
    let next = !bot_public;
    sqlx::query("UPDATE applications SET bot_public = ? WHERE id = ?")
        .bind(next)
        .bind(app_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(next)
}

pub async fn delete_application(
    db: &MySqlPool,
    media_dir: &str,
    app_id: &str,
) -> Result<Vec<crate::services::member_service::DeletedUserTarget>, AppError> {
    let mut tx = db.begin().await?;
    let bot_user_id: Option<Option<String>> =
        sqlx::query_scalar("SELECT bot_user_id FROM applications WHERE id = ? FOR UPDATE")
            .bind(app_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some(bot_opt) = bot_user_id else {
        return Err(AppError::unknown_application());
    };

    sqlx::query("DELETE FROM applications WHERE id = ?")
        .bind(app_id)
        .execute(&mut *tx)
        .await?;

    let targets = if let Some(bot_id) = bot_opt {
        let bot_state: Option<(bool,)> =
            sqlx::query_as("SELECT deleted FROM users WHERE id = ? LIMIT 1")
                .bind(&bot_id)
                .fetch_optional(&mut *tx)
                .await?;
        if bot_state.is_some_and(|(deleted,)| !deleted) {
            crate::services::member_service::soft_delete_user_tx(&mut tx, &bot_id).await?
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };

    tx.commit().await?;

    for target in &targets {
        let guild_ids: Vec<String> = target
            .guild_removals
            .iter()
            .map(|(gid, _)| gid.clone())
            .collect();
        crate::services::media_service::delete_user_media_dir(
            media_dir,
            &target.user_id,
            guild_ids,
        )
        .await;
    }

    Ok(targets)
}

pub async fn reset_user_password(
    db: &MySqlPool,
    user_id: &str,
    raw_password: Option<&str>,
) -> Result<String, AppError> {
    let pw = match raw_password.map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => {
            auth_service::validate_password(p)?;
            p.to_string()
        }
        None => generate_temp_password(),
    };
    let hash = hash_password_blocking(pw.clone()).await?;

    let mut tx = db.begin().await?;
    let row: Option<(bool,)> =
        sqlx::query_as("SELECT bot FROM users WHERE id = ? AND deleted = FALSE LIMIT 1 FOR UPDATE")
            .bind(user_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some((is_bot,)) = row else {
        return Err(AppError::unknown_user());
    };
    if is_bot {
        return Err(AppError::validation(
            "password",
            ValidationCode::InvalidFormat,
            "Cannot set a login password on a bot account.",
        ));
    }

    sqlx::query("UPDATE users SET password_hash = ? WHERE id = ?")
        .bind(&hash)
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM user_sessions WHERE user_id = ?")
        .bind(user_id)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;
    Ok(pw)
}

pub async fn update_user_premium_override(
    db: &MySqlPool,
    user_id: &str,
    enabled: Option<bool>,
) -> Result<bool, AppError> {
    let mut tx = db.begin().await?;
    let row: Option<(bool, u32, Option<u64>)> = sqlx::query_as(
        "SELECT bot, premium_flags, premium_since FROM users WHERE id = ? AND deleted = FALSE LIMIT 1 FOR UPDATE",
    )
    .bind(user_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((is_bot, raw_flags, existing_since)) = row else {
        return Err(AppError::unknown_user());
    };
    if is_bot {
        return Err(AppError::validation(
            "premium_flags",
            ValidationCode::InvalidFormat,
            "Bot accounts already unlock perks without user premium overrides.",
        ));
    }

    let mut flags = PremiumFlags::from_bits_truncate(raw_flags);
    let currently_enabled = flags.contains(PremiumFlags::ENABLED_OVERRIDE)
        && !flags.contains(PremiumFlags::PERKS_DISABLED);
    let next = enabled.unwrap_or(!currently_enabled);

    let now_ms = Utc::now().timestamp_millis().max(0) as u64;
    let next_since = if next {
        flags.insert(PremiumFlags::ENABLED_OVERRIDE);
        flags.remove(PremiumFlags::PERKS_DISABLED);
        Some(existing_since.unwrap_or(now_ms))
    } else {
        flags.remove(PremiumFlags::ENABLED_OVERRIDE);
        existing_since
    };

    sqlx::query("UPDATE users SET premium_flags = ?, premium_since = ? WHERE id = ?")
        .bind(flags.bits())
        .bind(next_since)
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(next)
}

pub async fn toggle_user_verified(db: &MySqlPool, user_id: &str) -> Result<bool, AppError> {
    let mut tx = db.begin().await?;
    let row: Option<(bool,)> = sqlx::query_as(
        "SELECT verified FROM users WHERE id = ? AND deleted = FALSE LIMIT 1 FOR UPDATE",
    )
    .bind(user_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((verified,)) = row else {
        return Err(AppError::unknown_user());
    };
    let next = !verified;
    sqlx::query("UPDATE users SET verified = ? WHERE id = ?")
        .bind(next)
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(next)
}

pub async fn clear_user_profile(
    db: &MySqlPool,
    media_dir: &str,
    user_id: &str,
) -> Result<(), AppError> {
    let mut tx = db.begin().await?;
    let exists: Option<(String,)> =
        sqlx::query_as("SELECT id FROM users WHERE id = ? AND deleted = FALSE LIMIT 1 FOR UPDATE")
            .bind(user_id)
            .fetch_optional(&mut *tx)
            .await?;
    if exists.is_none() {
        return Err(AppError::unknown_user());
    }

    let guild_ids: Vec<String> =
        sqlx::query_scalar("SELECT guild_id FROM guild_members WHERE user_id = ?")
            .bind(user_id)
            .fetch_all(&mut *tx)
            .await?;

    sqlx::query(
        "UPDATE users SET global_name = NULL, avatar = NULL, avatar_color = NULL, banner = NULL, banner_color = NULL WHERE id = ?",
    )
    .bind(user_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE user_profiles SET bio = NULL, pronouns = NULL WHERE id = ?")
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE guild_members SET avatar = NULL, banner = NULL, accent_color = NULL WHERE user_id = ?")
        .bind(user_id)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;
    crate::services::media_service::delete_user_media_dir(media_dir, user_id, guild_ids).await;
    Ok(())
}

pub async fn update_user_flags(
    db: &MySqlPool,
    user_id: &str,
    flags: UserFlags,
) -> Result<UserFlags, AppError> {
    let mut tx = db.begin().await?;

    let exists: Option<(String,)> =
        sqlx::query_as("SELECT id FROM users WHERE id = ? AND deleted = FALSE LIMIT 1 FOR UPDATE")
            .bind(user_id)
            .fetch_optional(&mut *tx)
            .await?;
    if exists.is_none() {
        return Err(AppError::unknown_user());
    }

    let sanitized = UserFlags::from_bits_truncate(flags.bits());
    sqlx::query("UPDATE users SET public_flags = ? WHERE id = ?")
        .bind(sanitized.bits())
        .bind(user_id)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;
    Ok(sanitized)
}

pub async fn revoke_single_session(
    db: &MySqlPool,
    user_id: &str,
    session_id: &str,
) -> Result<bool, AppError> {
    let res = sqlx::query("DELETE FROM user_sessions WHERE id = ? AND user_id = ?")
        .bind(session_id)
        .bind(user_id)
        .execute(db)
        .await?;
    Ok(res.rows_affected() > 0)
}

pub async fn revoke_user_sessions(db: &MySqlPool, user_id: &str) -> Result<u64, AppError> {
    let res = sqlx::query("DELETE FROM user_sessions WHERE user_id = ?")
        .bind(user_id)
        .execute(db)
        .await?;
    Ok(res.rows_affected())
}

pub async fn delete_user(
    db: &MySqlPool,
    media_dir: &str,
    user_id: &str,
) -> Result<Vec<crate::services::member_service::DeletedUserTarget>, AppError> {
    let mut tx = db.begin().await?;
    let targets = crate::services::member_service::soft_delete_user_tx(&mut tx, user_id).await?;
    tx.commit().await?;

    for target in &targets {
        let guild_ids: Vec<String> = target
            .guild_removals
            .iter()
            .map(|(gid, _)| gid.clone())
            .collect();
        crate::services::media_service::delete_user_media_dir(
            media_dir,
            &target.user_id,
            guild_ids,
        )
        .await;
    }

    Ok(targets)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_temp_password_passes_auth_validation() {
        for _ in 0..5 {
            let pw = generate_temp_password();
            assert_eq!(pw.len(), 16);
            assert!(auth_service::validate_password(&pw).is_ok());
        }
    }

    #[test]
    fn user_filter_and_sort_cycle_back_to_default() {
        let mut f = UserFilter::All;
        for _ in 0..6 {
            f = f.next();
        }
        assert_eq!(f, UserFilter::All);

        let mut s = UserSort::Newest;
        for _ in 0..4 {
            s = s.next();
        }
        assert_eq!(s, UserSort::Newest);
    }

    #[test]
    fn premium_summary_reflects_global_and_overrides() {
        let base = AdminUserItem {
            id: "1".into(),
            username: "alice".into(),
            email: None,
            verified: true,
            global_name: None,
            discriminator: "0001".into(),
            bot: false,
            public_flags: 0,
            premium_flags: 0,
            premium_since: None,
            created_at: 0,
            session_count: 0,
            guild_count: 0,
        };
        assert_eq!(base.premium_summary(false), "Standard");
        assert_eq!(base.premium_summary(true), "Global (everyone)");

        let mut targeted = base.clone();
        targeted.premium_flags = PremiumFlags::ENABLED_OVERRIDE.bits();
        assert!(targeted.has_premium_override());
        assert_eq!(targeted.premium_summary(false), "Targeted (override)");

        let mut disabled = base;
        disabled.premium_flags =
            (PremiumFlags::ENABLED_OVERRIDE | PremiumFlags::PERKS_DISABLED).bits();
        assert!(!disabled.has_premium_override());
        assert_eq!(disabled.premium_summary(true), "Disabled (PERKS_DISABLED)");
    }
}
