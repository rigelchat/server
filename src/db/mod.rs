mod migrations;
mod schema;

use std::time::Duration;

use sqlx::mysql::{MySqlPool, MySqlPoolOptions};
use tracing::info;

pub async fn init(database_url: &str, max_connections: u32) -> Result<MySqlPool, sqlx::Error> {
    let max_conns = max_connections.max(1);
    let min_conns = (max_conns / 4).clamp(1, 8).min(max_conns);

    let pool = MySqlPoolOptions::new()
        .max_connections(max_conns)
        .min_connections(min_conns)
        .acquire_timeout(Duration::from_secs(5))
        .idle_timeout(Some(Duration::from_secs(300)))
        .max_lifetime(Some(Duration::from_secs(1500)))
        .test_before_acquire(false)
        .connect(database_url)
        .await?;

    info!("Database connected successfully");
    migrations::run(&pool).await?;

    Ok(pool)
}

pub async fn current_schema_version(pool: &MySqlPool) -> Result<u32, sqlx::Error> {
    migrations::current_version(pool).await
}
