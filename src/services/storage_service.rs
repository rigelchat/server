use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use chrono::Utc;
use sqlx::{FromRow, MySql, QueryBuilder, mysql::MySqlPool};
use tracing::{info, warn};

use crate::error::AppError;
use crate::services::admin::system::format_bytes;
use crate::services::media_service::{self, MediaStorageTarget, RemovedDiskStats, walk_dir_stats};
use crate::settings::{RuntimeMediaSettings, SettingsStore};
use crate::state::AppState;
use crate::utils::snowflake::validate_snowflake;

const STORAGE_RECONCILE_INTERVAL_SECS: u64 = 300;
const DISK_POLL_INTERVAL_SECS: u64 = 30;
const RETENTION_CHECK_INTERVAL_SECS: u64 = 900;
const PURGE_BATCH_SIZE: usize = 500;
const MIN_TMP_RETENTION_SECS: u64 = 3600;
const TOP_CONSUMERS_LIMIT: i64 = 25;

pub const MEDIA_STORAGE_CATEGORIES: &[(&str, &str)] = &[
    ("attachments", "Attachments"),
    ("avatars", "User Avatars"),
    ("banners", "User Banners"),
    ("icons", "Guild Icons"),
    ("splashes", "Guild Splashes"),
    ("embed-splashes", "Guild Embed Splashes"),
    ("role-icons", "Role Icons"),
    ("guilds", "Member Profiles"),
    ("emojis", "Custom Emojis"),
    ("stickers", "Guild Stickers"),
    ("tmp", "Temp Staging"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaCategoryStat {
    pub folder: String,
    pub label: String,
    pub files: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VolumeDiskStats {
    pub total_bytes: u64,
    pub used_bytes: u64,
    pub available_bytes: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StorageQuotaSnapshot {
    pub used_bytes: u64,
    pub used_files: u64,
    pub disk_total_bytes: u64,
    pub disk_available_bytes: u64,
    pub has_disk_stats: bool,
    pub last_scan_ms: u64,
}

#[derive(Debug, Clone, FromRow)]
pub struct GuildStorageConsumer {
    pub guild_id: String,
    pub guild_name: String,
    pub attachment_count: i64,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, FromRow)]
pub struct UserStorageConsumer {
    pub user_id: String,
    pub username: String,
    pub attachment_count: i64,
    pub total_bytes: u64,
}

#[derive(Debug, Clone)]
pub struct MediaStorageReport {
    pub media_dir: String,
    pub scanned_at_ms: u64,
    pub categories: Vec<MediaCategoryStat>,
    pub total_bytes: u64,
    pub total_files: u64,
    pub disk: Option<VolumeDiskStats>,
    pub attachment_db_count: i64,
    pub attachment_db_bytes: u64,
    pub top_guilds: Vec<GuildStorageConsumer>,
    pub top_users: Vec<UserStorageConsumer>,
}

#[derive(Default)]
struct MediaStorageInner {
    used_bytes: AtomicU64,
    used_files: AtomicU64,
    disk_total_bytes: AtomicU64,
    disk_available_bytes: AtomicU64,
    has_disk_stats: AtomicBool,
    last_scan_ms: AtomicU64,
    refresh_in_flight: AtomicBool,
}

/// Lock-free incremental tracker for `media_dir` disk usage and volume free space.
#[derive(Clone, Default)]
pub struct MediaStorageTracker {
    inner: Arc<MediaStorageInner>,
}

impl MediaStorageTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record_added(&self, bytes: u64, files: u64) {
        if bytes > 0 {
            self.inner.used_bytes.fetch_add(bytes, Ordering::Relaxed);
            if self.inner.has_disk_stats.load(Ordering::Relaxed) {
                atomic_saturating_sub(&self.inner.disk_available_bytes, bytes);
            }
        }
        if files > 0 {
            self.inner.used_files.fetch_add(files, Ordering::Relaxed);
        }
    }

    pub fn record_removed(&self, bytes: u64, files: u64) {
        if bytes > 0 {
            atomic_saturating_sub(&self.inner.used_bytes, bytes);
            if self.inner.has_disk_stats.load(Ordering::Relaxed) {
                let total = self.inner.disk_total_bytes.load(Ordering::Relaxed);
                atomic_capped_add(&self.inner.disk_available_bytes, bytes, total);
            }
        }
        if files > 0 {
            atomic_saturating_sub(&self.inner.used_files, files);
        }
    }

    pub fn apply_removed(&self, removed: RemovedDiskStats) {
        self.record_removed(removed.bytes, removed.files);
    }

    pub fn snapshot_totals(&self) -> StorageQuotaSnapshot {
        StorageQuotaSnapshot {
            used_bytes: self.inner.used_bytes.load(Ordering::Relaxed),
            used_files: self.inner.used_files.load(Ordering::Relaxed),
            disk_total_bytes: self.inner.disk_total_bytes.load(Ordering::Relaxed),
            disk_available_bytes: self.inner.disk_available_bytes.load(Ordering::Relaxed),
            has_disk_stats: self.inner.has_disk_stats.load(Ordering::Relaxed),
            last_scan_ms: self.inner.last_scan_ms.load(Ordering::Relaxed),
        }
    }

    /// Enforce configured global media quota and minimum volume free disk reserve before accepting writes.
    pub fn ensure_quota_for_write(
        &self,
        media: &RuntimeMediaSettings,
        incoming_bytes: u64,
    ) -> Result<(), AppError> {
        if let Some(max_bytes) = media.max_storage_bytes() {
            let used = self.inner.used_bytes.load(Ordering::Relaxed);
            if used.saturating_add(incoming_bytes) > max_bytes {
                return Err(AppError::storage_quota_exceeded(format!(
                    "Instance media storage quota reached ({} / {} limit).",
                    format_bytes(used),
                    format_bytes(max_bytes),
                )));
            }
        }

        let min_free = media.min_free_disk_bytes();
        if min_free > 0 && self.inner.has_disk_stats.load(Ordering::Relaxed) {
            let avail = self.inner.disk_available_bytes.load(Ordering::Relaxed);
            if avail <= min_free || avail.saturating_sub(incoming_bytes) < min_free {
                return Err(AppError::storage_quota_exceeded(format!(
                    "Server disk free-space reserve reached ({} free, {} minimum required).",
                    format_bytes(avail),
                    format_bytes(min_free),
                )));
            }
        }

        Ok(())
    }

    pub fn apply_scan(
        &self,
        total_bytes: u64,
        total_files: u64,
        disk: Option<VolumeDiskStats>,
        scanned_at_ms: u64,
    ) {
        self.inner.used_bytes.store(total_bytes, Ordering::Relaxed);
        self.inner.used_files.store(total_files, Ordering::Relaxed);
        self.inner
            .last_scan_ms
            .store(scanned_at_ms, Ordering::Relaxed);
        self.apply_disk_only(disk);
    }

    fn apply_disk_only(&self, disk: Option<VolumeDiskStats>) {
        if let Some(d) = disk {
            self.inner
                .disk_total_bytes
                .store(d.total_bytes, Ordering::Relaxed);
            self.inner
                .disk_available_bytes
                .store(d.available_bytes, Ordering::Relaxed);
            self.inner.has_disk_stats.store(true, Ordering::Relaxed);
        } else {
            self.inner.has_disk_stats.store(false, Ordering::Relaxed);
        }
    }

    pub async fn refresh(&self, media_dir: &str) -> Result<MediaScanBreakdown, AppError> {
        let dir = media_dir.to_string();
        let breakdown = tokio::task::spawn_blocking(move || scan_media_dir_breakdown(&dir))
            .await
            .map_err(|err| AppError::internal(format!("Storage scan task panicked: {err}")))?;
        self.apply_scan(
            breakdown.total_bytes,
            breakdown.total_files,
            breakdown.disk,
            breakdown.scanned_at_ms,
        );
        Ok(breakdown)
    }

    pub fn trigger_refresh(&self, media_dir: String) {
        if self
            .inner
            .refresh_in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let tracker = self.clone();
        tokio::spawn(async move {
            let _ = tracker.refresh(&media_dir).await;
            tracker
                .inner
                .refresh_in_flight
                .store(false, Ordering::Release);
        });
    }

    pub fn spawn_reconciler(&self, media_dir: String) {
        let tracker = self.clone();
        tokio::spawn(async move {
            let _ = tracker.refresh(&media_dir).await;

            let mut disk_ticks = 0u64;
            let ticks_per_full_scan =
                (STORAGE_RECONCILE_INTERVAL_SECS / DISK_POLL_INTERVAL_SECS).max(1);
            let mut ticker = tokio::time::interval(Duration::from_secs(DISK_POLL_INTERVAL_SECS));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            ticker.tick().await;

            loop {
                ticker.tick().await;
                disk_ticks = disk_ticks.saturating_add(1);
                if disk_ticks.is_multiple_of(ticks_per_full_scan) {
                    let _ = tracker.refresh(&media_dir).await;
                } else {
                    let dir = media_dir.clone();
                    if let Ok(disk) = tokio::task::spawn_blocking(move || {
                        query_volume_disk_stats(Path::new(&dir))
                    })
                    .await
                    {
                        tracker.apply_disk_only(disk);
                    }
                }
            }
        });
    }
}

fn atomic_saturating_sub(atom: &AtomicU64, delta: u64) {
    let mut cur = atom.load(Ordering::Relaxed);
    loop {
        let next = cur.saturating_sub(delta);
        match atom.compare_exchange_weak(cur, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => break,
            Err(actual) => cur = actual,
        }
    }
}

fn atomic_capped_add(atom: &AtomicU64, delta: u64, cap: u64) {
    let mut cur = atom.load(Ordering::Relaxed);
    loop {
        let next = cur.saturating_add(delta).min(cap.max(cur));
        match atom.compare_exchange_weak(cur, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => break,
            Err(actual) => cur = actual,
        }
    }
}

pub async fn write_media_tracked(
    state: &AppState,
    target: &MediaStorageTarget<'_>,
    bytes: Arc<[u8]>,
) -> Result<bool, AppError> {
    let len = bytes.len() as u64;
    let settings = state.settings();
    state.storage.ensure_quota_for_write(&settings.media, len)?;
    let wrote = media_service::write_media_file(&state.config.media_dir, target, bytes).await?;
    if wrote {
        state.storage.record_added(len, 1);
    }
    Ok(wrote)
}

pub async fn remove_media_tracked(state: &AppState, target: &MediaStorageTarget<'_>) {
    let removed = media_service::remove_file_best_effort(&state.config.media_dir, target).await;
    state.storage.apply_removed(removed);
}

pub async fn delete_replaced_asset_tracked(
    state: &AppState,
    old_target: Option<MediaStorageTarget<'_>>,
    old_hash: Option<&str>,
    new_hash: Option<&str>,
) {
    let removed = media_service::delete_asset_file_if_replaced(
        &state.config.media_dir,
        old_target,
        old_hash,
        new_hash,
    )
    .await;
    state.storage.apply_removed(removed);
}

pub async fn clone_emoji_tracked(
    state: &AppState,
    src_emoji_id: &str,
    dst_emoji_id: &str,
) -> Result<(bool, Vec<u8>), AppError> {
    state
        .storage
        .ensure_quota_for_write(&state.settings().media, 1)?;
    let (animated, bytes) =
        media_service::clone_emoji_file(&state.config.media_dir, src_emoji_id, dst_emoji_id)
            .await?;
    state.storage.record_added(bytes.len() as u64, 1);
    Ok((animated, bytes))
}

pub async fn clone_sticker_tracked(
    state: &AppState,
    src_sticker_id: &str,
    dst_sticker_id: &str,
) -> Result<(bool, Vec<u8>), AppError> {
    state
        .storage
        .ensure_quota_for_write(&state.settings().media, 1)?;
    let (animated, bytes) =
        media_service::clone_sticker_file(&state.config.media_dir, src_sticker_id, dst_sticker_id)
            .await?;
    state.storage.record_added(bytes.len() as u64, 1);
    Ok((animated, bytes))
}

pub async fn clone_role_icon_tracked(
    state: &AppState,
    src_role_id: &str,
    dst_role_id: &str,
    storage_hash: &str,
) -> Result<bool, AppError> {
    state
        .storage
        .ensure_quota_for_write(&state.settings().media, 1)?;
    let res = media_service::clone_role_icon_file(
        &state.config.media_dir,
        src_role_id,
        dst_role_id,
        storage_hash,
    )
    .await?;
    if let Ok(path) = media_service::storage_path(
        &state.config.media_dir,
        &MediaStorageTarget::RoleIcon {
            role_id: dst_role_id,
            storage_hash,
        },
    ) && let Ok(meta) = tokio::fs::metadata(&path).await
    {
        state.storage.record_added(meta.len(), 1);
    }
    Ok(res)
}

pub async fn delete_attachment_files_tracked(state: &AppState, targets: Vec<(String, String)>) {
    let removed = media_service::delete_attachment_files(&state.config.media_dir, targets).await;
    state.storage.apply_removed(removed);
}

pub async fn delete_channel_attachments_tracked(state: &AppState, channel_ids: Vec<String>) {
    let removed =
        media_service::delete_channel_attachments_dirs(&state.config.media_dir, channel_ids).await;
    state.storage.apply_removed(removed);
}

pub async fn delete_guild_media_tracked(
    state: &AppState,
    guild_id: &str,
    emoji_ids: Vec<String>,
    sticker_ids: Vec<String>,
    role_ids: Vec<String>,
    channel_ids: Vec<String>,
) {
    let removed = media_service::delete_guild_media_assets(
        &state.config.media_dir,
        guild_id,
        emoji_ids,
        sticker_ids,
        role_ids,
        channel_ids,
    )
    .await;
    state.storage.apply_removed(removed);
}

pub async fn delete_member_media_tracked(state: &AppState, guild_id: &str, user_id: &str) {
    let removed =
        media_service::delete_member_media_dir(&state.config.media_dir, guild_id, user_id).await;
    state.storage.apply_removed(removed);
}

pub async fn delete_role_icon_tracked(state: &AppState, role_id: &str) {
    let removed = media_service::delete_role_icon_dir(&state.config.media_dir, role_id).await;
    state.storage.apply_removed(removed);
}

pub async fn delete_emoji_tracked(state: &AppState, emoji_id: &str) {
    let removed = media_service::delete_emoji_file(&state.config.media_dir, emoji_id).await;
    state.storage.apply_removed(removed);
}

pub async fn delete_sticker_tracked(state: &AppState, sticker_id: &str) {
    let removed = media_service::delete_sticker_file(&state.config.media_dir, sticker_id).await;
    state.storage.apply_removed(removed);
}

pub struct MediaScanBreakdown {
    pub categories: Vec<MediaCategoryStat>,
    pub total_bytes: u64,
    pub total_files: u64,
    pub disk: Option<VolumeDiskStats>,
    pub scanned_at_ms: u64,
}

pub fn scan_media_dir_breakdown(media_dir: &str) -> MediaScanBreakdown {
    let root = Path::new(media_dir);
    let mut categories = Vec::with_capacity(MEDIA_STORAGE_CATEGORIES.len());
    let mut total_bytes = 0u64;
    let mut total_files = 0u64;

    for &(folder, label) in MEDIA_STORAGE_CATEGORIES {
        let sub = root.join(folder);
        let (files, bytes) = walk_dir_stats(&sub);
        total_files = total_files.saturating_add(files);
        total_bytes = total_bytes.saturating_add(bytes);
        categories.push(MediaCategoryStat {
            folder: folder.to_string(),
            label: label.to_string(),
            files,
            bytes,
        });
    }

    categories.sort_unstable_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.folder.cmp(&b.folder)));

    let disk = query_volume_disk_stats(root);
    let scanned_at_ms = Utc::now().timestamp_millis().max(0) as u64;
    MediaScanBreakdown {
        categories,
        total_bytes,
        total_files,
        disk,
        scanned_at_ms,
    }
}

pub fn query_volume_disk_stats(path: &Path) -> Option<VolumeDiskStats> {
    let target = if path.exists() {
        path.to_path_buf()
    } else {
        path.ancestors()
            .find(|p| !p.as_os_str().is_empty() && p.exists())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."))
    };
    let out = Command::new("df").arg("-Pk").arg(&target).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    parse_df_pk_output(&text)
}

pub fn parse_df_pk_output(raw: &str) -> Option<VolumeDiskStats> {
    let data_line = raw.lines().skip(1).find(|l| !l.trim().is_empty())?;
    let cols: Vec<&str> = data_line.split_whitespace().collect();
    // POSIX `df -Pk` prints: Filesystem 1024-blocks Used Available Capacity Mounted-on.
    // Scan from the `%` capacity column backwards in case a filesystem name contains spaces.
    let cap_idx = cols.iter().position(|c| c.ends_with('%'))?;
    if cap_idx < 3 {
        return None;
    }
    let total_kib: u64 = cols[cap_idx - 3].parse().ok()?;
    let used_kib: u64 = cols[cap_idx - 2].parse().ok()?;
    let avail_kib: u64 = cols[cap_idx - 1].parse().ok()?;
    Some(VolumeDiskStats {
        total_bytes: total_kib.saturating_mul(1024),
        used_bytes: used_kib.saturating_mul(1024),
        available_bytes: avail_kib.saturating_mul(1024),
    })
}

pub async fn fetch_storage_report(
    db: &MySqlPool,
    media_dir: &str,
) -> Result<MediaStorageReport, AppError> {
    let dir = media_dir.to_string();
    let scan_task = tokio::task::spawn_blocking(move || scan_media_dir_breakdown(&dir));

    let (attachment_db_count, attachment_db_bytes): (i64, u64) = sqlx::query_as(
        "SELECT COUNT(*), CAST(COALESCE(SUM(size), 0) AS UNSIGNED) FROM message_attachments",
    )
    .fetch_one(db)
    .await?;

    let top_guilds = sqlx::query_as::<_, GuildStorageConsumer>(
        r#"
        SELECT
            c.guild_id,
            COALESCE(g.name, c.guild_id) AS guild_name,
            COUNT(*) AS attachment_count,
            CAST(COALESCE(SUM(ma.size), 0) AS UNSIGNED) AS total_bytes
        FROM message_attachments ma
        INNER JOIN channels c ON c.id = ma.channel_id
        LEFT JOIN guilds g ON g.id = c.guild_id
        GROUP BY c.guild_id, g.name
        ORDER BY total_bytes DESC, attachment_count DESC
        LIMIT ?
        "#,
    )
    .bind(TOP_CONSUMERS_LIMIT)
    .fetch_all(db)
    .await?;

    let top_users = sqlx::query_as::<_, UserStorageConsumer>(
        r#"
        SELECT
            m.author_id AS user_id,
            COALESCE(u.username, m.author_id) AS username,
            COUNT(*) AS attachment_count,
            CAST(COALESCE(SUM(ma.size), 0) AS UNSIGNED) AS total_bytes
        FROM message_attachments ma
        INNER JOIN messages m ON m.id = ma.message_id
        LEFT JOIN users u ON u.id = m.author_id
        GROUP BY m.author_id, u.username
        ORDER BY total_bytes DESC, attachment_count DESC
        LIMIT ?
        "#,
    )
    .bind(TOP_CONSUMERS_LIMIT)
    .fetch_all(db)
    .await?;

    let scan = scan_task
        .await
        .map_err(|err| AppError::internal(format!("Storage scan task panicked: {err}")))?;

    Ok(MediaStorageReport {
        media_dir: media_dir.to_string(),
        scanned_at_ms: scan.scanned_at_ms,
        categories: scan.categories,
        total_bytes: scan.total_bytes,
        total_files: scan.total_files,
        disk: scan.disk,
        attachment_db_count,
        attachment_db_bytes,
        top_guilds,
        top_users,
    })
}

pub async fn purge_stale_tmp(
    media_dir: &str,
    min_age_secs: u64,
) -> Result<RemovedDiskStats, AppError> {
    let tmp_dir = Path::new(media_dir).join("tmp");
    tokio::task::spawn_blocking(move || {
        let Ok(entries) = std::fs::read_dir(&tmp_dir) else {
            return RemovedDiskStats::default();
        };
        let now = SystemTime::now();
        let min_age = Duration::from_secs(min_age_secs);
        let mut removed = RemovedDiskStats::default();

        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let old_enough = meta
                .modified()
                .ok()
                .and_then(|mtime| now.duration_since(mtime).ok())
                .is_some_and(|age| age >= min_age);
            if old_enough && std::fs::remove_file(&path).is_ok() {
                removed.files = removed.files.saturating_add(1);
                removed.bytes = removed.bytes.saturating_add(meta.len());
            }
        }
        removed
    })
    .await
    .map_err(|err| AppError::internal(format!("Tmp cleanup panicked: {err}")))
}

#[derive(FromRow)]
struct PurgeAttachmentRow {
    id: String,
    channel_id: String,
}

async fn delete_attachment_batch_tx(
    db: &MySqlPool,
    rows: Vec<PurgeAttachmentRow>,
) -> Result<Vec<(String, String)>, AppError> {
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let mut tx = db.begin().await?;
    let mut qb = QueryBuilder::<MySql>::new("DELETE FROM message_attachments WHERE id IN (");
    let mut sep = qb.separated(", ");
    for r in &rows {
        sep.push_bind(&r.id);
    }
    qb.push(")");
    qb.build().execute(&mut *tx).await?;
    tx.commit().await?;

    Ok(rows.into_iter().map(|r| (r.channel_id, r.id)).collect())
}

async fn remove_attachments_and_empty_dirs(
    media_dir: &str,
    targets: Vec<(String, String)>,
) -> RemovedDiskStats {
    let channel_ids: HashSet<String> = targets.iter().map(|(cid, _)| cid.clone()).collect();
    let stats = media_service::delete_attachment_files(media_dir, targets).await;
    if !channel_ids.is_empty() {
        let root = PathBuf::from(media_dir).join("attachments");
        let _ = tokio::task::spawn_blocking(move || {
            for cid in channel_ids {
                // Only removes empty directories cleanly without risking active channel files.
                let _ = std::fs::remove_dir(root.join(cid));
            }
        })
        .await;
    }
    stats
}

pub async fn purge_old_attachments(
    db: &MySqlPool,
    media_dir: &str,
    max_age_days: u64,
) -> Result<(u64, RemovedDiskStats), AppError> {
    if max_age_days == 0 {
        return Ok((0, RemovedDiskStats::default()));
    }
    let cutoff_ms = (Utc::now().timestamp_millis().max(0) as u64)
        .saturating_sub(max_age_days.saturating_mul(86_400_000));
    let mut db_deleted = 0u64;
    let mut disk_removed = RemovedDiskStats::default();

    loop {
        let rows = sqlx::query_as::<_, PurgeAttachmentRow>(
            "SELECT id, channel_id FROM message_attachments WHERE created_at < ? ORDER BY created_at ASC, id ASC LIMIT ?",
        )
        .bind(cutoff_ms)
        .bind(PURGE_BATCH_SIZE as u64)
        .fetch_all(db)
        .await?;

        if rows.is_empty() {
            break;
        }
        let batch_len = rows.len() as u64;
        let targets = delete_attachment_batch_tx(db, rows).await?;
        let removed = remove_attachments_and_empty_dirs(media_dir, targets).await;
        db_deleted = db_deleted.saturating_add(batch_len);
        disk_removed.files = disk_removed.files.saturating_add(removed.files);
        disk_removed.bytes = disk_removed.bytes.saturating_add(removed.bytes);

        if batch_len < PURGE_BATCH_SIZE as u64 {
            break;
        }
    }

    Ok((db_deleted, disk_removed))
}

pub async fn purge_guild_attachments(
    db: &MySqlPool,
    media_dir: &str,
    guild_id: &str,
) -> Result<(u64, RemovedDiskStats), AppError> {
    validate_snowflake("guild_id", guild_id)?;
    let mut db_deleted = 0u64;
    let mut disk_removed = RemovedDiskStats::default();

    loop {
        let rows = sqlx::query_as::<_, PurgeAttachmentRow>(
            r#"
            SELECT ma.id, ma.channel_id
            FROM message_attachments ma
            INNER JOIN channels c ON c.id = ma.channel_id
            WHERE c.guild_id = ?
            ORDER BY ma.id ASC
            LIMIT ?
            "#,
        )
        .bind(guild_id)
        .bind(PURGE_BATCH_SIZE as u64)
        .fetch_all(db)
        .await?;

        if rows.is_empty() {
            break;
        }
        let batch_len = rows.len() as u64;
        let targets = delete_attachment_batch_tx(db, rows).await?;
        let removed = remove_attachments_and_empty_dirs(media_dir, targets).await;
        db_deleted = db_deleted.saturating_add(batch_len);
        disk_removed.files = disk_removed.files.saturating_add(removed.files);
        disk_removed.bytes = disk_removed.bytes.saturating_add(removed.bytes);

        if batch_len < PURGE_BATCH_SIZE as u64 {
            break;
        }
    }

    Ok((db_deleted, disk_removed))
}

pub async fn purge_user_attachments(
    db: &MySqlPool,
    media_dir: &str,
    user_id: &str,
) -> Result<(u64, RemovedDiskStats), AppError> {
    validate_snowflake("user_id", user_id)?;
    let mut db_deleted = 0u64;
    let mut disk_removed = RemovedDiskStats::default();

    loop {
        let rows = sqlx::query_as::<_, PurgeAttachmentRow>(
            r#"
            SELECT ma.id, ma.channel_id
            FROM message_attachments ma
            INNER JOIN messages m ON m.id = ma.message_id
            WHERE m.author_id = ?
            ORDER BY ma.id ASC
            LIMIT ?
            "#,
        )
        .bind(user_id)
        .bind(PURGE_BATCH_SIZE as u64)
        .fetch_all(db)
        .await?;

        if rows.is_empty() {
            break;
        }
        let batch_len = rows.len() as u64;
        let targets = delete_attachment_batch_tx(db, rows).await?;
        let removed = remove_attachments_and_empty_dirs(media_dir, targets).await;
        db_deleted = db_deleted.saturating_add(batch_len);
        disk_removed.files = disk_removed.files.saturating_add(removed.files);
        disk_removed.bytes = disk_removed.bytes.saturating_add(removed.bytes);

        if batch_len < PURGE_BATCH_SIZE as u64 {
            break;
        }
    }

    Ok((db_deleted, disk_removed))
}

pub async fn purge_channel_attachments(
    db: &MySqlPool,
    media_dir: &str,
    guild_id: &str,
    channel_id: &str,
) -> Result<(u64, RemovedDiskStats), AppError> {
    validate_snowflake("guild_id", guild_id)?;
    validate_snowflake("channel_id", channel_id)?;
    let mut db_deleted = 0u64;
    let mut disk_removed = RemovedDiskStats::default();

    loop {
        let rows = sqlx::query_as::<_, PurgeAttachmentRow>(
            r#"
            SELECT ma.id, ma.channel_id
            FROM message_attachments ma
            INNER JOIN channels c ON c.id = ma.channel_id
            WHERE c.guild_id = ? AND (c.id = ? OR c.parent_id = ?)
            ORDER BY ma.id ASC
            LIMIT ?
            "#,
        )
        .bind(guild_id)
        .bind(channel_id)
        .bind(channel_id)
        .bind(PURGE_BATCH_SIZE as u64)
        .fetch_all(db)
        .await?;

        if rows.is_empty() {
            break;
        }
        let batch_len = rows.len() as u64;
        let targets = delete_attachment_batch_tx(db, rows).await?;
        let removed = remove_attachments_and_empty_dirs(media_dir, targets).await;
        db_deleted = db_deleted.saturating_add(batch_len);
        disk_removed.files = disk_removed.files.saturating_add(removed.files);
        disk_removed.bytes = disk_removed.bytes.saturating_add(removed.bytes);

        if batch_len < PURGE_BATCH_SIZE as u64 {
            break;
        }
    }

    Ok((db_deleted, disk_removed))
}

pub fn spawn_retention_worker(
    db: MySqlPool,
    store: SettingsStore,
    tracker: MediaStorageTracker,
    media_dir: String,
) {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(RETENTION_CHECK_INTERVAL_SECS));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        ticker.tick().await;

        loop {
            ticker.tick().await;
            let retention_days = store.get().media.attachment_retention_days;
            let tmp_freed = purge_stale_tmp(&media_dir, MIN_TMP_RETENTION_SECS)
                .await
                .unwrap_or_default();
            if tmp_freed.files > 0 {
                tracker.apply_removed(tmp_freed);
                info!(
                    files = tmp_freed.files,
                    bytes = tmp_freed.bytes,
                    "Cleaned stale temporary upload staging files"
                );
            }

            if retention_days > 0 {
                match purge_old_attachments(&db, &media_dir, retention_days).await {
                    Ok((deleted, freed)) if deleted > 0 || freed.files > 0 => {
                        tracker.apply_removed(freed);
                        info!(
                            retention_days,
                            deleted_rows = deleted,
                            freed_bytes = freed.bytes,
                            "Purged expired message attachments by retention policy"
                        );
                    }
                    Ok(_) => {}
                    Err(err) => {
                        warn!(error = %err, "Failed automatic attachment retention purge");
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_posix_df_output_cleanly() {
        let sample = "\
Filesystem                        1024-blocks     Used Available Capacity Mounted on
/dev/mapper/ubuntu--vg-ubuntu--lv    95737748 79942168  11564768      88% /
";
        let stats = parse_df_pk_output(sample).unwrap();
        assert_eq!(stats.total_bytes, 95_737_748 * 1024);
        assert_eq!(stats.used_bytes, 79_942_168 * 1024);
        assert_eq!(stats.available_bytes, 11_564_768 * 1024);

        let spaced_mount = "\
Filesystem     1024-blocks      Used Available Capacity Mounted on
//server/my share  1048576   524288   524288      50% /mnt/my media
";
        let stats2 = parse_df_pk_output(spaced_mount).unwrap();
        assert_eq!(stats2.total_bytes, 1_048_576 * 1024);
        assert_eq!(stats2.available_bytes, 524_288 * 1024);
    }

    #[test]
    fn tracker_enforces_quota_and_free_disk_reserve() {
        let tracker = MediaStorageTracker::new();
        tracker.apply_scan(
            900 * 1024 * 1024,
            12,
            Some(VolumeDiskStats {
                total_bytes: 10 * 1024 * 1024 * 1024,
                used_bytes: 9 * 1024 * 1024 * 1024,
                available_bytes: 700 * 1024 * 1024,
            }),
            1_000,
        );

        let mut cfg = RuntimeMediaSettings {
            uploads_enabled: true,
            max_storage_mib: 1000,
            min_free_disk_mib: 512,
            ..Default::default()
        };

        assert!(
            tracker
                .ensure_quota_for_write(&cfg, 50 * 1024 * 1024)
                .is_ok()
        );
        // Exceeding global 1000 MiB media_dir quota must fail
        assert!(
            tracker
                .ensure_quota_for_write(&cfg, 120 * 1024 * 1024)
                .is_err()
        );

        // Dropping available disk below 512 MiB reserve must fail even with unlimited media quota
        cfg.max_storage_mib = 0;
        assert!(
            tracker
                .ensure_quota_for_write(&cfg, 200 * 1024 * 1024)
                .is_err()
        );
        assert!(
            tracker
                .ensure_quota_for_write(&cfg, 100 * 1024 * 1024)
                .is_ok()
        );

        tracker.record_added(50 * 1024 * 1024, 1);
        let snap = tracker.snapshot_totals();
        assert_eq!(snap.used_bytes, 950 * 1024 * 1024);
        assert_eq!(snap.used_files, 13);
        assert_eq!(snap.disk_available_bytes, 650 * 1024 * 1024);

        tracker.record_removed(50 * 1024 * 1024, 1);
        let snap2 = tracker.snapshot_totals();
        assert_eq!(snap2.used_bytes, 900 * 1024 * 1024);
        assert_eq!(snap2.disk_available_bytes, 700 * 1024 * 1024);
    }

    #[test]
    fn scans_media_categories_and_purges_stale_tmp() {
        let tmp = std::env::temp_dir().join(format!("rigel_storage_{}", uuid::Uuid::new_v4()));
        let dir = tmp.to_string_lossy().into_owned();
        media_service::ensure_media_dirs(&dir).unwrap();
        std::fs::write(tmp.join("avatars").join("a.bin"), vec![1u8; 1024]).unwrap();
        std::fs::write(tmp.join("emojis").join("e.bin"), vec![2u8; 512]).unwrap();
        std::fs::write(tmp.join("tmp").join("fresh.part"), vec![3u8; 256]).unwrap();

        let breakdown = scan_media_dir_breakdown(&dir);
        assert_eq!(breakdown.total_files, 3);
        assert_eq!(breakdown.total_bytes, 1024 + 512 + 256);

        let rt = tokio::runtime::Runtime::new().unwrap();
        let freed_none = rt.block_on(purge_stale_tmp(&dir, 3600)).unwrap();
        assert_eq!(freed_none.files, 0);

        let freed_all = rt.block_on(purge_stale_tmp(&dir, 0)).unwrap();
        assert_eq!(freed_all.files, 1);
        assert_eq!(freed_all.bytes, 256);

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
