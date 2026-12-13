use sqlx::mysql::MySqlPool;

use crate::db::migrations::{Migration, MigrationFuture};

const INITIAL_SCHEMA_STATEMENTS: &[&str] = &[
    r#"
    CREATE TABLE IF NOT EXISTS users (
        id VARCHAR(20) NOT NULL PRIMARY KEY,
        created_at BIGINT UNSIGNED NOT NULL,
        bot BOOLEAN NOT NULL DEFAULT FALSE,
        public_flags INT UNSIGNED NOT NULL DEFAULT 0,
        username VARCHAR(32) COLLATE utf8mb4_unicode_ci NOT NULL UNIQUE,
        email VARCHAR(255) COLLATE utf8mb4_unicode_ci DEFAULT NULL UNIQUE,
        verified BOOLEAN NOT NULL DEFAULT TRUE,
        password_hash VARCHAR(255) DEFAULT NULL,
        global_name VARCHAR(32) DEFAULT NULL,
        discriminator VARCHAR(4) NOT NULL DEFAULT '0000',
        avatar VARCHAR(255) DEFAULT NULL,
        avatar_color INT UNSIGNED DEFAULT NULL,
        banner VARCHAR(255) DEFAULT NULL,
        banner_color INT UNSIGNED DEFAULT NULL,
        premium_flags INT UNSIGNED NOT NULL DEFAULT 0,
        premium_since BIGINT UNSIGNED DEFAULT NULL,
        hidden_profile_badges TEXT DEFAULT NULL
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci
    "#,
    r#"
    CREATE TABLE IF NOT EXISTS user_profiles (
        id VARCHAR(20) NOT NULL PRIMARY KEY,
        bio VARCHAR(320) DEFAULT NULL,
        pronouns VARCHAR(40) DEFAULT NULL,
        accent_color INT UNSIGNED DEFAULT NULL,
        theme_color_primary INT UNSIGNED DEFAULT NULL,
        theme_color_secondary INT UNSIGNED DEFAULT NULL,
        FOREIGN KEY (id) REFERENCES users(id) ON DELETE CASCADE
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci
    "#,
    r#"
    CREATE TABLE IF NOT EXISTS user_settings (
        id VARCHAR(20) NOT NULL PRIMARY KEY,
        status VARCHAR(16) NOT NULL DEFAULT 'online',
        afk_timeout INT UNSIGNED NOT NULL DEFAULT 600,
        locale VARCHAR(16) NOT NULL DEFAULT 'en-US',
        theme VARCHAR(16) NOT NULL DEFAULT 'dark',
        background_gradient_preset VARCHAR(32) DEFAULT NULL,
        developer_mode BOOLEAN NOT NULL DEFAULT FALSE,
        synced_preferences TEXT DEFAULT NULL,
        extra_settings TEXT DEFAULT NULL,
        FOREIGN KEY (id) REFERENCES users(id) ON DELETE CASCADE
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci
    "#,
    r#"
    CREATE TABLE IF NOT EXISTS user_sessions (
        id VARCHAR(36) NOT NULL PRIMARY KEY,
        created_at BIGINT UNSIGNED NOT NULL,
        last_used_at BIGINT UNSIGNED DEFAULT NULL,
        user_id VARCHAR(20) NOT NULL,
        os TEXT DEFAULT NULL,
        platform TEXT DEFAULT NULL,
        country_code VARCHAR(2) DEFAULT NULL,
        FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci
    "#,
    r#"
    CREATE TABLE IF NOT EXISTS guilds (
        id VARCHAR(20) NOT NULL PRIMARY KEY,
        created_at BIGINT UNSIGNED NOT NULL,
        owner_id VARCHAR(20) NOT NULL,
        name VARCHAR(100) NOT NULL,
        icon VARCHAR(255) DEFAULT NULL,
        banner VARCHAR(255) DEFAULT NULL,
        banner_width INT UNSIGNED DEFAULT NULL,
        banner_height INT UNSIGNED DEFAULT NULL,
        description VARCHAR(300) DEFAULT NULL,
        rules_channel_id VARCHAR(20) DEFAULT NULL,
        vanity_url_code VARCHAR(20) DEFAULT NULL UNIQUE,
        afk_channel_id VARCHAR(20) DEFAULT NULL,
        afk_timeout INT UNSIGNED NOT NULL DEFAULT 300,
        system_channel_id VARCHAR(20) DEFAULT NULL,
        system_channel_flags INT UNSIGNED NOT NULL DEFAULT 0,
        discoverable BOOLEAN NOT NULL DEFAULT FALSE,
        verification_level TINYINT UNSIGNED NOT NULL DEFAULT 0,
        default_message_notifications TINYINT UNSIGNED NOT NULL DEFAULT 0,
        explicit_content_filter TINYINT UNSIGNED NOT NULL DEFAULT 0,
        nsfw BOOLEAN NOT NULL DEFAULT FALSE,
        feature_flags INT UNSIGNED NOT NULL DEFAULT 0,
        INDEX idx_guilds_discoverable (discoverable)
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci
    "#,
    r#"
    CREATE TABLE IF NOT EXISTS guild_emojis (
        id VARCHAR(20) NOT NULL PRIMARY KEY,
        id_num BIGINT UNSIGNED GENERATED ALWAYS AS (CAST(id AS UNSIGNED)) VIRTUAL,
        guild_id VARCHAR(20) NOT NULL,
        name VARCHAR(32) NOT NULL,
        animated BOOLEAN NOT NULL DEFAULT FALSE,
        creator_id VARCHAR(20) DEFAULT NULL,
        created_at BIGINT UNSIGNED NOT NULL,
        INDEX idx_guild_emojis_guild_idnum (guild_id, id_num),
        FOREIGN KEY (guild_id) REFERENCES guilds(id) ON DELETE CASCADE,
        FOREIGN KEY (creator_id) REFERENCES users(id) ON DELETE SET NULL
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci
    "#,
    r#"
    CREATE TABLE IF NOT EXISTS roles (
        id VARCHAR(20) NOT NULL PRIMARY KEY,
        guild_id VARCHAR(20) NOT NULL,
        position INT UNSIGNED NOT NULL,
        name VARCHAR(100) NOT NULL,
        color INT UNSIGNED NOT NULL DEFAULT 0,
        hoist_position INT DEFAULT NULL,
        icon VARCHAR(255) DEFAULT NULL,
        unicode_emoji VARCHAR(32) DEFAULT NULL,
        hoist BOOLEAN NOT NULL DEFAULT FALSE,
        mentionable BOOLEAN NOT NULL DEFAULT FALSE,
        permissions BIGINT UNSIGNED NOT NULL DEFAULT 0,
        INDEX idx_roles_guild_pos (guild_id, position),
        FOREIGN KEY (guild_id) REFERENCES guilds(id) ON DELETE CASCADE
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci
    "#,
    r#"
    CREATE TABLE IF NOT EXISTS channels (
        id VARCHAR(20) NOT NULL PRIMARY KEY,
        type INT UNSIGNED NOT NULL,
        position INT UNSIGNED NOT NULL,
        guild_id VARCHAR(20) NOT NULL,
        parent_id VARCHAR(20) DEFAULT NULL,
        name TEXT NOT NULL,
        last_message_id VARCHAR(20) DEFAULT NULL,
        last_pin_timestamp BIGINT UNSIGNED DEFAULT NULL,
        topic TEXT DEFAULT NULL,
        url VARCHAR(2048) DEFAULT NULL,
        nsfw BOOLEAN NOT NULL DEFAULT FALSE,
        nsfw_override BOOLEAN DEFAULT NULL,
        content_warning_level TINYINT UNSIGNED NOT NULL DEFAULT 0,
        content_warning_text VARCHAR(200) DEFAULT NULL,
        rate_limit_per_user INT UNSIGNED NOT NULL DEFAULT 0,
        flags INT UNSIGNED NOT NULL DEFAULT 0,
        default_auto_archive_duration INT UNSIGNED DEFAULT NULL,
        default_thread_rate_limit_per_user INT UNSIGNED NOT NULL DEFAULT 0,
        default_reaction_emoji_id VARCHAR(20) DEFAULT NULL,
        default_reaction_emoji_name VARCHAR(64) DEFAULT NULL,
        default_sort_order TINYINT UNSIGNED DEFAULT NULL,
        default_forum_layout TINYINT UNSIGNED NOT NULL DEFAULT 0,
        default_tag_setting VARCHAR(16) NOT NULL DEFAULT 'match_some',
        bitrate INT UNSIGNED DEFAULT NULL,
        user_limit INT UNSIGNED DEFAULT NULL,
        voice_connection_limit INT UNSIGNED DEFAULT NULL,
        INDEX idx_channels_guild_pos (guild_id, position),
        INDEX idx_channels_guild_parent (guild_id, parent_id),
        FOREIGN KEY (guild_id) REFERENCES guilds(id) ON DELETE CASCADE,
        FOREIGN KEY (parent_id) REFERENCES channels(id) ON DELETE SET NULL
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci
    "#,
    r#"
    CREATE TABLE IF NOT EXISTS forum_tags (
        id VARCHAR(20) NOT NULL PRIMARY KEY,
        channel_id VARCHAR(20) NOT NULL,
        position INT UNSIGNED NOT NULL DEFAULT 0,
        name VARCHAR(50) CHARACTER SET utf8mb4 COLLATE utf8mb4_bin NOT NULL,
        moderated BOOLEAN NOT NULL DEFAULT FALSE,
        emoji_id VARCHAR(20) DEFAULT NULL,
        emoji_name VARCHAR(64) DEFAULT NULL,
        UNIQUE KEY uq_forum_tags_channel_name (channel_id, name),
        INDEX idx_forum_tags_channel_pos (channel_id, position),
        FOREIGN KEY (channel_id) REFERENCES channels(id) ON DELETE CASCADE
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci
    "#,
    r#"
    CREATE TABLE IF NOT EXISTS channel_threads (
        channel_id VARCHAR(20) NOT NULL PRIMARY KEY,
        guild_id VARCHAR(20) NOT NULL,
        parent_id VARCHAR(20) NOT NULL,
        owner_id VARCHAR(20) NOT NULL,
        started_from_message BOOLEAN NOT NULL DEFAULT FALSE,
        archived BOOLEAN NOT NULL DEFAULT FALSE,
        auto_archive_duration INT UNSIGNED NOT NULL DEFAULT 4320,
        archive_timestamp BIGINT UNSIGNED NOT NULL,
        locked BOOLEAN NOT NULL DEFAULT FALSE,
        invitable BOOLEAN DEFAULT NULL,
        create_timestamp BIGINT UNSIGNED NOT NULL,
        message_count INT UNSIGNED NOT NULL DEFAULT 0,
        total_message_sent INT UNSIGNED NOT NULL DEFAULT 0,
        member_count INT UNSIGNED NOT NULL DEFAULT 0,
        INDEX idx_channel_threads_guild_archived (guild_id, archived),
        INDEX idx_channel_threads_parent_archived (parent_id, archived, archive_timestamp),
        INDEX idx_channel_threads_parent_owner_ts (parent_id, owner_id, create_timestamp),
        FOREIGN KEY (channel_id) REFERENCES channels(id) ON DELETE CASCADE,
        FOREIGN KEY (guild_id) REFERENCES guilds(id) ON DELETE CASCADE
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci
    "#,
    r#"
    CREATE TABLE IF NOT EXISTS thread_applied_tags (
        thread_id VARCHAR(20) NOT NULL,
        tag_id VARCHAR(20) NOT NULL,
        position INT UNSIGNED NOT NULL DEFAULT 0,
        PRIMARY KEY (thread_id, tag_id),
        FOREIGN KEY (thread_id) REFERENCES channels(id) ON DELETE CASCADE,
        FOREIGN KEY (tag_id) REFERENCES forum_tags(id) ON DELETE CASCADE
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci
    "#,
    r#"
    CREATE TABLE IF NOT EXISTS thread_members (
        thread_id VARCHAR(20) NOT NULL,
        user_id VARCHAR(20) NOT NULL,
        join_timestamp BIGINT UNSIGNED NOT NULL,
        flags INT UNSIGNED NOT NULL DEFAULT 0,
        muted BOOLEAN NOT NULL DEFAULT FALSE,
        mute_config TEXT DEFAULT NULL,
        PRIMARY KEY (thread_id, user_id),
        INDEX idx_thread_members_user (user_id),
        INDEX idx_thread_members_thread_join (thread_id, join_timestamp),
        FOREIGN KEY (thread_id) REFERENCES channels(id) ON DELETE CASCADE,
        FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci
    "#,
    r#"
    CREATE TABLE IF NOT EXISTS channel_permission_overwrites (
        type INT UNSIGNED NOT NULL,
        channel_id VARCHAR(20) NOT NULL,
        target_id VARCHAR(20) NOT NULL,
        `allow` BIGINT UNSIGNED NOT NULL DEFAULT 0,
        `deny` BIGINT UNSIGNED NOT NULL DEFAULT 0,
        PRIMARY KEY (channel_id, target_id),
        FOREIGN KEY (channel_id) REFERENCES channels(id) ON DELETE CASCADE
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci
    "#,
    r#"
    CREATE TABLE IF NOT EXISTS guild_members (
        joined_at BIGINT UNSIGNED NOT NULL,
        guild_id VARCHAR(20) NOT NULL,
        user_id VARCHAR(20) NOT NULL,
        nick VARCHAR(32) DEFAULT NULL,
        communication_disabled_until BIGINT UNSIGNED DEFAULT NULL,
        join_source_type TINYINT UNSIGNED DEFAULT NULL,
        source_invite_code VARCHAR(16) DEFAULT NULL,
        inviter_id VARCHAR(20) DEFAULT NULL,
        PRIMARY KEY (guild_id, user_id),
        INDEX idx_guild_members_guild_joined (guild_id, joined_at),
        FOREIGN KEY (guild_id) REFERENCES guilds(id) ON DELETE CASCADE,
        FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci
    "#,
    r#"
    CREATE TABLE IF NOT EXISTS guild_member_roles (
        guild_id VARCHAR(20) NOT NULL,
        user_id VARCHAR(20) NOT NULL,
        role_id VARCHAR(20) NOT NULL,
        PRIMARY KEY (guild_id, user_id, role_id),
        FOREIGN KEY (guild_id, user_id) REFERENCES guild_members(guild_id, user_id) ON DELETE CASCADE,
        FOREIGN KEY (role_id) REFERENCES roles(id) ON DELETE CASCADE
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci
    "#,
    r#"
    CREATE TABLE IF NOT EXISTS guild_bans (
        id VARCHAR(20) NOT NULL PRIMARY KEY,
        banned_at BIGINT UNSIGNED NOT NULL,
        guild_id VARCHAR(20) NOT NULL,
        user_id VARCHAR(20) NOT NULL,
        moderator_id VARCHAR(20) NOT NULL DEFAULT '0',
        expires_at BIGINT UNSIGNED DEFAULT NULL,
        reason TEXT DEFAULT NULL,
        INDEX idx_guild_bans_guild_expires (guild_id, expires_at),
        FOREIGN KEY (guild_id) REFERENCES guilds(id) ON DELETE CASCADE,
        UNIQUE (guild_id, user_id)
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci
    "#,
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
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci
    "#,
    r#"
    CREATE TABLE IF NOT EXISTS messages (
        id VARCHAR(20) NOT NULL PRIMARY KEY,
        id_num BIGINT UNSIGNED GENERATED ALWAYS AS (CAST(id AS UNSIGNED)) VIRTUAL,
        timestamp BIGINT UNSIGNED NOT NULL,
        edited_timestamp BIGINT UNSIGNED DEFAULT NULL,
        channel_id VARCHAR(20) NOT NULL,
        author_id VARCHAR(20) NOT NULL,
        type INT UNSIGNED NOT NULL DEFAULT 0,
        flags INT UNSIGNED NOT NULL DEFAULT 0,
        mention_everyone BOOLEAN NOT NULL DEFAULT FALSE,
        referenced_message_id VARCHAR(20) DEFAULT NULL,
        referenced_channel_id VARCHAR(20) DEFAULT NULL,
        referenced_guild_id VARCHAR(20) DEFAULT NULL,
        reference_type TINYINT UNSIGNED DEFAULT NULL,
        content TEXT DEFAULT NULL,
        INDEX idx_messages_channel_ts (channel_id, timestamp),
        INDEX idx_messages_channel_author_ts (channel_id, author_id, timestamp),
        INDEX idx_messages_author_ts (author_id, timestamp),
        INDEX idx_messages_timestamp (timestamp),
        INDEX idx_messages_channel_idnum (channel_id, id_num),
        FOREIGN KEY (channel_id) REFERENCES channels(id) ON DELETE CASCADE,
        FOREIGN KEY (author_id) REFERENCES users(id) ON DELETE CASCADE
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci
    "#,
    r#"
    CREATE TABLE IF NOT EXISTS message_mentions (
        message_id VARCHAR(20) NOT NULL,
        user_id VARCHAR(20) NOT NULL,
        PRIMARY KEY (message_id, user_id),
        INDEX idx_message_mentions_user (user_id),
        FOREIGN KEY (message_id) REFERENCES messages(id) ON DELETE CASCADE,
        FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci
    "#,
    r#"
    CREATE TABLE IF NOT EXISTS message_mention_roles (
        message_id VARCHAR(20) NOT NULL,
        role_id VARCHAR(20) NOT NULL,
        PRIMARY KEY (message_id, role_id),
        FOREIGN KEY (message_id) REFERENCES messages(id) ON DELETE CASCADE,
        FOREIGN KEY (role_id) REFERENCES roles(id) ON DELETE CASCADE
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci
    "#,
    r#"
    CREATE TABLE IF NOT EXISTS read_states (
        user_id VARCHAR(20) NOT NULL,
        channel_id VARCHAR(20) NOT NULL,
        last_message_id VARCHAR(20) DEFAULT NULL,
        last_pin_timestamp BIGINT UNSIGNED DEFAULT NULL,
        mention_count INT UNSIGNED NOT NULL DEFAULT 0,
        PRIMARY KEY (user_id, channel_id),
        INDEX idx_read_states_channel (channel_id),
        FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE,
        FOREIGN KEY (channel_id) REFERENCES channels(id) ON DELETE CASCADE
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci
    "#,
    r#"
    CREATE TABLE IF NOT EXISTS invites (
        code VARCHAR(16) NOT NULL PRIMARY KEY,
        guild_id VARCHAR(20) NOT NULL,
        channel_id VARCHAR(20) NOT NULL,
        inviter_id VARCHAR(20) NOT NULL,
        uses INT UNSIGNED NOT NULL DEFAULT 0,
        max_uses INT UNSIGNED NOT NULL DEFAULT 0,
        created_at BIGINT UNSIGNED NOT NULL,
        expires_at BIGINT UNSIGNED DEFAULT NULL,
        INDEX idx_invites_guild_created (guild_id, created_at),
        INDEX idx_invites_channel_created (channel_id, created_at),
        FOREIGN KEY (guild_id) REFERENCES guilds(id) ON DELETE CASCADE,
        FOREIGN KEY (channel_id) REFERENCES channels(id) ON DELETE CASCADE,
        FOREIGN KEY (inviter_id) REFERENCES users(id) ON DELETE CASCADE
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci
    "#,
    r#"
    CREATE TABLE IF NOT EXISTS discovery_applications (
        guild_id VARCHAR(20) NOT NULL PRIMARY KEY,
        status VARCHAR(16) NOT NULL DEFAULT 'pending',
        description VARCHAR(300) NOT NULL,
        category_type TINYINT UNSIGNED NOT NULL DEFAULT 8,
        primary_language VARCHAR(16) NOT NULL DEFAULT 'en-US',
        applied_at BIGINT UNSIGNED NOT NULL,
        reviewed_at BIGINT UNSIGNED DEFAULT NULL,
        review_reason TEXT DEFAULT NULL,
        removed_at BIGINT UNSIGNED DEFAULT NULL,
        removal_reason TEXT DEFAULT NULL,
        INDEX idx_discovery_apps_status_cat (status, category_type),
        INDEX idx_discovery_apps_status_lang (status, primary_language),
        FOREIGN KEY (guild_id) REFERENCES guilds(id) ON DELETE CASCADE
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci
    "#,
    r#"
    CREATE TABLE IF NOT EXISTS discovery_application_tags (
        guild_id VARCHAR(20) NOT NULL,
        tag VARCHAR(30) CHARACTER SET utf8mb4 COLLATE utf8mb4_bin NOT NULL,
        position TINYINT UNSIGNED NOT NULL DEFAULT 0,
        PRIMARY KEY (guild_id, tag),
        INDEX idx_discovery_tags_tag (tag),
        FOREIGN KEY (guild_id) REFERENCES discovery_applications(guild_id) ON DELETE CASCADE
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci
    "#,
    r#"
    CREATE TABLE IF NOT EXISTS instance_settings (
        setting_key VARCHAR(64) NOT NULL PRIMARY KEY,
        setting_value VARCHAR(2048) DEFAULT NULL,
        updated_at BIGINT UNSIGNED NOT NULL
    ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci
    "#,
    "INSERT IGNORE INTO instance_settings (setting_key, setting_value, updated_at) VALUES ('_version', '1', 0)",
];

fn apply(pool: &MySqlPool) -> MigrationFuture<'_> {
    Box::pin(async move {
        for stmt in INITIAL_SCHEMA_STATEMENTS {
            sqlx::query(stmt).execute(pool).await?;
        }
        Ok(())
    })
}

pub(in crate::db::migrations) const MIGRATION: Migration = Migration {
    version: 0,
    name: "initial_schema",
    checksum_inputs: INITIAL_SCHEMA_STATEMENTS,
    apply,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_schema_statements_are_non_empty_and_cover_core_tables() {
        assert!(!INITIAL_SCHEMA_STATEMENTS.is_empty());
        for stmt in INITIAL_SCHEMA_STATEMENTS {
            assert!(!stmt.trim().is_empty());
        }
        let combined = INITIAL_SCHEMA_STATEMENTS.join("\n");
        for table in [
            "users",
            "guilds",
            "guild_emojis",
            "channels",
            "messages",
            "instance_settings",
        ] {
            assert!(
                combined.contains(&format!("CREATE TABLE IF NOT EXISTS {table}")),
                "missing table {table}"
            );
        }
    }
}
