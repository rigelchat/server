use sqlx::mysql::MySqlPool;

use super::helpers::{
    column_charset_and_collation, drop_index_if_exists, ensure_column, ensure_index,
    validate_sql_identifier,
};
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

const V2_GUILD_STICKERS_DDL: &str = r#"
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

const V2_MESSAGE_STICKERS_DDL: &str = r#"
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

const V2_CHECKSUM_INPUTS: &[&str] = &[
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
    V2_GUILD_STICKERS_DDL,
    V2_MESSAGE_STICKERS_DDL,
];

fn build_v2_sticker_tables_ddl(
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

fn apply_media_stickers_splashes_member_profiles(pool: &MySqlPool) -> MigrationFuture<'_> {
    Box::pin(async move {
        for (column, ddl) in [
            ("splash", V2_CHECKSUM_INPUTS[0]),
            ("splash_width", V2_CHECKSUM_INPUTS[1]),
            ("splash_height", V2_CHECKSUM_INPUTS[2]),
            ("splash_card_alignment", V2_CHECKSUM_INPUTS[3]),
            ("embed_splash", V2_CHECKSUM_INPUTS[4]),
            ("embed_splash_width", V2_CHECKSUM_INPUTS[5]),
            ("embed_splash_height", V2_CHECKSUM_INPUTS[6]),
        ] {
            ensure_column(pool, "guilds", column, ddl).await?;
        }

        for (column, ddl) in [
            ("avatar", V2_CHECKSUM_INPUTS[7]),
            ("banner", V2_CHECKSUM_INPUTS[8]),
            ("accent_color", V2_CHECKSUM_INPUTS[9]),
        ] {
            ensure_column(pool, "guild_members", column, ddl).await?;
        }

        let guilds_coll = column_charset_and_collation(pool, "guilds", "id").await?;
        let users_coll = column_charset_and_collation(pool, "users", "id").await?;
        let messages_coll = column_charset_and_collation(pool, "messages", "id").await?;
        let (guild_stickers_ddl, message_stickers_ddl) = build_v2_sticker_tables_ddl(
            (&guilds_coll.0, &guilds_coll.1),
            (&users_coll.0, &users_coll.1),
            (&messages_coll.0, &messages_coll.1),
        )?;

        sqlx::query(&guild_stickers_ddl).execute(pool).await?;
        sqlx::query(&message_stickers_ddl).execute(pool).await?;

        Ok(())
    })
}

const V3_MESSAGE_ATTACHMENTS_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS message_attachments (
    id VARCHAR(20) NOT NULL PRIMARY KEY,
    message_id VARCHAR(20) NOT NULL,
    channel_id VARCHAR(20) NOT NULL,
    position TINYINT UNSIGNED NOT NULL DEFAULT 0,
    filename VARCHAR(255) NOT NULL,
    title VARCHAR(255) DEFAULT NULL,
    description VARCHAR(1024) DEFAULT NULL,
    content_type VARCHAR(128) DEFAULT NULL,
    content_hash CHAR(64) DEFAULT NULL,
    size BIGINT UNSIGNED NOT NULL,
    width INT UNSIGNED DEFAULT NULL,
    height INT UNSIGNED DEFAULT NULL,
    flags INT UNSIGNED NOT NULL DEFAULT 0,
    duration DOUBLE DEFAULT NULL,
    waveform TEXT DEFAULT NULL,
    nsfw BOOLEAN NOT NULL DEFAULT FALSE,
    created_at BIGINT UNSIGNED NOT NULL,
    INDEX idx_message_attachments_msg_pos (message_id, position),
    INDEX idx_message_attachments_channel (channel_id),
    FOREIGN KEY (message_id) REFERENCES messages(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci
"#;

const V3_CHECKSUM_INPUTS: &[&str] = &[V3_MESSAGE_ATTACHMENTS_DDL];

fn build_v3_attachments_table_ddl(
    (messages_cs, messages_coll): (&str, &str),
    (channels_cs, channels_coll): (&str, &str),
) -> Result<String, sqlx::Error> {
    let messages_cs = validate_sql_identifier(messages_cs)?;
    let messages_coll = validate_sql_identifier(messages_coll)?;
    let channels_cs = validate_sql_identifier(channels_cs)?;
    let channels_coll = validate_sql_identifier(channels_coll)?;

    Ok(format!(
        r#"
CREATE TABLE IF NOT EXISTS message_attachments (
    id VARCHAR(20) NOT NULL PRIMARY KEY,
    message_id VARCHAR(20) CHARACTER SET {messages_cs} COLLATE {messages_coll} NOT NULL,
    channel_id VARCHAR(20) CHARACTER SET {channels_cs} COLLATE {channels_coll} NOT NULL,
    position TINYINT UNSIGNED NOT NULL DEFAULT 0,
    filename VARCHAR(255) NOT NULL,
    title VARCHAR(255) DEFAULT NULL,
    description VARCHAR(1024) DEFAULT NULL,
    content_type VARCHAR(128) DEFAULT NULL,
    content_hash CHAR(64) DEFAULT NULL,
    size BIGINT UNSIGNED NOT NULL,
    width INT UNSIGNED DEFAULT NULL,
    height INT UNSIGNED DEFAULT NULL,
    flags INT UNSIGNED NOT NULL DEFAULT 0,
    duration DOUBLE DEFAULT NULL,
    waveform TEXT DEFAULT NULL,
    nsfw BOOLEAN NOT NULL DEFAULT FALSE,
    created_at BIGINT UNSIGNED NOT NULL,
    INDEX idx_message_attachments_msg_pos (message_id, position),
    INDEX idx_message_attachments_channel (channel_id),
    FOREIGN KEY (message_id) REFERENCES messages(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET={messages_cs} COLLATE={messages_coll}
"#
    ))
}

fn apply_message_attachments(pool: &MySqlPool) -> MigrationFuture<'_> {
    Box::pin(async move {
        let messages_coll = column_charset_and_collation(pool, "messages", "id").await?;
        let channels_coll = column_charset_and_collation(pool, "channels", "id").await?;
        let ddl = build_v3_attachments_table_ddl(
            (&messages_coll.0, &messages_coll.1),
            (&channels_coll.0, &channels_coll.1),
        )?;
        sqlx::query(&ddl).execute(pool).await?;
        Ok(())
    })
}

const V4_APPLICATIONS_DDL: &str = r#"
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

const V4_CHECKSUM_INPUTS: &[&str] = &[
    "ALTER TABLE users ADD COLUMN deleted BOOLEAN NOT NULL DEFAULT FALSE AFTER bot",
    "ALTER TABLE users ADD INDEX idx_users_deleted (deleted)",
    V4_APPLICATIONS_DDL,
];

fn build_v4_applications_table_ddl(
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

fn apply_applications_and_soft_delete_users(pool: &MySqlPool) -> MigrationFuture<'_> {
    Box::pin(async move {
        ensure_column(pool, "users", "deleted", V4_CHECKSUM_INPUTS[0]).await?;
        ensure_index(pool, "users", "idx_users_deleted", V4_CHECKSUM_INPUTS[1]).await?;

        let users_coll = column_charset_and_collation(pool, "users", "id").await?;
        let ddl = build_v4_applications_table_ddl((&users_coll.0, &users_coll.1))?;
        sqlx::query(&ddl).execute(pool).await?;
        Ok(())
    })
}

const V5_CHECKSUM_INPUTS: &[&str] =
    &["ALTER TABLE user_profiles MODIFY COLUMN bio VARCHAR(1024) DEFAULT NULL"];

fn apply_expand_user_profile_bio(pool: &MySqlPool) -> MigrationFuture<'_> {
    Box::pin(async move {
        let (cs, coll) = column_charset_and_collation(pool, "user_profiles", "bio").await?;
        let cs = validate_sql_identifier(&cs)?;
        let coll = validate_sql_identifier(&coll)?;
        let sql = format!(
            "ALTER TABLE user_profiles MODIFY COLUMN bio VARCHAR(1024) CHARACTER SET {cs} COLLATE {coll} DEFAULT NULL"
        );
        sqlx::query(&sql).execute(pool).await?;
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
    Migration {
        version: 2,
        name: "media_stickers_splashes_member_profiles",
        checksum_inputs: V2_CHECKSUM_INPUTS,
        apply: apply_media_stickers_splashes_member_profiles,
    },
    Migration {
        version: 3,
        name: "message_attachments",
        checksum_inputs: V3_CHECKSUM_INPUTS,
        apply: apply_message_attachments,
    },
    Migration {
        version: 4,
        name: "applications_and_soft_delete_users",
        checksum_inputs: V4_CHECKSUM_INPUTS,
        apply: apply_applications_and_soft_delete_users,
    },
    Migration {
        version: 5,
        name: "expand_user_profile_bio",
        checksum_inputs: V5_CHECKSUM_INPUTS,
        apply: apply_expand_user_profile_bio,
    },
];

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::db::migrations::validate_and_plan;

    #[test]
    fn registry_starts_at_v0_with_valid_checksum_and_metadata() {
        assert_eq!(MIGRATIONS.len(), 6);
        assert_eq!(MIGRATIONS[0].version, 0);
        assert_eq!(MIGRATIONS[0].name, "initial_schema");
        assert_eq!(MIGRATIONS[1].version, 1);
        assert_eq!(MIGRATIONS[1].name, "username_discriminator_unique");
        assert_eq!(MIGRATIONS[2].version, 2);
        assert_eq!(
            MIGRATIONS[2].name,
            "media_stickers_splashes_member_profiles"
        );
        assert_eq!(MIGRATIONS[3].version, 3);
        assert_eq!(MIGRATIONS[3].name, "message_attachments");
        assert_eq!(MIGRATIONS[4].version, 4);
        assert_eq!(MIGRATIONS[4].name, "applications_and_soft_delete_users");
        assert_eq!(MIGRATIONS[5].version, 5);
        assert_eq!(MIGRATIONS[5].name, "expand_user_profile_bio");
        let plan = validate_and_plan(MIGRATIONS, &BTreeMap::new()).unwrap();
        assert_eq!(plan.len(), 6);
        for (idx, m) in plan.iter().enumerate() {
            assert_eq!(m.version, idx as u32);
            assert_eq!(m.checksum().len(), 64);
        }
    }

    #[test]
    fn v4_applications_ddl_matches_users_pk_collation() {
        let ddl = build_v4_applications_table_ddl(("utf8mb4", "utf8mb4_0900_ai_ci")).unwrap();
        assert!(ddl.contains(
            "owner_id VARCHAR(20) CHARACTER SET utf8mb4 COLLATE utf8mb4_0900_ai_ci NOT NULL"
        ));
        assert!(ddl.contains(
            "bot_user_id VARCHAR(20) CHARACTER SET utf8mb4 COLLATE utf8mb4_0900_ai_ci DEFAULT NULL"
        ));
        assert!(ddl.contains("COLLATE=utf8mb4_0900_ai_ci"));
        assert!(build_v4_applications_table_ddl(("utf8mb4", "bad;coll")).is_err());
    }

    #[test]
    fn v3_attachments_ddl_matches_parent_pk_collation() {
        let ddl = build_v3_attachments_table_ddl(
            ("utf8mb4", "utf8mb4_0900_ai_ci"),
            ("utf8mb4", "utf8mb4_0900_ai_ci"),
        )
        .unwrap();
        assert!(ddl.contains(
            "message_id VARCHAR(20) CHARACTER SET utf8mb4 COLLATE utf8mb4_0900_ai_ci NOT NULL"
        ));
        assert!(ddl.contains(
            "channel_id VARCHAR(20) CHARACTER SET utf8mb4 COLLATE utf8mb4_0900_ai_ci NOT NULL"
        ));
        assert!(ddl.contains("COLLATE=utf8mb4_0900_ai_ci"));
        assert!(
            build_v3_attachments_table_ddl(
                ("utf8mb4", "bad;coll"),
                ("utf8mb4", "utf8mb4_unicode_ci")
            )
            .is_err()
        );
    }

    #[test]
    fn v2_sticker_ddl_matches_parent_pk_collation() {
        let (gs, ms) = build_v2_sticker_tables_ddl(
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
            build_v2_sticker_tables_ddl(
                ("utf8mb4", "bad;collation"),
                ("utf8mb4", "utf8mb4_unicode_ci"),
                ("utf8mb4", "utf8mb4_unicode_ci"),
            )
            .is_err()
        );
    }
}
