use sqlx::mysql::MySqlPool;

use crate::db::migrations::helpers::{column_charset_and_collation, validate_sql_identifier};
use crate::db::migrations::{Migration, MigrationFuture};

const CHECKSUM_INPUTS: &[&str] =
    &["ALTER TABLE user_profiles MODIFY COLUMN bio VARCHAR(1024) DEFAULT NULL"];

fn apply(pool: &MySqlPool) -> MigrationFuture<'_> {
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

pub(in crate::db::migrations) const MIGRATION: Migration = Migration {
    version: 5,
    name: "expand_user_profile_bio",
    checksum_inputs: CHECKSUM_INPUTS,
    apply,
};
