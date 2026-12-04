#![allow(dead_code)]

use sqlx::mysql::MySqlPool;

pub(super) fn validate_sql_identifier(ident: &str) -> Result<&str, sqlx::Error> {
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

pub(super) async fn column_charset_and_collation(
    pool: &MySqlPool,
    table: &str,
    column_name: &str,
) -> Result<(String, String), sqlx::Error> {
    let raw: Option<(Option<String>, Option<String>)> = sqlx::query_as(
        r#"
        SELECT CHARACTER_SET_NAME, COLLATION_NAME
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

    let (charset, collation) = match raw {
        Some((Some(cs), Some(coll))) => (cs, coll),
        _ => ("utf8mb4".to_string(), "utf8mb4_unicode_ci".to_string()),
    };
    validate_sql_identifier(&charset)?;
    validate_sql_identifier(&collation)?;
    Ok((charset, collation))
}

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
