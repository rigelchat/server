pub mod guild_detail;
pub mod guilds;
pub mod live_sync;
pub mod settings;
pub mod system;
pub mod users;

use chrono::Utc;
use sqlx::{FromRow, mysql::MySqlPool};

use crate::constants::limits::SESSION_TTL_MS;
use crate::db;
use crate::error::AppError;
use crate::settings::SettingsStore;

#[derive(Debug, Clone, FromRow)]
pub struct RecentUserSummary {
    pub id: String,
    pub username: String,
    pub bot: bool,
    pub public_flags: u32,
    pub created_at: u64,
}

impl RecentUserSummary {
    pub fn is_staff(&self) -> bool {
        crate::constants::flags::UserFlags::from_bits_truncate(self.public_flags)
            .contains(crate::constants::flags::UserFlags::STAFF)
    }
}

#[derive(Debug, Clone, FromRow)]
pub struct RecentGuildSummary {
    pub id: String,
    pub name: String,
    pub discoverable: bool,
    pub created_at: u64,
    pub member_count: i64,
}

#[derive(Debug, Clone, Default)]
pub struct DashboardStats {
    pub human_users: i64,
    pub bot_users: i64,
    pub staff_users: i64,
    pub deleted_users: i64,
    pub guilds: i64,
    pub discoverable_guilds: i64,
    pub channels: i64,
    pub messages: i64,
    pub active_sessions: i64,
    pub expired_sessions: i64,
    pub pending_discovery_apps: i64,
    pub schema_version: u32,
    pub settings_version: u64,
    pub recent_users: Vec<RecentUserSummary>,
    pub recent_guilds: Vec<RecentGuildSummary>,
}

#[derive(FromRow)]
struct DashboardCountsRow {
    human_users: i64,
    bot_users: i64,
    staff_users: i64,
    deleted_users: i64,
    guilds: i64,
    discoverable_guilds: i64,
    channels: i64,
    messages: i64,
    active_sessions: i64,
    expired_sessions: i64,
    pending_discovery_apps: i64,
}

pub fn emoji_assets_ready() -> bool {
    std::path::Path::new("static/emoji/.ready").exists()
}

pub async fn fetch_dashboard_stats(
    db: &MySqlPool,
    store: &SettingsStore,
) -> Result<DashboardStats, AppError> {
    let cutoff = (Utc::now().timestamp_millis().max(0) as u64).saturating_sub(SESSION_TTL_MS);

    let counts = sqlx::query_as::<_, DashboardCountsRow>(
        r#"
        SELECT
            (SELECT COUNT(*) FROM users WHERE bot = FALSE AND deleted = FALSE) AS human_users,
            (SELECT COUNT(*) FROM users WHERE bot = TRUE AND deleted = FALSE) AS bot_users,
            (SELECT COUNT(*) FROM users WHERE bot = FALSE AND deleted = FALSE AND (public_flags & 1) != 0) AS staff_users,
            (SELECT COUNT(*) FROM users WHERE deleted = TRUE) AS deleted_users,
            (SELECT COUNT(*) FROM guilds) AS guilds,
            (SELECT COUNT(*) FROM guilds WHERE discoverable = TRUE) AS discoverable_guilds,
            (SELECT COUNT(*) FROM channels) AS channels,
            (SELECT COUNT(*) FROM messages) AS messages,
            (SELECT COUNT(*) FROM user_sessions us INNER JOIN users u ON u.id = us.user_id WHERE u.deleted = FALSE AND (u.bot = TRUE OR COALESCE(us.last_used_at, us.created_at) >= ?)) AS active_sessions,
            (SELECT COUNT(*) FROM user_sessions us INNER JOIN users u ON u.id = us.user_id WHERE u.bot = FALSE AND COALESCE(us.last_used_at, us.created_at) < ?) AS expired_sessions,
            (SELECT COUNT(*) FROM discovery_applications WHERE status = 'pending') AS pending_discovery_apps
        "#,
    )
    .bind(cutoff)
    .bind(cutoff)
    .fetch_one(db)
    .await?;

    let recent_users = sqlx::query_as::<_, RecentUserSummary>(
        "SELECT id, username, bot, public_flags, created_at FROM users WHERE deleted = FALSE ORDER BY created_at DESC LIMIT 5",
    )
    .fetch_all(db)
    .await?;

    let recent_guilds = sqlx::query_as::<_, RecentGuildSummary>(
        r#"
        SELECT
            g.id, g.name, g.discoverable, g.created_at,
            (SELECT COUNT(*) FROM guild_members gm WHERE gm.guild_id = g.id) AS member_count
        FROM guilds g
        ORDER BY g.created_at DESC
        LIMIT 5
        "#,
    )
    .fetch_all(db)
    .await?;

    let schema_version = db::current_schema_version(db).await?;

    Ok(DashboardStats {
        human_users: counts.human_users,
        bot_users: counts.bot_users,
        staff_users: counts.staff_users,
        deleted_users: counts.deleted_users,
        guilds: counts.guilds,
        discoverable_guilds: counts.discoverable_guilds,
        channels: counts.channels,
        messages: counts.messages,
        active_sessions: counts.active_sessions,
        expired_sessions: counts.expired_sessions,
        pending_discovery_apps: counts.pending_discovery_apps,
        schema_version,
        settings_version: store.version(),
        recent_users,
        recent_guilds,
    })
}

pub async fn has_human_accounts(db: &MySqlPool) -> Result<bool, AppError> {
    let exists: Option<(i32,)> =
        sqlx::query_as("SELECT 1 FROM users WHERE bot = FALSE AND deleted = FALSE LIMIT 1")
            .fetch_optional(db)
            .await?;
    Ok(exists.is_some())
}

pub async fn cleanup_expired_sessions(db: &MySqlPool) -> Result<u64, AppError> {
    let cutoff = (Utc::now().timestamp_millis().max(0) as u64).saturating_sub(SESSION_TTL_MS);
    let res = sqlx::query(
        r#"
        DELETE us FROM user_sessions us
        INNER JOIN users u ON u.id = us.user_id
        WHERE u.bot = FALSE AND COALESCE(us.last_used_at, us.created_at) < ?
        "#,
    )
    .bind(cutoff)
    .execute(db)
    .await?;
    Ok(res.rows_affected())
}

pub async fn measure_db_latency_us(db: &MySqlPool) -> Result<u64, AppError> {
    let start = std::time::Instant::now();
    let _: (i32,) = sqlx::query_as("SELECT 1").fetch_one(db).await?;
    Ok(start.elapsed().as_micros().max(1) as u64)
}

pub async fn fetch_hourly_message_counts(db: &MySqlPool) -> Result<[u64; 24], AppError> {
    const HOUR_MS: u64 = 3_600_000;
    let now = Utc::now().timestamp_millis().max(0) as u64;
    let window_start = now.saturating_sub(24 * HOUR_MS);

    let rows: Vec<(u64, i64)> = sqlx::query_as(
        r#"
        SELECT
            CAST(FLOOR((? - timestamp) / 3600000) AS UNSIGNED) AS hours_ago,
            COUNT(*) AS cnt
        FROM messages
        WHERE timestamp >= ? AND timestamp <= ?
        GROUP BY hours_ago
        "#,
    )
    .bind(now)
    .bind(window_start)
    .bind(now)
    .fetch_all(db)
    .await?;

    let mut buckets = [0u64; 24];
    for (hours_ago, cnt) in rows {
        if hours_ago < 24 {
            let idx = (23 - hours_ago) as usize;
            buckets[idx] = cnt.max(0) as u64;
        }
    }
    Ok(buckets)
}

pub(super) fn escape_like(input: &str) -> String {
    input
        .replace('!', "!!")
        .replace('%', "!%")
        .replace('_', "!_")
}
