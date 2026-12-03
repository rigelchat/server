use std::fs;
use std::path::Path;

use chrono::Utc;
use sqlx::{FromRow, mysql::MySqlPool};

use crate::error::AppError;

const EMOJI_DIR: &str = "static/emoji";
const EMOJI_READY_MARKER: &str = "static/emoji/.ready";

#[derive(Debug, Clone, FromRow)]
pub struct MigrationRecord {
    pub version: u32,
    pub name: String,
    pub checksum: String,
    pub status: String,
    pub execution_ms: u64,
    pub applied_at: u64,
}

#[derive(Debug, Clone, FromRow)]
pub struct TableStorageStat {
    pub table_name: String,
    pub row_estimate: u64,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Default)]
pub struct SystemSnapshot {
    pub migrations: Vec<MigrationRecord>,
    pub tables: Vec<TableStorageStat>,
    pub expired_invites: i64,
    pub emoji_ready: bool,
    pub emoji_svg_count: usize,
}

pub async fn fetch_system_snapshot(db: &MySqlPool) -> Result<SystemSnapshot, AppError> {
    let migrations = sqlx::query_as::<_, MigrationRecord>(
        "SELECT version, name, checksum, status, execution_ms, applied_at FROM schema_migrations ORDER BY version DESC LIMIT 30",
    )
    .fetch_all(db)
    .await?;

    let tables = sqlx::query_as::<_, TableStorageStat>(
        r#"
        SELECT
            CAST(TABLE_NAME AS CHAR) AS table_name,
            CAST(COALESCE(TABLE_ROWS, 0) AS UNSIGNED) AS row_estimate,
            CAST(COALESCE(DATA_LENGTH, 0) + COALESCE(INDEX_LENGTH, 0) AS UNSIGNED) AS total_bytes
        FROM INFORMATION_SCHEMA.TABLES
        WHERE TABLE_SCHEMA = DATABASE()
        ORDER BY (COALESCE(DATA_LENGTH, 0) + COALESCE(INDEX_LENGTH, 0)) DESC, TABLE_NAME ASC
        LIMIT 30
        "#,
    )
    .fetch_all(db)
    .await?;

    let now = Utc::now().timestamp_millis().max(0) as u64;
    let expired_invites: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*) FROM invites
        WHERE (expires_at IS NOT NULL AND expires_at < ?)
           OR (max_uses > 0 AND uses >= max_uses)
        "#,
    )
    .bind(now)
    .fetch_one(db)
    .await?;

    let (emoji_ready, emoji_svg_count) = tokio::task::spawn_blocking(inspect_emoji_cache)
        .await
        .unwrap_or((false, 0));

    Ok(SystemSnapshot {
        migrations,
        tables,
        expired_invites,
        emoji_ready,
        emoji_svg_count,
    })
}

fn inspect_emoji_cache() -> (bool, usize) {
    let ready = Path::new(EMOJI_READY_MARKER).exists();
    let count = fs::read_dir(EMOJI_DIR)
        .ok()
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("svg"))
                .count()
        })
        .unwrap_or(0);
    (ready, count)
}

pub async fn cleanup_expired_invites(db: &MySqlPool) -> Result<u64, AppError> {
    let now = Utc::now().timestamp_millis().max(0) as u64;
    let res = sqlx::query(
        r#"
        DELETE FROM invites
        WHERE (expires_at IS NOT NULL AND expires_at < ?)
           OR (max_uses > 0 AND uses >= max_uses)
        "#,
    )
    .bind(now)
    .execute(db)
    .await?;
    Ok(res.rows_affected())
}

pub fn reset_emoji_cache_marker() -> Result<bool, String> {
    let path = Path::new(EMOJI_READY_MARKER);
    if !path.exists() {
        return Ok(false);
    }
    fs::remove_file(path)
        .map_err(|err| format!("Failed to remove '{EMOJI_READY_MARKER}': {err}"))?;
    Ok(true)
}

pub async fn resolve_username_by_id(
    db: &MySqlPool,
    user_id: &str,
) -> Result<Option<String>, AppError> {
    let name: Option<String> =
        sqlx::query_scalar("SELECT username FROM users WHERE id = ? LIMIT 1")
            .bind(user_id)
            .fetch_optional(db)
            .await?;
    Ok(name)
}

pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.2} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

pub fn mask_database_url(raw: &str) -> String {
    let Some((scheme, rest)) = raw.split_once("://") else {
        return "***".to_string();
    };
    // Split on the LAST `@` so passwords containing `@` are never leaked into the host tail.
    let Some((authority, tail)) = rest.rsplit_once('@') else {
        return raw.to_string();
    };
    let masked_auth = match authority.split_once(':') {
        Some((user, _pass)) => format!("{user}:***"),
        None => authority.to_string(),
    };
    format!("{scheme}://{masked_auth}@{tail}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_bytes_and_masks_database_credentials() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2.0 KiB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.00 MiB");

        assert_eq!(
            mask_database_url("mysql://rigel:supersecret@127.0.0.1:3306/rigel"),
            "mysql://rigel:***@127.0.0.1:3306/rigel"
        );
        assert_eq!(
            mask_database_url("mysql://rigel:p@ss@word@127.0.0.1:3306/rigel"),
            "mysql://rigel:***@127.0.0.1:3306/rigel"
        );
        assert_eq!(
            mask_database_url("mysql://127.0.0.1:3306/rigel"),
            "mysql://127.0.0.1:3306/rigel"
        );
    }
}
