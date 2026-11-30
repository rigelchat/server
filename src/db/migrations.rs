use chrono::Utc;
use sqlx::mysql::MySqlPool;
use tracing::info;

pub async fn run(pool: &MySqlPool) -> Result<u32, sqlx::Error> {
    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS schema_migrations (
            version INT UNSIGNED NOT NULL PRIMARY KEY,
            name VARCHAR(128) NOT NULL,
            applied_at BIGINT UNSIGNED NOT NULL
        )
        "#,
    )
    .execute(pool)
    .await?;

    let mut version = current_version(pool).await?;

    if version < 1 {
        super::schema::apply(pool).await?;
        record(pool, 1, "initial_schema").await?;
        version = 1;
        info!(
            version,
            name = "initial_schema",
            "Applied database migration"
        );
    }

    if version < 2 {
        ensure_index(
            pool,
            "messages",
            "idx_messages_timestamp",
            "ALTER TABLE messages ADD INDEX idx_messages_timestamp (timestamp)",
        )
        .await?;
        record(pool, 2, "add_messages_timestamp_index").await?;
        version = 2;
        info!(
            version,
            name = "add_messages_timestamp_index",
            "Applied database migration"
        );
    }

    Ok(version)
}

pub async fn current_version(pool: &MySqlPool) -> Result<u32, sqlx::Error> {
    let version: Option<u32> = sqlx::query_scalar("SELECT MAX(version) FROM schema_migrations")
        .fetch_one(pool)
        .await?;
    Ok(version.unwrap_or(0))
}

async fn ensure_index(
    pool: &MySqlPool,
    table: &str,
    index_name: &str,
    alter_sql: &str,
) -> Result<(), sqlx::Error> {
    let exists: Option<(i32,)> = sqlx::query_as(
        r#"
        SELECT 1
        FROM INFORMATION_SCHEMA.STATISTICS
        WHERE TABLE_SCHEMA = DATABASE()
          AND TABLE_NAME = ?
          AND INDEX_NAME = ?
        LIMIT 1
        "#,
    )
    .bind(table)
    .bind(index_name)
    .fetch_optional(pool)
    .await?;

    if exists.is_none() {
        sqlx::query(alter_sql).execute(pool).await?;
    }
    Ok(())
}

async fn record(pool: &MySqlPool, version: u32, name: &str) -> Result<(), sqlx::Error> {
    let now = Utc::now().timestamp_millis().max(0) as u64;
    sqlx::query(
        "INSERT IGNORE INTO schema_migrations (version, name, applied_at) VALUES (?, ?, ?)",
    )
    .bind(version)
    .bind(name)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(())
}
