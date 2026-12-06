use sqlx::mysql::MySqlPool;

use crate::db::migrations::{Migration, MigrationFuture};
use crate::db::schema;

fn apply(pool: &MySqlPool) -> MigrationFuture<'_> {
    Box::pin(schema::apply(pool))
}

pub(in crate::db::migrations) const MIGRATION: Migration = Migration {
    version: 0,
    name: "initial_schema",
    checksum_inputs: schema::INITIAL_SCHEMA_STATEMENTS,
    apply,
};
