use chrono::Utc;
use sqlx::mysql::MySqlPool;
use tracing::info;

const MIGRATION_LOCK_NAME: &str = "rigel_schema_migrations";
const MIGRATION_LOCK_TIMEOUT_SECS: u32 = 30;

pub async fn run(pool: &MySqlPool) -> Result<u32, sqlx::Error> {
    let mut lock_conn = pool.acquire().await?;
    let acquired: Option<i32> = sqlx::query_scalar("SELECT GET_LOCK(?, ?)")
        .bind(MIGRATION_LOCK_NAME)
        .bind(MIGRATION_LOCK_TIMEOUT_SECS)
        .fetch_one(&mut *lock_conn)
        .await?;
    if acquired != Some(1) {
        return Err(sqlx::Error::Protocol(format!(
            "Failed to acquire MySQL migration lock '{MIGRATION_LOCK_NAME}' within {MIGRATION_LOCK_TIMEOUT_SECS}s"
        )));
    }

    let result = run_unlocked(pool).await;
    let _ = sqlx::query("SELECT RELEASE_LOCK(?)")
        .bind(MIGRATION_LOCK_NAME)
        .execute(&mut *lock_conn)
        .await;
    drop(lock_conn);

    result
}

async fn run_unlocked(pool: &MySqlPool) -> Result<u32, sqlx::Error> {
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

    if version < 3 {
        ensure_column(
            pool,
            "guild_members",
            "communication_disabled_until",
            "ALTER TABLE guild_members ADD COLUMN communication_disabled_until BIGINT UNSIGNED DEFAULT NULL",
        )
        .await?;
        ensure_column(
            pool,
            "guild_members",
            "join_source_type",
            "ALTER TABLE guild_members ADD COLUMN join_source_type TINYINT UNSIGNED DEFAULT NULL",
        )
        .await?;
        ensure_column(
            pool,
            "guild_members",
            "source_invite_code",
            "ALTER TABLE guild_members ADD COLUMN source_invite_code VARCHAR(16) DEFAULT NULL",
        )
        .await?;
        ensure_column(
            pool,
            "guild_members",
            "inviter_id",
            "ALTER TABLE guild_members ADD COLUMN inviter_id VARCHAR(20) DEFAULT NULL",
        )
        .await?;

        ensure_column(
            pool,
            "guild_bans",
            "moderator_id",
            "ALTER TABLE guild_bans ADD COLUMN moderator_id VARCHAR(20) NOT NULL DEFAULT '0'",
        )
        .await?;
        ensure_column(
            pool,
            "guild_bans",
            "expires_at",
            "ALTER TABLE guild_bans ADD COLUMN expires_at BIGINT UNSIGNED DEFAULT NULL",
        )
        .await?;
        ensure_index(
            pool,
            "guild_bans",
            "idx_guild_bans_guild_expires",
            "ALTER TABLE guild_bans ADD INDEX idx_guild_bans_guild_expires (guild_id, expires_at)",
        )
        .await?;

        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS guild_audit_logs (
                id VARCHAR(20) NOT NULL PRIMARY KEY,
                id_num BIGINT UNSIGNED GENERATED ALWAYS AS (CAST(id AS UNSIGNED)) VIRTUAL,
                guild_id VARCHAR(20) NOT NULL,
                user_id VARCHAR(20) NOT NULL,
                target_id VARCHAR(64) DEFAULT NULL,
                action_type INT UNSIGNED NOT NULL,
                reason VARCHAR(512) DEFAULT NULL,
                options_json TEXT DEFAULT NULL,
                changes_json MEDIUMTEXT DEFAULT NULL,
                created_at BIGINT UNSIGNED NOT NULL,
                INDEX idx_audit_logs_guild_idnum (guild_id, id_num),
                INDEX idx_audit_logs_guild_user_idnum (guild_id, user_id, id_num),
                INDEX idx_audit_logs_guild_action_idnum (guild_id, action_type, id_num),
                INDEX idx_audit_logs_created_at (created_at),
                FOREIGN KEY (guild_id) REFERENCES guilds(id) ON DELETE CASCADE
            )
            "#,
        )
        .execute(pool)
        .await?;

        record(pool, 3, "add_moderation_and_audit_logs").await?;
        version = 3;
        info!(
            version,
            name = "add_moderation_and_audit_logs",
            "Applied database migration"
        );
    }

    if version < 4 {
        ensure_index(
            pool,
            "messages",
            "idx_messages_channel_author_ts",
            "ALTER TABLE messages ADD INDEX idx_messages_channel_author_ts (channel_id, author_id, timestamp)",
        )
        .await?;
        ensure_index(
            pool,
            "messages",
            "idx_messages_author_ts",
            "ALTER TABLE messages ADD INDEX idx_messages_author_ts (author_id, timestamp)",
        )
        .await?;
        ensure_index(
            pool,
            "guild_members",
            "idx_guild_members_guild_joined",
            "ALTER TABLE guild_members ADD INDEX idx_guild_members_guild_joined (guild_id, joined_at)",
        )
        .await?;
        ensure_index(
            pool,
            "channel_threads",
            "idx_channel_threads_parent_owner_ts",
            "ALTER TABLE channel_threads ADD INDEX idx_channel_threads_parent_owner_ts (parent_id, owner_id, create_timestamp)",
        )
        .await?;
        ensure_index(
            pool,
            "channels",
            "idx_channels_guild_parent",
            "ALTER TABLE channels ADD INDEX idx_channels_guild_parent (guild_id, parent_id)",
        )
        .await?;

        record(pool, 4, "add_performance_indexes").await?;
        version = 4;
        info!(
            version,
            name = "add_performance_indexes",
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

async fn ensure_column(
    pool: &MySqlPool,
    table: &str,
    column_name: &str,
    alter_sql: &str,
) -> Result<(), sqlx::Error> {
    let exists: Option<(i32,)> = sqlx::query_as(
        r#"
        SELECT 1
        FROM INFORMATION_SCHEMA.COLUMNS
        WHERE TABLE_SCHEMA = DATABASE()
          AND TABLE_NAME = ?
          AND COLUMN_NAME = ?
        LIMIT 1
        "#,
    )
    .bind(table)
    .bind(column_name)
    .fetch_optional(pool)
    .await?;

    if exists.is_none() {
        sqlx::query(alter_sql).execute(pool).await?;
    }
    Ok(())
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
