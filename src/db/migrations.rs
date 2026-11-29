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

    Ok(version)
}

pub async fn current_version(pool: &MySqlPool) -> Result<u32, sqlx::Error> {
    let version: Option<u32> = sqlx::query_scalar("SELECT MAX(version) FROM schema_migrations")
        .fetch_one(pool)
        .await?;
    Ok(version.unwrap_or(0))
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
