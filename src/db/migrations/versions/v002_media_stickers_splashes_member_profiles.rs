use sqlx::mysql::MySqlPool;

use crate::db::migrations::helpers::{
    column_charset_and_collation, ensure_column, validate_sql_identifier,
};
use crate::db::migrations::{Migration, MigrationFuture};

const GUILD_STICKERS_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS guild_stickers (
    id VARCHAR(20) NOT NULL PRIMARY KEY,
    id_num BIGINT UNSIGNED GENERATED ALWAYS AS (CAST(id AS UNSIGNED)) VIRTUAL,
    guild_id VARCHAR(20) NOT NULL,
    name VARCHAR(32) NOT NULL,
    description VARCHAR(500) NOT NULL DEFAULT '',
    tags_json TEXT DEFAULT NULL,
    animated BOOLEAN NOT NULL DEFAULT FALSE,
    creator_id VARCHAR(20) DEFAULT NULL,
    created_at BIGINT UNSIGNED NOT NULL,
    INDEX idx_guild_stickers_guild_idnum (guild_id, id_num),
    FOREIGN KEY (guild_id) REFERENCES guilds(id) ON DELETE CASCADE,
    FOREIGN KEY (creator_id) REFERENCES users(id) ON DELETE SET NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci
"#;

const MESSAGE_STICKERS_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS message_stickers (
    message_id VARCHAR(20) NOT NULL,
    sticker_id VARCHAR(20) NOT NULL,
    position TINYINT UNSIGNED NOT NULL DEFAULT 0,
    name VARCHAR(32) NOT NULL,
    description VARCHAR(500) NOT NULL DEFAULT '',
    tags_json TEXT DEFAULT NULL,
    animated BOOLEAN NOT NULL DEFAULT FALSE,
    PRIMARY KEY (message_id, sticker_id),
    INDEX idx_message_stickers_sticker (sticker_id),
    FOREIGN KEY (message_id) REFERENCES messages(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci
"#;

const CHECKSUM_INPUTS: &[&str] = &[
    "ALTER TABLE guilds ADD COLUMN splash VARCHAR(255) DEFAULT NULL AFTER banner_height",
    "ALTER TABLE guilds ADD COLUMN splash_width INT UNSIGNED DEFAULT NULL AFTER splash",
    "ALTER TABLE guilds ADD COLUMN splash_height INT UNSIGNED DEFAULT NULL AFTER splash_width",
    "ALTER TABLE guilds ADD COLUMN splash_card_alignment TINYINT UNSIGNED NOT NULL DEFAULT 0 AFTER splash_height",
    "ALTER TABLE guilds ADD COLUMN embed_splash VARCHAR(255) DEFAULT NULL AFTER splash_card_alignment",
    "ALTER TABLE guilds ADD COLUMN embed_splash_width INT UNSIGNED DEFAULT NULL AFTER embed_splash",
    "ALTER TABLE guilds ADD COLUMN embed_splash_height INT UNSIGNED DEFAULT NULL AFTER embed_splash_width",
    "ALTER TABLE guild_members ADD COLUMN avatar VARCHAR(255) DEFAULT NULL AFTER nick",
    "ALTER TABLE guild_members ADD COLUMN banner VARCHAR(255) DEFAULT NULL AFTER avatar",
    "ALTER TABLE guild_members ADD COLUMN accent_color INT UNSIGNED DEFAULT NULL AFTER banner",
    GUILD_STICKERS_DDL,
    MESSAGE_STICKERS_DDL,
];

fn build_sticker_tables_ddl(
    (guilds_cs, guilds_coll): (&str, &str),
    (users_cs, users_coll): (&str, &str),
    (messages_cs, messages_coll): (&str, &str),
) -> Result<(String, String), sqlx::Error> {
    let guilds_cs = validate_sql_identifier(guilds_cs)?;
    let guilds_coll = validate_sql_identifier(guilds_coll)?;
    let users_cs = validate_sql_identifier(users_cs)?;
    let users_coll = validate_sql_identifier(users_coll)?;
    let messages_cs = validate_sql_identifier(messages_cs)?;
    let messages_coll = validate_sql_identifier(messages_coll)?;

    // Match parent PK charset/collation so upgraded DBs (e.g. utf8mb4_0900_ai_ci) and fresh v0 DBs
    // (utf8mb4_unicode_ci) satisfy MySQL 8 foreign-key compatibility (Error 3780).
    let guild_stickers_ddl = format!(
        r#"
CREATE TABLE IF NOT EXISTS guild_stickers (
    id VARCHAR(20) NOT NULL PRIMARY KEY,
    id_num BIGINT UNSIGNED GENERATED ALWAYS AS (CAST(id AS UNSIGNED)) VIRTUAL,
    guild_id VARCHAR(20) CHARACTER SET {guilds_cs} COLLATE {guilds_coll} NOT NULL,
    name VARCHAR(32) NOT NULL,
    description VARCHAR(500) NOT NULL DEFAULT '',
    tags_json TEXT DEFAULT NULL,
    animated BOOLEAN NOT NULL DEFAULT FALSE,
    creator_id VARCHAR(20) CHARACTER SET {users_cs} COLLATE {users_coll} DEFAULT NULL,
    created_at BIGINT UNSIGNED NOT NULL,
    INDEX idx_guild_stickers_guild_idnum (guild_id, id_num),
    FOREIGN KEY (guild_id) REFERENCES guilds(id) ON DELETE CASCADE,
    FOREIGN KEY (creator_id) REFERENCES users(id) ON DELETE SET NULL
) ENGINE=InnoDB DEFAULT CHARSET={guilds_cs} COLLATE={guilds_coll}
"#
    );

    let message_stickers_ddl = format!(
        r#"
CREATE TABLE IF NOT EXISTS message_stickers (
    message_id VARCHAR(20) CHARACTER SET {messages_cs} COLLATE {messages_coll} NOT NULL,
    sticker_id VARCHAR(20) CHARACTER SET {guilds_cs} COLLATE {guilds_coll} NOT NULL,
    position TINYINT UNSIGNED NOT NULL DEFAULT 0,
    name VARCHAR(32) NOT NULL,
    description VARCHAR(500) NOT NULL DEFAULT '',
    tags_json TEXT DEFAULT NULL,
    animated BOOLEAN NOT NULL DEFAULT FALSE,
    PRIMARY KEY (message_id, sticker_id),
    INDEX idx_message_stickers_sticker (sticker_id),
    FOREIGN KEY (message_id) REFERENCES messages(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET={messages_cs} COLLATE={messages_coll}
"#
    );

    Ok((guild_stickers_ddl, message_stickers_ddl))
}

fn apply(pool: &MySqlPool) -> MigrationFuture<'_> {
    Box::pin(async move {
        for (column, ddl) in [
            ("splash", CHECKSUM_INPUTS[0]),
            ("splash_width", CHECKSUM_INPUTS[1]),
            ("splash_height", CHECKSUM_INPUTS[2]),
            ("splash_card_alignment", CHECKSUM_INPUTS[3]),
            ("embed_splash", CHECKSUM_INPUTS[4]),
            ("embed_splash_width", CHECKSUM_INPUTS[5]),
            ("embed_splash_height", CHECKSUM_INPUTS[6]),
        ] {
            ensure_column(pool, "guilds", column, ddl).await?;
        }

        for (column, ddl) in [
            ("avatar", CHECKSUM_INPUTS[7]),
            ("banner", CHECKSUM_INPUTS[8]),
            ("accent_color", CHECKSUM_INPUTS[9]),
        ] {
            ensure_column(pool, "guild_members", column, ddl).await?;
        }

        let guilds_coll = column_charset_and_collation(pool, "guilds", "id").await?;
        let users_coll = column_charset_and_collation(pool, "users", "id").await?;
        let messages_coll = column_charset_and_collation(pool, "messages", "id").await?;
        let (guild_stickers_ddl, message_stickers_ddl) = build_sticker_tables_ddl(
            (&guilds_coll.0, &guilds_coll.1),
            (&users_coll.0, &users_coll.1),
            (&messages_coll.0, &messages_coll.1),
        )?;

        sqlx::query(&guild_stickers_ddl).execute(pool).await?;
        sqlx::query(&message_stickers_ddl).execute(pool).await?;

        Ok(())
    })
}

pub(in crate::db::migrations) const MIGRATION: Migration = Migration {
    version: 2,
    name: "media_stickers_splashes_member_profiles",
    checksum_inputs: CHECKSUM_INPUTS,
    apply,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sticker_ddl_matches_parent_pk_collation() {
        let (gs, ms) = build_sticker_tables_ddl(
            ("utf8mb4", "utf8mb4_0900_ai_ci"),
            ("utf8mb4", "utf8mb4_0900_ai_ci"),
            ("utf8mb4", "utf8mb4_0900_ai_ci"),
        )
        .unwrap();
        assert!(
            gs.contains("guild_id VARCHAR(20) CHARACTER SET utf8mb4 COLLATE utf8mb4_0900_ai_ci")
        );
        assert!(
            gs.contains("creator_id VARCHAR(20) CHARACTER SET utf8mb4 COLLATE utf8mb4_0900_ai_ci")
        );
        assert!(gs.contains("COLLATE=utf8mb4_0900_ai_ci"));
        assert!(
            ms.contains("message_id VARCHAR(20) CHARACTER SET utf8mb4 COLLATE utf8mb4_0900_ai_ci")
        );
        assert!(
            ms.contains("sticker_id VARCHAR(20) CHARACTER SET utf8mb4 COLLATE utf8mb4_0900_ai_ci")
        );
        assert!(
            build_sticker_tables_ddl(
                ("utf8mb4", "bad;collation"),
                ("utf8mb4", "utf8mb4_unicode_ci"),
                ("utf8mb4", "utf8mb4_unicode_ci"),
            )
            .is_err()
        );
    }
}
