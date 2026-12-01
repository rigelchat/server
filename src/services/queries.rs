use std::collections::HashMap;

use sqlx::{Executor, MySql, MySqlPool, QueryBuilder};

use crate::error::AppError;
use crate::models::channel::{ChannelOverwriteRow, PermissionOverwrite};
use crate::models::guild_member::GuildMemberRole;

pub async fn fetch_member_roles<'e, E>(
    executor: E,
    guild_id: &str,
    user_id: &str,
) -> Result<Vec<String>, AppError>
where
    E: Executor<'e, Database = MySql>,
{
    let roles = sqlx::query_scalar(
        "SELECT role_id FROM guild_member_roles WHERE guild_id = ? AND user_id = ? AND role_id != ?",
    )
    .bind(guild_id)
    .bind(user_id)
    .bind(guild_id)
    .fetch_all(executor)
    .await?;

    Ok(roles)
}

pub async fn fetch_guild_member_roles_map<'e, E>(
    executor: E,
    guild_id: &str,
) -> Result<HashMap<String, Vec<String>>, AppError>
where
    E: Executor<'e, Database = MySql>,
{
    let rows = sqlx::query_as::<_, GuildMemberRole>(
        "SELECT user_id, role_id FROM guild_member_roles WHERE guild_id = ? AND role_id != ?",
    )
    .bind(guild_id)
    .bind(guild_id)
    .fetch_all(executor)
    .await?;

    let mut map: HashMap<String, Vec<String>> = HashMap::new();
    for r in rows {
        map.entry(r.user_id).or_default().push(r.role_id);
    }
    Ok(map)
}

/// Fetches non-`@everyone` role IDs for a specific batch of guild members.
pub async fn fetch_member_roles_for_users(
    db: &MySqlPool,
    guild_id: &str,
    user_ids: &[String],
) -> Result<HashMap<String, Vec<String>>, AppError> {
    let mut map: HashMap<String, Vec<String>> = HashMap::new();
    if user_ids.is_empty() {
        return Ok(map);
    }

    for chunk in user_ids.chunks(500) {
        let mut qb = QueryBuilder::<MySql>::new(
            "SELECT user_id, role_id FROM guild_member_roles WHERE guild_id = ",
        );
        qb.push_bind(guild_id);
        qb.push(" AND role_id != ");
        qb.push_bind(guild_id);
        qb.push(" AND user_id IN (");
        let mut sep = qb.separated(", ");
        for uid in chunk {
            sep.push_bind(uid);
        }
        qb.push(")");

        let rows = qb.build_query_as::<GuildMemberRole>().fetch_all(db).await?;
        for r in rows {
            map.entry(r.user_id).or_default().push(r.role_id);
        }
    }

    Ok(map)
}

pub async fn fetch_channel_overwrites<'e, E>(
    executor: E,
    channel_id: &str,
) -> Result<Vec<PermissionOverwrite>, AppError>
where
    E: Executor<'e, Database = MySql>,
{
    let rows = sqlx::query_as::<_, ChannelOverwriteRow>(
        "SELECT channel_id, type, target_id, allow, deny FROM channel_permission_overwrites WHERE channel_id = ?",
    )
    .bind(channel_id)
    .fetch_all(executor)
    .await?;

    Ok(rows.into_iter().map(PermissionOverwrite::from).collect())
}

pub async fn fetch_channel_overwrites_map(
    conn: &mut sqlx::MySqlConnection,
    channel_ids: &[String],
) -> Result<HashMap<String, Vec<PermissionOverwrite>>, AppError> {
    let mut map: HashMap<String, Vec<PermissionOverwrite>> = HashMap::new();
    if channel_ids.is_empty() {
        return Ok(map);
    }

    for chunk in channel_ids.chunks(500) {
        let mut qb = QueryBuilder::<MySql>::new(
            "SELECT channel_id, type, target_id, allow, deny FROM channel_permission_overwrites WHERE channel_id IN (",
        );
        let mut sep = qb.separated(", ");
        for cid in chunk {
            sep.push_bind(cid);
        }
        qb.push(")");

        let rows = qb
            .build_query_as::<ChannelOverwriteRow>()
            .fetch_all(&mut *conn)
            .await?;
        for r in rows {
            map.entry(r.channel_id.clone())
                .or_default()
                .push(PermissionOverwrite::from(r));
        }
    }

    Ok(map)
}
