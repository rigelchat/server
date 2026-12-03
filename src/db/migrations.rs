use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::future::Future;
use std::pin::Pin;
use std::time::Instant;

use chrono::Utc;
use sha2::{Digest, Sha256};
use sqlx::FromRow;
use sqlx::mysql::MySqlPool;
use tracing::{error, info};

const MIGRATION_LOCK_NAME: &str = "rigel_schema_migrations";
const MIGRATION_LOCK_TIMEOUT_SECS: u32 = 30;
const CHECKSUM_DOMAIN: &[u8] = b"rigel-migration-checksum-v1\0";

pub const STATUS_APPLIED: &str = "applied";
pub const STATUS_FAILED: &str = "failed";

type MigrationFuture<'a> = Pin<Box<dyn Future<Output = Result<(), sqlx::Error>> + Send + 'a>>;
type MigrationRunner = for<'a> fn(&'a MySqlPool) -> MigrationFuture<'a>;

pub struct Migration {
    pub version: u32,
    pub name: &'static str,
    pub checksum_inputs: &'static [&'static str],
    pub apply: MigrationRunner,
}

impl std::fmt::Debug for Migration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Migration")
            .field("version", &self.version)
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl Migration {
    pub fn checksum(&self) -> String {
        compute_migration_checksum(self.version, self.name, self.checksum_inputs)
    }
}

fn apply_initial_schema(pool: &MySqlPool) -> MigrationFuture<'_> {
    Box::pin(super::schema::apply(pool))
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

const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 0,
        name: "initial_schema",
        checksum_inputs: super::schema::INITIAL_SCHEMA_STATEMENTS,
        apply: apply_initial_schema,
    },
    Migration {
        version: 1,
        name: "username_discriminator_unique",
        checksum_inputs: V1_CHECKSUM_INPUTS,
        apply: apply_username_discriminator_unique,
    },
];

#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
struct AppliedMigrationRow {
    version: u32,
    name: String,
    checksum: String,
    status: String,
}

pub async fn run(pool: &MySqlPool) -> Result<u32, sqlx::Error> {
    let mut lock_conn = pool.acquire().await?;
    let acquired: Option<i32> = sqlx::query_scalar("SELECT GET_LOCK(?, ?)")
        .bind(MIGRATION_LOCK_NAME)
        .bind(MIGRATION_LOCK_TIMEOUT_SECS)
        .fetch_one(&mut *lock_conn)
        .await?;
    if acquired != Some(1) {
        return Err(sqlx::Error::Protocol(format!(
            "Failed to acquire MySQL migration lock '{MIGRATION_LOCK_NAME}' within {MIGRATION_LOCK_TIMEOUT_SECS}s"
        )));
    }

    let result = run_unlocked(pool).await;
    let _ = sqlx::query("SELECT RELEASE_LOCK(?)")
        .bind(MIGRATION_LOCK_NAME)
        .execute(&mut *lock_conn)
        .await;
    drop(lock_conn);

    result
}

async fn ensure_schema_migrations_table(pool: &MySqlPool) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS schema_migrations (
            version INT UNSIGNED NOT NULL PRIMARY KEY,
            name VARCHAR(128) NOT NULL,
            checksum CHAR(64) NOT NULL,
            status VARCHAR(16) NOT NULL,
            execution_ms BIGINT UNSIGNED NOT NULL,
            applied_at BIGINT UNSIGNED NOT NULL
        ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci
        "#,
    )
    .execute(pool)
    .await?;
    Ok(())
}

async fn fetch_applied_migrations(
    pool: &MySqlPool,
) -> Result<BTreeMap<u32, AppliedMigrationRow>, sqlx::Error> {
    let rows = sqlx::query_as::<_, AppliedMigrationRow>(
        "SELECT version, name, checksum, status FROM schema_migrations ORDER BY version ASC",
    )
    .fetch_all(pool)
    .await?;

    let mut by_version = BTreeMap::new();
    for row in rows {
        by_version.insert(row.version, row);
    }
    Ok(by_version)
}

async fn run_unlocked(pool: &MySqlPool) -> Result<u32, sqlx::Error> {
    ensure_schema_migrations_table(pool).await?;

    let applied = fetch_applied_migrations(pool).await?;
    let pending = validate_and_plan(MIGRATIONS, &applied).map_err(sqlx::Error::Protocol)?;

    let mut latest = applied.keys().next_back().copied().unwrap_or(0);
    for migration in pending {
        let checksum = migration.checksum();
        let started = Instant::now();
        let apply_res = (migration.apply)(pool).await;
        let execution_ms = started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;

        match apply_res {
            Ok(()) => {
                upsert_migration_record(
                    pool,
                    migration.version,
                    migration.name,
                    &checksum,
                    STATUS_APPLIED,
                    execution_ms,
                )
                .await?;
                latest = migration.version;
                info!(
                    version = migration.version,
                    name = migration.name,
                    execution_ms,
                    checksum = %checksum,
                    "Applied database migration"
                );
            }
            Err(err) => {
                error!(
                    version = migration.version,
                    name = migration.name,
                    execution_ms,
                    error = %err,
                    "Database migration failed"
                );
                let _ = upsert_migration_record(
                    pool,
                    migration.version,
                    migration.name,
                    &checksum,
                    STATUS_FAILED,
                    execution_ms,
                )
                .await;
                return Err(err);
            }
        }
    }

    Ok(latest)
}

pub async fn current_version(pool: &MySqlPool) -> Result<u32, sqlx::Error> {
    let version: Option<u32> =
        sqlx::query_scalar("SELECT MAX(version) FROM schema_migrations WHERE status = ?")
            .bind(STATUS_APPLIED)
            .fetch_one(pool)
            .await?;
    Ok(version.unwrap_or(0))
}

fn validate_and_plan<'a>(
    migrations: &'a [Migration],
    applied: &BTreeMap<u32, AppliedMigrationRow>,
) -> Result<Vec<&'a Migration>, String> {
    if migrations.is_empty() {
        return Err("Migration registry cannot be empty.".to_string());
    }

    for (expected_idx, migration) in migrations.iter().enumerate() {
        let expected_version = u32::try_from(expected_idx)
            .map_err(|_| "Too many migrations registered".to_string())?;
        if migration.version != expected_version {
            return Err(format!(
                "Migration registry must be contiguous starting at v0 (expected v{expected_version}, found v{}).",
                migration.version
            ));
        }
        if migration.name.trim().is_empty() || migration.name.len() > 128 {
            return Err(format!(
                "Migration v{} has an invalid name '{}'.",
                migration.version, migration.name
            ));
        }
        if migration.checksum_inputs.is_empty() {
            return Err(format!(
                "Migration v{} ('{}') must declare checksum_inputs.",
                migration.version, migration.name
            ));
        }
    }

    let latest_supported = migrations.last().map(|m| m.version).unwrap_or_default();

    for row in applied.values() {
        if row.status != STATUS_APPLIED {
            return Err(format!(
                "Database migration v{} ('{}') is in '{}' state; repair the schema and clear or fix its record before retrying.",
                row.version, row.name, row.status
            ));
        }
        let Some(expected) = migrations.get(row.version as usize) else {
            return Err(format!(
                "Applied database migration v{} ('{}') is unknown to this binary (latest supported is v{latest_supported}).",
                row.version, row.name
            ));
        };
        if row.name != expected.name {
            return Err(format!(
                "Migration name mismatch at v{}: expected '{}', found '{}'.",
                row.version, expected.name, row.name
            ));
        }
        let expected_checksum = expected.checksum();
        if row.checksum != expected_checksum {
            return Err(format!(
                "Checksum mismatch for migration v{} ('{}'): expected {expected_checksum}, found {}.",
                row.version, expected.name, row.checksum
            ));
        }
    }

    if let Some(&highest_applied) = applied.keys().next_back() {
        for migration in migrations
            .iter()
            .take_while(|m| m.version < highest_applied)
        {
            if !applied.contains_key(&migration.version) {
                return Err(format!(
                    "Database migration gap detected: v{} ('{}') is missing before applied v{highest_applied}.",
                    migration.version, migration.name
                ));
            }
        }
    }

    Ok(migrations
        .iter()
        .filter(|m| !applied.contains_key(&m.version))
        .collect())
}

fn normalize_sql_for_checksum(sql: &str) -> String {
    let mut out = String::with_capacity(sql.len());
    let mut prev_ws = false;
    for ch in sql.trim().chars() {
        if ch.is_ascii_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    out
}

fn compute_migration_checksum(version: u32, name: &str, statements: &[&str]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(CHECKSUM_DOMAIN);
    hasher.update(version.to_be_bytes());
    hasher.update((name.len() as u64).to_be_bytes());
    hasher.update(name.as_bytes());
    hasher.update((statements.len() as u64).to_be_bytes());
    for stmt in statements {
        let normalized = normalize_sql_for_checksum(stmt);
        hasher.update((normalized.len() as u64).to_be_bytes());
        hasher.update(normalized.as_bytes());
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        let _ = write!(hex, "{b:02x}");
    }
    hex
}

async fn upsert_migration_record(
    pool: &MySqlPool,
    version: u32,
    name: &str,
    checksum: &str,
    status: &str,
    execution_ms: u64,
) -> Result<(), sqlx::Error> {
    let now = Utc::now().timestamp_millis().max(0) as u64;
    sqlx::query(
        r#"
        INSERT INTO schema_migrations (version, name, checksum, status, execution_ms, applied_at)
        VALUES (?, ?, ?, ?, ?, ?)
        ON DUPLICATE KEY UPDATE
            name = VALUES(name),
            checksum = VALUES(checksum),
            status = VALUES(status),
            execution_ms = VALUES(execution_ms),
            applied_at = VALUES(applied_at)
        "#,
    )
    .bind(version)
    .bind(name)
    .bind(checksum)
    .bind(status)
    .bind(execution_ms)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(())
}

fn validate_sql_identifier(ident: &str) -> Result<&str, sqlx::Error> {
    if ident.is_empty() || ident.len() > 64 {
        return Err(sqlx::Error::Protocol(format!(
            "Invalid SQL identifier length: '{ident}'"
        )));
    }
    let mut bytes = ident.bytes();
    let Some(first) = bytes.next() else {
        return Err(sqlx::Error::Protocol("Empty SQL identifier".to_string()));
    };
    if !(first.is_ascii_alphabetic() || first == b'_')
        || !bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Err(sqlx::Error::Protocol(format!(
            "Invalid SQL identifier '{ident}'"
        )));
    }
    Ok(ident)
}

#[allow(dead_code)]
async fn column_exists(
    pool: &MySqlPool,
    table: &str,
    column_name: &str,
) -> Result<bool, sqlx::Error> {
    let exists: Option<(i32,)> = sqlx::query_as(
        r#"
        SELECT 1
        FROM INFORMATION_SCHEMA.COLUMNS
        WHERE TABLE_SCHEMA = DATABASE()
          AND TABLE_NAME = ?
          AND COLUMN_NAME = ?
        LIMIT 1
        "#,
    )
    .bind(table)
    .bind(column_name)
    .fetch_optional(pool)
    .await?;
    Ok(exists.is_some())
}

#[allow(dead_code)]
async fn index_exists(
    pool: &MySqlPool,
    table: &str,
    index_name: &str,
) -> Result<bool, sqlx::Error> {
    let exists: Option<(i32,)> = sqlx::query_as(
        r#"
        SELECT 1
        FROM INFORMATION_SCHEMA.STATISTICS
        WHERE TABLE_SCHEMA = DATABASE()
          AND TABLE_NAME = ?
          AND INDEX_NAME = ?
        LIMIT 1
        "#,
    )
    .bind(table)
    .bind(index_name)
    .fetch_optional(pool)
    .await?;
    Ok(exists.is_some())
}

#[allow(dead_code)]
async fn foreign_key_exists(
    pool: &MySqlPool,
    table: &str,
    constraint_name: &str,
) -> Result<bool, sqlx::Error> {
    let exists: Option<(i32,)> = sqlx::query_as(
        r#"
        SELECT 1
        FROM INFORMATION_SCHEMA.TABLE_CONSTRAINTS
        WHERE TABLE_SCHEMA = DATABASE()
          AND TABLE_NAME = ?
          AND CONSTRAINT_TYPE = 'FOREIGN KEY'
          AND CONSTRAINT_NAME = ?
        LIMIT 1
        "#,
    )
    .bind(table)
    .bind(constraint_name)
    .fetch_optional(pool)
    .await?;
    Ok(exists.is_some())
}

#[allow(dead_code)]
pub(super) async fn ensure_column(
    pool: &MySqlPool,
    table: &str,
    column_name: &str,
    alter_sql: &str,
) -> Result<(), sqlx::Error> {
    if !column_exists(pool, table, column_name).await? {
        sqlx::query(alter_sql).execute(pool).await?;
    }
    Ok(())
}

#[allow(dead_code)]
pub(super) async fn drop_column_if_exists(
    pool: &MySqlPool,
    table: &str,
    column_name: &str,
) -> Result<(), sqlx::Error> {
    let table = validate_sql_identifier(table)?;
    let column_name = validate_sql_identifier(column_name)?;
    if column_exists(pool, table, column_name).await? {
        let sql = format!("ALTER TABLE `{table}` DROP COLUMN `{column_name}`");
        sqlx::query(&sql).execute(pool).await?;
    }
    Ok(())
}

#[allow(dead_code)]
pub(super) async fn ensure_index(
    pool: &MySqlPool,
    table: &str,
    index_name: &str,
    alter_sql: &str,
) -> Result<(), sqlx::Error> {
    if !index_exists(pool, table, index_name).await? {
        sqlx::query(alter_sql).execute(pool).await?;
    }
    Ok(())
}

#[allow(dead_code)]
pub(super) async fn drop_index_if_exists(
    pool: &MySqlPool,
    table: &str,
    index_name: &str,
) -> Result<(), sqlx::Error> {
    let table = validate_sql_identifier(table)?;
    let index_name = validate_sql_identifier(index_name)?;
    if index_exists(pool, table, index_name).await? {
        let sql = format!("ALTER TABLE `{table}` DROP INDEX `{index_name}`");
        sqlx::query(&sql).execute(pool).await?;
    }
    Ok(())
}

#[allow(dead_code)]
pub(super) async fn ensure_foreign_key(
    pool: &MySqlPool,
    table: &str,
    constraint_name: &str,
    alter_sql: &str,
) -> Result<(), sqlx::Error> {
    if !foreign_key_exists(pool, table, constraint_name).await? {
        sqlx::query(alter_sql).execute(pool).await?;
    }
    Ok(())
}

#[allow(dead_code)]
pub(super) async fn drop_foreign_key_if_exists(
    pool: &MySqlPool,
    table: &str,
    constraint_name: &str,
) -> Result<(), sqlx::Error> {
    let table = validate_sql_identifier(table)?;
    let constraint_name = validate_sql_identifier(constraint_name)?;
    if foreign_key_exists(pool, table, constraint_name).await? {
        let sql = format!("ALTER TABLE `{table}` DROP FOREIGN KEY `{constraint_name}`");
        sqlx::query(&sql).execute(pool).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noop_runner(_pool: &MySqlPool) -> MigrationFuture<'_> {
        Box::pin(async { Ok(()) })
    }

    const STMT_V0: &[&str] = &["CREATE TABLE foo (id INT)"];
    const STMT_V1: &[&str] = &["ALTER TABLE foo ADD COLUMN bar INT"];

    fn applied_row(m: &Migration, status: &str) -> AppliedMigrationRow {
        AppliedMigrationRow {
            version: m.version,
            name: m.name.to_string(),
            checksum: m.checksum(),
            status: status.to_string(),
        }
    }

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

    #[test]
    fn checksum_ignores_insignificant_whitespace_and_detects_sql_changes() {
        let a = compute_migration_checksum(0, "initial_schema", &["CREATE TABLE  t\n(\tid INT)"]);
        let b = compute_migration_checksum(0, "initial_schema", &["CREATE TABLE t ( id INT)"]);
        let c = compute_migration_checksum(0, "initial_schema", &["CREATE TABLE t ( id BIGINT)"]);
        assert_eq!(a, b);
        assert_ne!(a, c);
    }

    #[test]
    fn validate_and_plan_detects_drift_gaps_failed_and_unknown_versions() {
        let reg = &[
            Migration {
                version: 0,
                name: "initial_schema",
                checksum_inputs: STMT_V0,
                apply: noop_runner,
            },
            Migration {
                version: 1,
                name: "add_bar",
                checksum_inputs: STMT_V1,
                apply: noop_runner,
            },
        ];

        // Up to date at v0 -> schedules only v1
        let mut applied = BTreeMap::new();
        applied.insert(0, applied_row(&reg[0], STATUS_APPLIED));
        let pending = validate_and_plan(reg, &applied).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].version, 1);

        // Both applied -> schedules nothing
        applied.insert(1, applied_row(&reg[1], STATUS_APPLIED));
        assert!(validate_and_plan(reg, &applied).unwrap().is_empty());

        // Checksum drift triggers error
        let mut drifted = applied.clone();
        drifted.get_mut(&0).unwrap().checksum = "0".repeat(64);
        assert!(
            validate_and_plan(reg, &drifted)
                .unwrap_err()
                .contains("Checksum mismatch")
        );

        // Name drift triggers error
        let mut renamed = applied.clone();
        renamed.get_mut(&0).unwrap().name = "other".to_string();
        assert!(
            validate_and_plan(reg, &renamed)
                .unwrap_err()
                .contains("name mismatch")
        );

        // Failed row blocks startup
        let mut failed = BTreeMap::new();
        failed.insert(0, applied_row(&reg[0], STATUS_FAILED));
        assert!(
            validate_and_plan(reg, &failed)
                .unwrap_err()
                .contains("failed")
        );

        // Gap: v1 applied without v0
        let mut gap = BTreeMap::new();
        gap.insert(1, applied_row(&reg[1], STATUS_APPLIED));
        assert!(
            validate_and_plan(reg, &gap)
                .unwrap_err()
                .contains("gap detected")
        );

        // Unknown newer migration in DB triggers error
        let mut future = applied;
        future.insert(
            2,
            AppliedMigrationRow {
                version: 2,
                name: "future_mig".to_string(),
                checksum: "a".repeat(64),
                status: STATUS_APPLIED.to_string(),
            },
        );
        assert!(
            validate_and_plan(reg, &future)
                .unwrap_err()
                .contains("unknown to this binary")
        );
    }

    #[test]
    fn validate_sql_identifier_rejects_unsafe_inputs() {
        assert!(validate_sql_identifier("users").is_ok());
        assert!(validate_sql_identifier("_idx_audit_1").is_ok());
        assert!(validate_sql_identifier("").is_err());
        assert!(validate_sql_identifier("1abc").is_err());
        assert!(validate_sql_identifier("users; DROP TABLE guilds").is_err());
        assert!(validate_sql_identifier("bad`name").is_err());
        assert!(validate_sql_identifier(&"a".repeat(65)).is_err());
    }
}
