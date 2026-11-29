use std::collections::HashMap;

use chrono::Utc;
use sqlx::{FromRow, MySql, QueryBuilder, mysql::MySqlPool};

use crate::constants::guild::{DiscoveryApplicationStatus, DiscoveryCategory, VerificationLevel};
use crate::error::AppError;

use super::escape_like;

#[derive(Debug, Clone, FromRow)]
struct AdminGuildRow {
    id: String,
    name: String,
    owner_id: String,
    owner_username: String,
    guild_description: Option<String>,
    vanity_url_code: Option<String>,
    verification_level: u8,
    nsfw: bool,
    discoverable: bool,
    created_at: u64,
    member_count: i64,
    channel_count: i64,
    role_count: i64,
    invite_count: i64,
    ban_count: i64,
    message_count: i64,
    discovery_status: Option<String>,
    discovery_description: Option<String>,
    discovery_category_type: Option<u8>,
    discovery_language: Option<String>,
    discovery_applied_at: Option<u64>,
    discovery_review_reason: Option<String>,
    discovery_removal_reason: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AdminGuildItem {
    pub id: String,
    pub name: String,
    pub owner_id: String,
    pub owner_username: String,
    pub guild_description: Option<String>,
    pub vanity_url_code: Option<String>,
    pub verification_level: u8,
    pub nsfw: bool,
    pub discoverable: bool,
    pub created_at: u64,
    pub member_count: i64,
    pub channel_count: i64,
    pub role_count: i64,
    pub invite_count: i64,
    pub ban_count: i64,
    pub message_count: i64,
    pub discovery_status: Option<String>,
    pub discovery_description: Option<String>,
    pub discovery_category_type: Option<u8>,
    pub discovery_language: Option<String>,
    pub discovery_applied_at: Option<u64>,
    pub discovery_review_reason: Option<String>,
    pub discovery_removal_reason: Option<String>,
    pub discovery_tags: Vec<String>,
}

impl AdminGuildItem {
    pub fn verification_label(&self) -> &'static str {
        match self.verification_level {
            0 => "None (0)",
            1 => "Low (1)",
            2 => "Medium (2)",
            3 => "High (3)",
            _ => "Very High (4)",
        }
    }

    pub fn discovery_category_name(&self) -> Option<&'static str> {
        self.discovery_category_type
            .map(|c| DiscoveryCategory::from(c).display_name())
    }
}

pub async fn list_guilds(
    db: &MySqlPool,
    search: Option<&str>,
    pending_only: bool,
    limit: u32,
) -> Result<Vec<AdminGuildItem>, AppError> {
    let limit = limit.clamp(1, 200);
    let mut qb = QueryBuilder::<MySql>::new(
        r#"
        SELECT
            g.id, g.name, g.owner_id,
            COALESCE(u.username, '(unknown)') AS owner_username,
            g.description AS guild_description,
            g.vanity_url_code, g.verification_level, g.nsfw, g.discoverable, g.created_at,
            (SELECT COUNT(*) FROM guild_members gm WHERE gm.guild_id = g.id) AS member_count,
            (SELECT COUNT(*) FROM channels c WHERE c.guild_id = g.id) AS channel_count,
            (SELECT COUNT(*) FROM roles r WHERE r.guild_id = g.id) AS role_count,
            (SELECT COUNT(*) FROM invites i WHERE i.guild_id = g.id) AS invite_count,
            (SELECT COUNT(*) FROM guild_bans gb WHERE gb.guild_id = g.id) AS ban_count,
            (SELECT COUNT(*) FROM messages m INNER JOIN channels ch ON ch.id = m.channel_id WHERE ch.guild_id = g.id) AS message_count,
            da.status AS discovery_status,
            da.description AS discovery_description,
            da.category_type AS discovery_category_type,
            da.primary_language AS discovery_language,
            da.applied_at AS discovery_applied_at,
            da.review_reason AS discovery_review_reason,
            da.removal_reason AS discovery_removal_reason
        FROM guilds g
        LEFT JOIN users u ON u.id = g.owner_id
        LEFT JOIN discovery_applications da ON da.guild_id = g.id
        WHERE 1 = 1
        "#,
    );

    if pending_only {
        qb.push(" AND da.status = 'pending'");
    }

    if let Some(trimmed) = search.map(str::trim).filter(|s| !s.is_empty()) {
        let pattern = format!("%{}%", escape_like(&trimmed.to_lowercase()));
        qb.push(" AND (LOWER(g.name) LIKE ");
        qb.push_bind(pattern);
        qb.push(" ESCAPE '!' OR g.id = ");
        qb.push_bind(trimmed);
        qb.push(")");
    }

    qb.push(
        " ORDER BY (CASE WHEN da.status = 'pending' THEN 0 ELSE 1 END) ASC, g.created_at DESC LIMIT ",
    );
    qb.push_bind(limit);

    let rows = qb.build_query_as::<AdminGuildRow>().fetch_all(db).await?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }

    let app_guild_ids: Vec<&str> = rows
        .iter()
        .filter(|r| r.discovery_status.is_some())
        .map(|r| r.id.as_str())
        .collect();

    let mut tags_by_guild: HashMap<String, Vec<String>> = HashMap::new();
    if !app_guild_ids.is_empty() {
        let mut tqb = QueryBuilder::<MySql>::new(
            "SELECT guild_id, tag FROM discovery_application_tags WHERE guild_id IN (",
        );
        let mut sep = tqb.separated(", ");
        for gid in &app_guild_ids {
            sep.push_bind(*gid);
        }
        tqb.push(") ORDER BY position ASC");
        let tag_rows: Vec<(String, String)> = tqb.build_query_as().fetch_all(db).await?;
        for (gid, tag) in tag_rows {
            tags_by_guild.entry(gid).or_default().push(tag);
        }
    }

    Ok(rows
        .into_iter()
        .map(|r| {
            let discovery_tags = tags_by_guild.remove(&r.id).unwrap_or_default();
            AdminGuildItem {
                id: r.id,
                name: r.name,
                owner_id: r.owner_id,
                owner_username: r.owner_username,
                guild_description: r.guild_description,
                vanity_url_code: r.vanity_url_code,
                verification_level: r.verification_level,
                nsfw: r.nsfw,
                discoverable: r.discoverable,
                created_at: r.created_at,
                member_count: r.member_count,
                channel_count: r.channel_count,
                role_count: r.role_count,
                invite_count: r.invite_count,
                ban_count: r.ban_count,
                message_count: r.message_count,
                discovery_status: r.discovery_status,
                discovery_description: r.discovery_description,
                discovery_category_type: r.discovery_category_type,
                discovery_language: r.discovery_language,
                discovery_applied_at: r.discovery_applied_at,
                discovery_review_reason: r.discovery_review_reason,
                discovery_removal_reason: r.discovery_removal_reason,
                discovery_tags,
            }
        })
        .collect())
}

pub async fn delete_guild(db: &MySqlPool, guild_id: &str) -> Result<(), AppError> {
    let res = sqlx::query("DELETE FROM guilds WHERE id = ?")
        .bind(guild_id)
        .execute(db)
        .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::unknown_guild());
    }
    Ok(())
}

pub async fn approve_discovery(db: &MySqlPool, guild_id: &str) -> Result<(), AppError> {
    let mut tx = db.begin().await?;

    let ver_level: Option<u8> =
        sqlx::query_scalar("SELECT verification_level FROM guilds WHERE id = ? FOR UPDATE")
            .bind(guild_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some(current_ver) = ver_level else {
        return Err(AppError::unknown_guild());
    };

    let exists: Option<(i32,)> =
        sqlx::query_as("SELECT 1 FROM discovery_applications WHERE guild_id = ? FOR UPDATE")
            .bind(guild_id)
            .fetch_optional(&mut *tx)
            .await?;
    if exists.is_none() {
        return Err(AppError::discovery_application_not_found());
    }

    let now = Utc::now().timestamp_millis().max(0) as u64;
    sqlx::query(
        r#"
        UPDATE discovery_applications
        SET status = ?, reviewed_at = ?, review_reason = NULL, removed_at = NULL, removal_reason = NULL
        WHERE guild_id = ?
        "#,
    )
    .bind(DiscoveryApplicationStatus::Approved.as_str())
    .bind(now)
    .bind(guild_id)
    .execute(&mut *tx)
    .await?;

    let next_ver = current_ver.max(VerificationLevel::Low as u8);
    sqlx::query("UPDATE guilds SET discoverable = TRUE, verification_level = ? WHERE id = ?")
        .bind(next_ver)
        .bind(guild_id)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;
    Ok(())
}

pub async fn reject_discovery(
    db: &MySqlPool,
    guild_id: &str,
    reason: Option<&str>,
) -> Result<(), AppError> {
    let mut tx = db.begin().await?;

    let guild_exists: Option<(String,)> =
        sqlx::query_as("SELECT id FROM guilds WHERE id = ? FOR UPDATE")
            .bind(guild_id)
            .fetch_optional(&mut *tx)
            .await?;
    if guild_exists.is_none() {
        return Err(AppError::unknown_guild());
    }

    let exists: Option<(i32,)> =
        sqlx::query_as("SELECT 1 FROM discovery_applications WHERE guild_id = ? FOR UPDATE")
            .bind(guild_id)
            .fetch_optional(&mut *tx)
            .await?;
    if exists.is_none() {
        return Err(AppError::discovery_application_not_found());
    }

    let clean_reason = reason
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(500).collect::<String>());
    let now = Utc::now().timestamp_millis().max(0) as u64;

    sqlx::query(
        r#"
        UPDATE discovery_applications
        SET status = ?, reviewed_at = ?, review_reason = ?
        WHERE guild_id = ?
        "#,
    )
    .bind(DiscoveryApplicationStatus::Rejected.as_str())
    .bind(now)
    .bind(&clean_reason)
    .bind(guild_id)
    .execute(&mut *tx)
    .await?;

    sqlx::query("UPDATE guilds SET discoverable = FALSE WHERE id = ?")
        .bind(guild_id)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;
    Ok(())
}

pub async fn remove_discovery(
    db: &MySqlPool,
    guild_id: &str,
    reason: Option<&str>,
) -> Result<(), AppError> {
    let mut tx = db.begin().await?;

    let guild_exists: Option<(String,)> =
        sqlx::query_as("SELECT id FROM guilds WHERE id = ? FOR UPDATE")
            .bind(guild_id)
            .fetch_optional(&mut *tx)
            .await?;
    if guild_exists.is_none() {
        return Err(AppError::unknown_guild());
    }

    let exists: Option<(i32,)> =
        sqlx::query_as("SELECT 1 FROM discovery_applications WHERE guild_id = ? FOR UPDATE")
            .bind(guild_id)
            .fetch_optional(&mut *tx)
            .await?;
    if exists.is_none() {
        return Err(AppError::discovery_application_not_found());
    }

    let clean_reason = reason
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(500).collect::<String>());
    let now = Utc::now().timestamp_millis().max(0) as u64;

    sqlx::query(
        r#"
        UPDATE discovery_applications
        SET status = ?, removed_at = ?, removal_reason = ?
        WHERE guild_id = ?
        "#,
    )
    .bind(DiscoveryApplicationStatus::Removed.as_str())
    .bind(now)
    .bind(&clean_reason)
    .bind(guild_id)
    .execute(&mut *tx)
    .await?;

    sqlx::query("UPDATE guilds SET discoverable = FALSE WHERE id = ?")
        .bind(guild_id)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;
    Ok(())
}
