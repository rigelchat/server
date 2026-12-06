use sqlx::mysql::MySqlPool;

use crate::db::migrations::helpers::{column_charset_and_collation, validate_sql_identifier};
use crate::db::migrations::{Migration, MigrationFuture};

const MESSAGE_ATTACHMENTS_DDL: &str = r#"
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

const CHECKSUM_INPUTS: &[&str] = &[MESSAGE_ATTACHMENTS_DDL];

fn build_attachments_table_ddl(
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

fn apply(pool: &MySqlPool) -> MigrationFuture<'_> {
    Box::pin(async move {
        let messages_coll = column_charset_and_collation(pool, "messages", "id").await?;
        let channels_coll = column_charset_and_collation(pool, "channels", "id").await?;
        let ddl = build_attachments_table_ddl(
            (&messages_coll.0, &messages_coll.1),
            (&channels_coll.0, &channels_coll.1),
        )?;
        sqlx::query(&ddl).execute(pool).await?;
        Ok(())
    })
}

pub(in crate::db::migrations) const MIGRATION: Migration = Migration {
    version: 3,
    name: "message_attachments",
    checksum_inputs: CHECKSUM_INPUTS,
    apply,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachments_ddl_matches_parent_pk_collation() {
        let ddl = build_attachments_table_ddl(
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
            build_attachments_table_ddl(("utf8mb4", "bad;coll"), ("utf8mb4", "utf8mb4_unicode_ci"))
                .is_err()
        );
    }
}
