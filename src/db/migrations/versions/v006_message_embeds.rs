use sqlx::mysql::MySqlPool;

use crate::db::migrations::helpers::ensure_column;
use crate::db::migrations::{Migration, MigrationFuture};

const ALTER_SQL: &str = "ALTER TABLE messages ADD COLUMN embeds_json MEDIUMTEXT DEFAULT NULL";
const CHECKSUM_INPUTS: &[&str] = &[ALTER_SQL];

fn apply(pool: &MySqlPool) -> MigrationFuture<'_> {
    Box::pin(async move {
        ensure_column(pool, "messages", "embeds_json", ALTER_SQL).await?;
        Ok(())
    })
}

pub(in crate::db::migrations) const MIGRATION: Migration = Migration {
    version: 6,
    name: "message_embeds",
    checksum_inputs: CHECKSUM_INPUTS,
    apply,
};
