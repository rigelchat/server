use sqlx::mysql::MySqlPool;

use crate::db::migrations::helpers::{
    column_charset_and_collation, ensure_column, ensure_index, validate_sql_identifier,
};
use crate::db::migrations::{Migration, MigrationFuture};

const APPLICATIONS_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS applications (
    id VARCHAR(20) NOT NULL PRIMARY KEY,
    id_num BIGINT UNSIGNED GENERATED ALWAYS AS (CAST(id AS UNSIGNED)) VIRTUAL,
    owner_id VARCHAR(20) NOT NULL,
    name VARCHAR(100) NOT NULL,
    redirect_uris_json TEXT DEFAULT NULL,
    bot_public BOOLEAN NOT NULL DEFAULT TRUE,
    bot_require_code_grant BOOLEAN NOT NULL DEFAULT FALSE,
    bot_user_id VARCHAR(20) DEFAULT NULL,
    client_secret_hash VARCHAR(128) DEFAULT NULL,
    created_at BIGINT UNSIGNED NOT NULL,
    INDEX idx_applications_owner_idnum (owner_id, id_num),
    UNIQUE INDEX uq_applications_bot_user (bot_user_id),
    FOREIGN KEY (owner_id) REFERENCES users(id) ON DELETE CASCADE,
    FOREIGN KEY (bot_user_id) REFERENCES users(id) ON DELETE SET NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci
"#;

const CHECKSUM_INPUTS: &[&str] = &[
    "ALTER TABLE users ADD COLUMN deleted BOOLEAN NOT NULL DEFAULT FALSE AFTER bot",
    "ALTER TABLE users ADD INDEX idx_users_deleted (deleted)",
    APPLICATIONS_DDL,
];

fn build_applications_table_ddl(
    (users_cs, users_coll): (&str, &str),
) -> Result<String, sqlx::Error> {
    let users_cs = validate_sql_identifier(users_cs)?;
    let users_coll = validate_sql_identifier(users_coll)?;

    Ok(format!(
        r#"
CREATE TABLE IF NOT EXISTS applications (
    id VARCHAR(20) NOT NULL PRIMARY KEY,
    id_num BIGINT UNSIGNED GENERATED ALWAYS AS (CAST(id AS UNSIGNED)) VIRTUAL,
    owner_id VARCHAR(20) CHARACTER SET {users_cs} COLLATE {users_coll} NOT NULL,
    name VARCHAR(100) NOT NULL,
    redirect_uris_json TEXT DEFAULT NULL,
    bot_public BOOLEAN NOT NULL DEFAULT TRUE,
    bot_require_code_grant BOOLEAN NOT NULL DEFAULT FALSE,
    bot_user_id VARCHAR(20) CHARACTER SET {users_cs} COLLATE {users_coll} DEFAULT NULL,
    client_secret_hash VARCHAR(128) DEFAULT NULL,
    created_at BIGINT UNSIGNED NOT NULL,
    INDEX idx_applications_owner_idnum (owner_id, id_num),
    UNIQUE INDEX uq_applications_bot_user (bot_user_id),
    FOREIGN KEY (owner_id) REFERENCES users(id) ON DELETE CASCADE,
    FOREIGN KEY (bot_user_id) REFERENCES users(id) ON DELETE SET NULL
) ENGINE=InnoDB DEFAULT CHARSET={users_cs} COLLATE={users_coll}
"#
    ))
}

fn apply(pool: &MySqlPool) -> MigrationFuture<'_> {
    Box::pin(async move {
        ensure_column(pool, "users", "deleted", CHECKSUM_INPUTS[0]).await?;
        ensure_index(pool, "users", "idx_users_deleted", CHECKSUM_INPUTS[1]).await?;

        let users_coll = column_charset_and_collation(pool, "users", "id").await?;
        let ddl = build_applications_table_ddl((&users_coll.0, &users_coll.1))?;
        sqlx::query(&ddl).execute(pool).await?;
        Ok(())
    })
}

pub(in crate::db::migrations) const MIGRATION: Migration = Migration {
    version: 4,
    name: "applications_and_soft_delete_users",
    checksum_inputs: CHECKSUM_INPUTS,
    apply,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applications_ddl_matches_users_pk_collation() {
        let ddl = build_applications_table_ddl(("utf8mb4", "utf8mb4_0900_ai_ci")).unwrap();
        assert!(ddl.contains(
            "owner_id VARCHAR(20) CHARACTER SET utf8mb4 COLLATE utf8mb4_0900_ai_ci NOT NULL"
        ));
        assert!(ddl.contains(
            "bot_user_id VARCHAR(20) CHARACTER SET utf8mb4 COLLATE utf8mb4_0900_ai_ci DEFAULT NULL"
        ));
        assert!(ddl.contains("COLLATE=utf8mb4_0900_ai_ci"));
        assert!(build_applications_table_ddl(("utf8mb4", "bad;coll")).is_err());
    }
}
