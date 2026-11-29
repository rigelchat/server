use chrono::Utc;
use sqlx::{FromRow, MySql, QueryBuilder, mysql::MySqlPool};

use crate::constants::flags::UserFlags;
use crate::constants::limits::SESSION_TTL_MS;
use crate::error::{AppError, ValidationCode};

use super::escape_like;

#[derive(Debug, Clone, FromRow)]
pub struct AdminUserItem {
    pub id: String,
    pub username: String,
    pub global_name: Option<String>,
    pub discriminator: String,
    pub bot: bool,
    pub public_flags: u32,
    pub created_at: u64,
    pub session_count: i64,
    pub guild_count: i64,
}

impl AdminUserItem {
    pub fn flags(&self) -> UserFlags {
        UserFlags::from_bits_truncate(self.public_flags)
    }

    pub fn is_staff(&self) -> bool {
        self.flags().contains(UserFlags::STAFF)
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

pub async fn list_users(
    db: &MySqlPool,
    search: Option<&str>,
    limit: u32,
) -> Result<Vec<AdminUserItem>, AppError> {
    let limit = limit.clamp(1, 200);
    let cutoff = (Utc::now().timestamp_millis().max(0) as u64).saturating_sub(SESSION_TTL_MS);

    let mut qb = QueryBuilder::<MySql>::new(
        r#"
        SELECT
            u.id, u.username, u.global_name, u.discriminator, u.bot, u.public_flags, u.created_at,
            (SELECT COUNT(*) FROM user_sessions us WHERE us.user_id = u.id AND COALESCE(us.last_used_at, us.created_at) >= 
        "#,
    );
    qb.push_bind(cutoff);
    qb.push(
        r#") AS session_count,
            (SELECT COUNT(*) FROM guild_members gm WHERE gm.user_id = u.id) AS guild_count
        FROM users u
        "#,
    );

    if let Some(trimmed) = search.map(str::trim).filter(|s| !s.is_empty()) {
        let pattern = format!("%{}%", escape_like(&trimmed.to_lowercase()));
        qb.push(" WHERE LOWER(u.username) LIKE ");
        qb.push_bind(pattern.clone());
        qb.push(" ESCAPE '!' OR LOWER(COALESCE(u.global_name, '')) LIKE ");
        qb.push_bind(pattern);
        qb.push(" ESCAPE '!' OR u.id = ");
        qb.push_bind(trimmed);
    }

    qb.push(" ORDER BY u.created_at DESC LIMIT ");
    qb.push_bind(limit);

    Ok(qb.build_query_as::<AdminUserItem>().fetch_all(db).await?)
}

pub async fn update_user_flags(
    db: &MySqlPool,
    user_id: &str,
    flags: UserFlags,
) -> Result<UserFlags, AppError> {
    let mut tx = db.begin().await?;

    let exists: Option<(String,)> =
        sqlx::query_as("SELECT id FROM users WHERE id = ? LIMIT 1 FOR UPDATE")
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

pub async fn revoke_user_sessions(db: &MySqlPool, user_id: &str) -> Result<u64, AppError> {
    let res = sqlx::query("DELETE FROM user_sessions WHERE user_id = ?")
        .bind(user_id)
        .execute(db)
        .await?;
    Ok(res.rows_affected())
}

pub async fn delete_user(db: &MySqlPool, user_id: &str) -> Result<(), AppError> {
    let mut tx = db.begin().await?;

    let owned_guilds: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM guilds WHERE owner_id = ?")
        .bind(user_id)
        .fetch_one(&mut *tx)
        .await?;
    if owned_guilds > 0 {
        return Err(AppError::validation(
            "user_id",
            ValidationCode::InvalidFormat,
            format!("User owns {owned_guilds} community(ies). Delete those communities first."),
        ));
    }

    let res = sqlx::query("DELETE FROM users WHERE id = ?")
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::unknown_user());
    }

    tx.commit().await?;
    Ok(())
}
