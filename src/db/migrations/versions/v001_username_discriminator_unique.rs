use sqlx::mysql::MySqlPool;

use crate::db::migrations::helpers::{drop_index_if_exists, ensure_index};
use crate::db::migrations::{Migration, MigrationFuture};

const CHECKSUM_INPUTS: &[&str] = &[
    "ALTER TABLE users ADD INDEX idx_users_username (username)",
    "ALTER TABLE users ADD UNIQUE INDEX uq_users_username_discriminator (username, discriminator)",
    "DROP_SINGLE_COLUMN_UNIQUE_INDEX users.username",
];

fn apply(pool: &MySqlPool) -> MigrationFuture<'_> {
    Box::pin(async move {
        ensure_index(
            pool,
            "users",
            "idx_users_username",
            "ALTER TABLE users ADD INDEX idx_users_username (username)",
        )
        .await?;
        ensure_index(
            pool,
            "users",
            "uq_users_username_discriminator",
            "ALTER TABLE users ADD UNIQUE INDEX uq_users_username_discriminator (username, discriminator)",
        )
        .await?;

        let legacy_unique_indexes: Vec<(String,)> = sqlx::query_as(
            r#"
            SELECT INDEX_NAME
            FROM INFORMATION_SCHEMA.STATISTICS
            WHERE TABLE_SCHEMA = DATABASE()
              AND TABLE_NAME = 'users'
              AND NON_UNIQUE = 0
              AND INDEX_NAME != 'PRIMARY'
            GROUP BY INDEX_NAME
            HAVING COUNT(*) = 1 AND MIN(COLUMN_NAME) = 'username'
            "#,
        )
        .fetch_all(pool)
        .await?;

        for (index_name,) in legacy_unique_indexes {
            drop_index_if_exists(pool, "users", &index_name).await?;
        }
        Ok(())
    })
}

pub(in crate::db::migrations) const MIGRATION: Migration = Migration {
    version: 1,
    name: "username_discriminator_unique",
    checksum_inputs: CHECKSUM_INPUTS,
    apply,
};
