use chrono::Utc;
use sqlx::{FromRow, mysql::MySqlPool};

use crate::constants::limits::SESSION_TTL_MS;
use crate::db;
use crate::error::{AppError, ValidationCode};
use crate::services::settings_service;
use crate::settings::{
    GuildCreationPolicy, LoginMode, MAX_RUNTIME_DISCOVERY_MIN_MEMBERS, RegistrationMode,
    RuntimeSettings, SettingsStore, TagStyle,
};
use crate::utils::snowflake::validate_snowflake;
use crate::utils::validation::{is_valid_email, reject_control_chars};

#[derive(Debug, Clone, Default)]
pub struct DashboardStats {
    pub human_users: i64,
    pub bot_users: i64,
    pub guilds: i64,
    pub discoverable_guilds: i64,
    pub channels: i64,
    pub messages: i64,
    pub active_sessions: i64,
    pub pending_discovery_apps: i64,
    pub schema_version: u32,
    pub settings_version: u64,
}

#[derive(FromRow)]
struct DashboardCountsRow {
    human_users: i64,
    bot_users: i64,
    guilds: i64,
    discoverable_guilds: i64,
    channels: i64,
    messages: i64,
    active_sessions: i64,
    pending_discovery_apps: i64,
}

pub async fn fetch_dashboard_stats(
    db: &MySqlPool,
    store: &SettingsStore,
) -> Result<DashboardStats, AppError> {
    let cutoff = (Utc::now().timestamp_millis().max(0) as u64).saturating_sub(SESSION_TTL_MS);

    let counts = sqlx::query_as::<_, DashboardCountsRow>(
        r#"
        SELECT
            (SELECT COUNT(*) FROM users WHERE bot = FALSE) AS human_users,
            (SELECT COUNT(*) FROM users WHERE bot = TRUE) AS bot_users,
            (SELECT COUNT(*) FROM guilds) AS guilds,
            (SELECT COUNT(*) FROM guilds WHERE discoverable = TRUE) AS discoverable_guilds,
            (SELECT COUNT(*) FROM channels) AS channels,
            (SELECT COUNT(*) FROM messages) AS messages,
            (SELECT COUNT(*) FROM user_sessions WHERE COALESCE(last_used_at, created_at) >= ?) AS active_sessions,
            (SELECT COUNT(*) FROM discovery_applications WHERE status = 'pending') AS pending_discovery_apps
        "#,
    )
    .bind(cutoff)
    .fetch_one(db)
    .await?;

    let schema_version = db::current_schema_version(db).await?;

    Ok(DashboardStats {
        human_users: counts.human_users,
        bot_users: counts.bot_users,
        guilds: counts.guilds,
        discoverable_guilds: counts.discoverable_guilds,
        channels: counts.channels,
        messages: counts.messages,
        active_sessions: counts.active_sessions,
        pending_discovery_apps: counts.pending_discovery_apps,
        schema_version,
        settings_version: store.version(),
    })
}

pub async fn has_human_accounts(db: &MySqlPool) -> Result<bool, AppError> {
    let exists: Option<(i32,)> = sqlx::query_as("SELECT 1 FROM users WHERE bot = FALSE LIMIT 1")
        .fetch_optional(db)
        .await?;
    Ok(exists.is_some())
}

pub async fn apply_setting_value(
    store: &SettingsStore,
    db: &MySqlPool,
    key: &str,
    raw_value: Option<&str>,
) -> Result<RuntimeSettings, AppError> {
    settings_service::update_settings(store, db, |settings| {
        apply_setting_to_struct(settings, key, raw_value)
    })
    .await
}

pub async fn reset_setting_to_default(
    store: &SettingsStore,
    db: &MySqlPool,
    key: &str,
) -> Result<RuntimeSettings, AppError> {
    let default_val = RuntimeSettings::default()
        .to_kv_pairs()
        .into_iter()
        .find(|(k, _)| *k == key)
        .map(|(_, v)| v)
        .ok_or_else(|| {
            AppError::validation(key, ValidationCode::InvalidFormat, "Unknown setting key.")
        })?;

    apply_setting_value(store, db, key, default_val.as_deref()).await
}

fn parse_strict_bool(key: &str, raw: Option<&str>) -> Result<bool, AppError> {
    match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        Some("true" | "1" | "yes") => Ok(true),
        Some("false" | "0" | "no") => Ok(false),
        _ => Err(AppError::validation(
            key,
            ValidationCode::InvalidFormat,
            "Expected 'true' or 'false'.",
        )),
    }
}

fn validate_optional_url(key: &str, raw: Option<&str>) -> Result<Option<String>, AppError> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if trimmed.chars().count() > 2048 {
        return Err(AppError::validation(
            key,
            ValidationCode::UrlLengthInvalid,
            "URL must not exceed 2048 characters.",
        ));
    }
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(AppError::validation(
            key,
            ValidationCode::InvalidUrlFormat,
            "URL cannot contain spaces or control characters.",
        ));
    }
    let lower = trimmed.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return Err(AppError::validation(
            key,
            ValidationCode::InvalidUrlFormat,
            "URL must start with http:// or https://.",
        ));
    }
    Ok(Some(trimmed.to_string()))
}

fn validate_optional_hex_color(key: &str, raw: Option<&str>) -> Result<Option<String>, AppError> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let bytes = trimmed.as_bytes();
    if bytes.len() != 7 || bytes[0] != b'#' || !bytes[1..].iter().all(|b| b.is_ascii_hexdigit()) {
        return Err(AppError::validation(
            key,
            ValidationCode::InvalidFormat,
            "Color must be formatted as #rrggbb.",
        ));
    }
    Ok(Some(trimmed.to_ascii_lowercase()))
}

pub fn apply_setting_to_struct(
    settings: &mut RuntimeSettings,
    key: &str,
    raw_value: Option<&str>,
) -> Result<(), AppError> {
    match key {
        "auth.login_mode" => {
            settings.auth.login_mode = match raw_value
                .map(str::trim)
                .map(str::to_ascii_lowercase)
                .as_deref()
            {
                Some("username") => LoginMode::Username,
                Some("email") => LoginMode::Email,
                _ => {
                    return Err(AppError::validation(
                        key,
                        ValidationCode::InvalidFormat,
                        "Expected 'username' or 'email'.",
                    ));
                }
            };
        }
        "auth.tag_style" => {
            settings.auth.tag_style = match raw_value
                .map(str::trim)
                .map(str::to_ascii_lowercase)
                .as_deref()
            {
                Some("none") => TagStyle::None,
                Some("random") => TagStyle::Random,
                _ => {
                    return Err(AppError::validation(
                        key,
                        ValidationCode::InvalidFormat,
                        "Expected 'none' or 'random'.",
                    ));
                }
            };
        }
        "auth.registration_mode" => {
            settings.auth.registration_mode = match raw_value
                .map(str::trim)
                .map(str::to_ascii_lowercase)
                .as_deref()
            {
                Some("open") => RegistrationMode::Open,
                Some("closed") => RegistrationMode::Closed,
                _ => {
                    return Err(AppError::validation(
                        key,
                        ValidationCode::InvalidFormat,
                        "Expected 'open' or 'closed'.",
                    ));
                }
            };
        }
        "discovery.enabled" => {
            settings.discovery.enabled = parse_strict_bool(key, raw_value)?;
        }
        "discovery.min_member_count" => {
            let parsed = raw_value
                .map(str::trim)
                .and_then(|v| v.parse::<u64>().ok())
                .ok_or_else(|| {
                    AppError::validation(
                        key,
                        ValidationCode::ValueMustBeIntegerInRange,
                        format!(
                            "Must be an integer between 0 and {MAX_RUNTIME_DISCOVERY_MIN_MEMBERS}."
                        ),
                    )
                })?;
            if parsed > MAX_RUNTIME_DISCOVERY_MIN_MEMBERS {
                return Err(AppError::validation(
                    key,
                    ValidationCode::ValueMustBeIntegerInRange,
                    format!(
                        "Must be an integer between 0 and {MAX_RUNTIME_DISCOVERY_MIN_MEMBERS}."
                    ),
                ));
            }
            settings.discovery.min_member_count = parsed;
        }
        "discovery.auto_approve" => {
            settings.discovery.auto_approve = parse_strict_bool(key, raw_value)?;
        }
        "community.guild_creation_policy" => {
            settings.community.guild_creation_policy = match raw_value
                .map(str::trim)
                .map(str::to_ascii_lowercase)
                .as_deref()
            {
                Some("staff") => GuildCreationPolicy::Staff,
                Some("everyone") => GuildCreationPolicy::Everyone,
                _ => {
                    return Err(AppError::validation(
                        key,
                        ValidationCode::InvalidFormat,
                        "Expected 'staff' or 'everyone'.",
                    ));
                }
            };
        }
        "branding.name" => {
            let trimmed = raw_value.map(str::trim).unwrap_or("");
            if trimmed.is_empty() || trimmed.chars().count() > 100 {
                return Err(AppError::validation(
                    key,
                    ValidationCode::StringLengthInvalid,
                    "Instance name must be between 1 and 100 characters.",
                ));
            }
            reject_control_chars(key, trimmed)?;
            settings.branding.name = trimmed.to_string();
        }
        "branding.description" => {
            let value = raw_value.map(str::trim).filter(|s| !s.is_empty());
            if let Some(text) = value {
                if text.chars().count() > 300 {
                    return Err(AppError::validation(
                        key,
                        ValidationCode::ContentExceedsMaxLength,
                        "Description must not exceed 300 characters.",
                    ));
                }
                reject_control_chars(key, text)?;
            }
            settings.branding.description = value.map(str::to_string);
        }
        "branding.image" => {
            settings.branding.image = validate_optional_url(key, raw_value)?;
        }
        "branding.color" => {
            settings.branding.color = validate_optional_hex_color(key, raw_value)?;
        }
        "branding.country_code" => {
            let trimmed = raw_value.map(str::trim).unwrap_or("").to_ascii_uppercase();
            if trimmed.len() != 2 || !trimmed.chars().all(|c| c.is_ascii_alphabetic()) {
                return Err(AppError::validation(
                    key,
                    ValidationCode::InvalidFormat,
                    "Country code must be 2 ASCII letters (e.g. US, FR).",
                ));
            }
            settings.branding.country_code = trimmed;
        }
        "branding.contact_email" => {
            let value = raw_value.map(str::trim).filter(|s| !s.is_empty());
            if let Some(email) = value
                && !is_valid_email(email)
            {
                return Err(AppError::validation(
                    key,
                    ValidationCode::InvalidEmailFormat,
                    "Invalid email address.",
                ));
            }
            settings.branding.contact_email = value.map(str::to_string);
        }
        "branding.owner_id" => {
            let value = raw_value.map(str::trim).filter(|s| !s.is_empty());
            if let Some(id) = value {
                validate_snowflake(key, id)?;
            }
            settings.branding.owner_id = value.map(str::to_string);
        }
        "branding.website_url" => {
            settings.branding.website_url = validate_optional_url(key, raw_value)?;
        }
        "branding.terms_url" => {
            settings.branding.terms_url = validate_optional_url(key, raw_value)?;
        }
        "branding.privacy_url" => {
            settings.branding.privacy_url = validate_optional_url(key, raw_value)?;
        }
        "branding.guidelines_url" => {
            settings.branding.guidelines_url = validate_optional_url(key, raw_value)?;
        }
        "branding.webapp_url" => {
            settings.branding.webapp_url = validate_optional_url(key, raw_value)?;
        }
        _ => {
            return Err(AppError::validation(
                key,
                ValidationCode::InvalidFormat,
                "Unknown setting key.",
            ));
        }
    }
    settings.sanitize();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_and_applies_settings_cleanly() {
        let mut s = RuntimeSettings::default();

        apply_setting_to_struct(&mut s, "discovery.enabled", Some("false")).unwrap();
        assert!(!s.discovery.enabled);

        apply_setting_to_struct(&mut s, "discovery.min_member_count", Some("10")).unwrap();
        assert_eq!(s.discovery.min_member_count, 10);
        assert!(apply_setting_to_struct(&mut s, "discovery.min_member_count", Some("-5")).is_err());

        apply_setting_to_struct(&mut s, "branding.color", Some("#AABBCC")).unwrap();
        assert_eq!(s.branding.color.as_deref(), Some("#aabbcc"));
        assert!(apply_setting_to_struct(&mut s, "branding.color", Some("red")).is_err());
        apply_setting_to_struct(&mut s, "branding.color", Some("")).unwrap();
        assert_eq!(s.branding.color, None);

        apply_setting_to_struct(&mut s, "branding.country_code", Some("us")).unwrap();
        assert_eq!(s.branding.country_code, "US");
        assert!(apply_setting_to_struct(&mut s, "branding.country_code", Some("USA")).is_err());

        apply_setting_to_struct(&mut s, "branding.website_url", Some("https://rigel.chat"))
            .unwrap();
        assert!(
            apply_setting_to_struct(&mut s, "branding.website_url", Some("ftp://bad")).is_err()
        );
    }
}
