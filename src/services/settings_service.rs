use std::collections::HashMap;
use std::time::Duration;

use chrono::Utc;
use sqlx::{MySql, QueryBuilder, mysql::MySqlPool};
use tracing::{info, warn};

use crate::error::AppError;
use crate::settings::{RuntimeSettings, SettingsStore};

const VERSION_KEY: &str = "_version";
const SETTINGS_RELOAD_INTERVAL_SECS: u64 = 2;

fn parse_rows(rows: Vec<(String, Option<String>)>) -> (u64, RuntimeSettings) {
    let version = rows
        .iter()
        .find(|(k, _)| k == VERSION_KEY)
        .and_then(|(_, v)| v.as_deref())
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(1);

    let settings = RuntimeSettings::from_kv_pairs(
        rows.iter()
            .filter(|(k, _)| k != VERSION_KEY)
            .map(|(k, v)| (k.as_str(), v.as_deref())),
    );

    (version, settings)
}

async fn insert_kv_rows_ignore<'e, E>(
    executor: E,
    pairs: &[(&str, Option<String>)],
    now: u64,
) -> Result<(), AppError>
where
    E: sqlx::Executor<'e, Database = MySql>,
{
    if pairs.is_empty() {
        return Ok(());
    }
    let mut qb = QueryBuilder::<MySql>::new(
        "INSERT IGNORE INTO instance_settings (setting_key, setting_value, updated_at) ",
    );
    qb.push_values(pairs, |mut b, (k, v)| {
        b.push_bind(*k).push_bind(v.as_deref()).push_bind(now);
    });
    qb.build().execute(executor).await?;
    Ok(())
}

pub async fn load_or_seed(db: &MySqlPool) -> Result<SettingsStore, AppError> {
    let rows: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT setting_key, setting_value FROM instance_settings")
            .fetch_all(db)
            .await?;

    let existing_keys: HashMap<&str, &Option<String>> =
        rows.iter().map(|(k, v)| (k.as_str(), v)).collect();
    let mut missing: Vec<(&str, Option<String>)> = RuntimeSettings::default()
        .to_kv_pairs()
        .into_iter()
        .filter(|(k, _)| !existing_keys.contains_key(k))
        .collect();
    if !existing_keys.contains_key(VERSION_KEY) {
        missing.push((VERSION_KEY, Some("1".to_string())));
    }

    let final_rows = if missing.is_empty() {
        rows
    } else {
        let now = Utc::now().timestamp_millis().max(0) as u64;
        insert_kv_rows_ignore(db, &missing, now).await?;
        sqlx::query_as("SELECT setting_key, setting_value FROM instance_settings")
            .fetch_all(db)
            .await?
    };

    let (version, settings) = parse_rows(final_rows);
    Ok(SettingsStore::with_version(version, settings))
}

pub async fn reload_if_changed(store: &SettingsStore, db: &MySqlPool) -> Result<bool, AppError> {
    let current_version = store.version();
    let db_version_raw: Option<Option<String>> = sqlx::query_scalar(
        "SELECT setting_value FROM instance_settings WHERE setting_key = ? LIMIT 1",
    )
    .bind(VERSION_KEY)
    .fetch_optional(db)
    .await?;

    let Some(next_version) = db_version_raw
        .flatten()
        .and_then(|s| s.trim().parse::<u64>().ok())
    else {
        return Ok(false);
    };
    if next_version == current_version {
        return Ok(false);
    }

    let rows: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT setting_key, setting_value FROM instance_settings")
            .fetch_all(db)
            .await?;
    let (ver, settings) = parse_rows(rows);
    store.replace(ver, settings);
    Ok(true)
}

pub fn spawn_reloader(store: SettingsStore, db: MySqlPool) {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(SETTINGS_RELOAD_INTERVAL_SECS));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        ticker.tick().await;

        loop {
            ticker.tick().await;
            match reload_if_changed(&store, &db).await {
                Ok(true) => {
                    info!(
                        version = store.version(),
                        "Reloaded runtime instance settings"
                    );
                }
                Ok(false) => {}
                Err(err) => {
                    warn!(error = %err, "Failed to poll runtime instance settings");
                }
            }
        }
    });
}

pub async fn update_settings<F>(
    store: &SettingsStore,
    db: &MySqlPool,
    mutate: F,
) -> Result<RuntimeSettings, AppError>
where
    F: FnOnce(&mut RuntimeSettings) -> Result<(), AppError>,
{
    let mut tx = db.begin().await?;

    let rows: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT setting_key, setting_value FROM instance_settings FOR UPDATE")
            .fetch_all(&mut *tx)
            .await?;

    let (current_version, current) = parse_rows(rows);
    let mut next = current.clone();
    mutate(&mut next)?;
    next.sanitize();

    let prev_map: HashMap<&str, Option<String>> = current.to_kv_pairs().into_iter().collect();
    let mut changed: Vec<(&str, Option<String>)> = next
        .to_kv_pairs()
        .into_iter()
        .filter(|(k, v)| prev_map.get(k) != Some(v))
        .collect();

    if changed.is_empty() {
        tx.commit().await?;
        return Ok(current);
    }

    let next_version = current_version.saturating_add(1).max(1);
    changed.push((VERSION_KEY, Some(next_version.to_string())));

    let now = Utc::now().timestamp_millis().max(0) as u64;
    let mut qb = QueryBuilder::<MySql>::new(
        "INSERT INTO instance_settings (setting_key, setting_value, updated_at) ",
    );
    qb.push_values(&changed, |mut b, (k, v)| {
        b.push_bind(*k).push_bind(v.as_deref()).push_bind(now);
    });
    qb.push(
        " ON DUPLICATE KEY UPDATE setting_value = VALUES(setting_value), updated_at = VALUES(updated_at)",
    );
    qb.build().execute(&mut *tx).await?;

    tx.commit().await?;
    store.replace(next_version, next.clone());
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_rows_reads_version_and_settings() {
        let rows = vec![
            ("_version".to_string(), Some("9".to_string())),
            ("discovery.enabled".to_string(), Some("false".to_string())),
            (
                "discovery.min_member_count".to_string(),
                Some("5".to_string()),
            ),
            ("branding.name".to_string(), Some("Rigel HQ".to_string())),
            ("branding.description".to_string(), None),
        ];

        let (ver, settings) = parse_rows(rows);
        assert_eq!(ver, 9);
        assert!(!settings.discovery.enabled);
        assert_eq!(settings.discovery.min_member_count, 5);
        assert_eq!(settings.branding.name, "Rigel HQ");
        assert_eq!(settings.branding.description, None);
    }
}
