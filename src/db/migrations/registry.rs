use sqlx::mysql::MySqlPool;

use super::helpers::{drop_index_if_exists, ensure_index};
use super::{Migration, MigrationFuture};

fn apply_initial_schema(pool: &MySqlPool) -> MigrationFuture<'_> {
    Box::pin(super::super::schema::apply(pool))
}

const V1_CHECKSUM_INPUTS: &[&str] = &[
    "ALTER TABLE users ADD INDEX idx_users_username (username)",
    "ALTER TABLE users ADD UNIQUE INDEX uq_users_username_discriminator (username, discriminator)",
    "DROP_SINGLE_COLUMN_UNIQUE_INDEX users.username",
];

fn apply_username_discriminator_unique(pool: &MySqlPool) -> MigrationFuture<'_> {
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

pub(super) const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 0,
        name: "initial_schema",
        checksum_inputs: super::super::schema::INITIAL_SCHEMA_STATEMENTS,
        apply: apply_initial_schema,
    },
    Migration {
        version: 1,
        name: "username_discriminator_unique",
        checksum_inputs: V1_CHECKSUM_INPUTS,
        apply: apply_username_discriminator_unique,
    },
];

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::db::migrations::validate_and_plan;

    #[test]
    fn registry_starts_at_v0_with_valid_checksum_and_metadata() {
        assert_eq!(MIGRATIONS.len(), 2);
        assert_eq!(MIGRATIONS[0].version, 0);
        assert_eq!(MIGRATIONS[0].name, "initial_schema");
        assert_eq!(MIGRATIONS[1].version, 1);
        assert_eq!(MIGRATIONS[1].name, "username_discriminator_unique");
        let plan = validate_and_plan(MIGRATIONS, &BTreeMap::new()).unwrap();
        assert_eq!(plan.len(), 2);
        assert_eq!(plan[0].version, 0);
        assert_eq!(plan[1].version, 1);
        assert_eq!(plan[0].checksum().len(), 64);
        assert_eq!(plan[1].checksum().len(), 64);
    }
}
