mod migrations;
mod schema;

use sqlx::mysql::{MySqlPool, MySqlPoolOptions};
use tracing::info;

pub async fn init(database_url: &str, max_connections: u32) -> Result<MySqlPool, sqlx::Error> {
    let pool = MySqlPoolOptions::new()
        .max_connections(max_connections.max(1))
        .connect(database_url)
        .await?;

    info!("Database connected successfully");
    migrations::run(&pool).await?;

    Ok(pool)
}

pub async fn current_schema_version(pool: &MySqlPool) -> Result<u32, sqlx::Error> {
    migrations::current_version(pool).await
}
