use std::collections::HashSet;
use std::hash::Hash;

use sqlx::{MySql, QueryBuilder};

use crate::AppState;
use crate::constants::audit_log::JoinSourceType;
use crate::constants::flags::PermissionFlags;
use crate::constants::limits::{
    DEFAULT_MEMBER_SEARCH_LIMIT, MAX_MEMBER_SEARCH_FILTER_ITEMS, MAX_MEMBER_SEARCH_LIMIT,
    MAX_SEARCH_QUERY_LENGTH,
};
use crate::error::{AppError, ValidationCode};
use crate::models::guild_member::{
    GuildMemberSearchResponse, GuildMemberSearchResult, GuildMemberSearchRow,
    GuildMemberSearchSupplemental,
};
use crate::models::rest::guilds::{GuildMemberSearchRequest, MemberSearchSortBy, SortOrder};
use crate::services::{permission_service, queries};
use crate::utils::snowflake::validate_snowflake;
use crate::utils::validation::{escape_like, reject_control_chars};

const MEMBERS_SEARCH_PERMS: PermissionFlags = PermissionFlags::from_bits_truncate(
    PermissionFlags::MANAGE_GUILD.bits()
        | PermissionFlags::MANAGE_ROLES.bits()
        | PermissionFlags::MANAGE_NICKNAMES.bits()
        | PermissionFlags::BAN_MEMBERS.bits()
        | PermissionFlags::MODERATE_MEMBERS.bits()
        | PermissionFlags::KICK_MEMBERS.bits(),
);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedMemberSearch {
    pub query: String,
    pub limit: u32,
    pub offset: u64,
    pub role_ids: Vec<String>,
    pub joined_at_gte: Option<i64>,
    pub joined_at_lte: Option<i64>,
    pub join_source_type: Vec<u8>,
    pub source_invite_code: Vec<String>,
    pub is_bot: Option<bool>,
    pub user_created_at_gte: Option<i64>,
    pub user_created_at_lte: Option<i64>,
    pub sort_by: MemberSearchSortBy,
    pub sort_order: SortOrder,
}

fn dedup_preserve_order<T: Eq + Hash + Clone>(items: Vec<T>) -> Vec<T> {
    let mut seen = HashSet::with_capacity(items.len());
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        if seen.insert(item.clone()) {
            out.push(item);
        }
    }
    out
}

fn validate_filter_len<T>(field: &str, items: &[T]) -> Result<(), AppError> {
    if items.len() > MAX_MEMBER_SEARCH_FILTER_ITEMS {
        return Err(AppError::validation(
            field,
            ValidationCode::ValueMustBeIntegerInRange,
            format!("Cannot filter by more than {MAX_MEMBER_SEARCH_FILTER_ITEMS} items."),
        ));
    }
    Ok(())
}

/// Validates and normalizes `POST /guilds/{guild_id}/members-search` request parameters.
pub fn validate_member_search_request(
    req: GuildMemberSearchRequest,
) -> Result<ValidatedMemberSearch, AppError> {
    let query = match req.query {
        Some(raw) => {
            if raw.chars().count() > MAX_SEARCH_QUERY_LENGTH {
                return Err(AppError::validation(
                    "query",
                    ValidationCode::StringLengthInvalid,
                    format!("Query must not exceed {MAX_SEARCH_QUERY_LENGTH} characters."),
                ));
            }
            reject_control_chars("query", &raw)?;
            raw.trim().to_string()
        }
        None => String::new(),
    };

    let limit = req.limit.unwrap_or(DEFAULT_MEMBER_SEARCH_LIMIT);
    if !(1..=MAX_MEMBER_SEARCH_LIMIT).contains(&limit) {
        return Err(AppError::validation(
            "limit",
            ValidationCode::ValueMustBeIntegerInRange,
            format!("Limit must be between 1 and {MAX_MEMBER_SEARCH_LIMIT}."),
        ));
    }

    let raw_offset = req.offset.unwrap_or(0);
    if raw_offset < 0 {
        return Err(AppError::validation(
            "offset",
            ValidationCode::ValueMustBeIntegerInRange,
            "Offset must be at least 0.",
        ));
    }

    let role_ids = match req.role_ids {
        Some(ids) => {
            validate_filter_len("role_ids", &ids)?;
            for id in &ids {
                validate_snowflake("role_ids", id)?;
            }
            dedup_preserve_order(ids)
        }
        None => Vec::new(),
    };

    let join_source_type = match req.join_source_type {
        Some(types) => {
            validate_filter_len("join_source_type", &types)?;
            for &kind in &types {
                if !JoinSourceType::is_valid_u8(kind) {
                    return Err(AppError::validation(
                        "join_source_type",
                        ValidationCode::InvalidFormat,
                        "Invalid join source type.",
                    ));
                }
            }
            dedup_preserve_order(types)
        }
        None => Vec::new(),
    };

    let source_invite_code = match req.source_invite_code {
        Some(codes) => {
            validate_filter_len("source_invite_code", &codes)?;
            for code in &codes {
                reject_control_chars("source_invite_code", code)?;
            }
            dedup_preserve_order(codes)
        }
        None => Vec::new(),
    };

    Ok(ValidatedMemberSearch {
        query,
        limit,
        offset: raw_offset as u64,
        role_ids,
        joined_at_gte: req.joined_at_gte,
        joined_at_lte: req.joined_at_lte,
        join_source_type,
        source_invite_code,
        is_bot: req.is_bot,
        user_created_at_gte: req.user_created_at_gte,
        user_created_at_lte: req.user_created_at_lte,
        sort_by: req.sort_by.unwrap_or_default(),
        sort_order: req.sort_order.unwrap_or_default(),
    })
}

fn push_secs_range(
    qb: &mut QueryBuilder<'_, MySql>,
    column: &str,
    gte: Option<i64>,
    lte: Option<i64>,
) {
    if let Some(secs) = gte
        && secs > 0
    {
        qb.push(" AND ");
        qb.push(column);
        qb.push(" >= ");
        qb.push_bind((secs as u64).saturating_mul(1000));
    }
    if let Some(secs) = lte {
        if secs < 0 {
            qb.push(" AND 1 = 0");
        } else {
            qb.push(" AND ");
            qb.push(column);
            qb.push(" <= ");
            qb.push_bind((secs as u64).saturating_mul(1000).saturating_add(999));
        }
    }
}

fn push_member_search_filters(
    qb: &mut QueryBuilder<'_, MySql>,
    guild_id: &str,
    params: &ValidatedMemberSearch,
    can_view_inviter: bool,
) {
    qb.push(" WHERE gm.guild_id = ");
    qb.push_bind(guild_id.to_string());

    if !params.query.is_empty() {
        let pattern = format!("%{}%", escape_like(&params.query.to_lowercase()));
        qb.push(" AND (LOWER(u.username) LIKE ");
        qb.push_bind(pattern.clone());
        qb.push(" ESCAPE '!' OR u.discriminator LIKE ");
        qb.push_bind(pattern.clone());
        qb.push(" ESCAPE '!' OR LOWER(COALESCE(u.global_name, '')) LIKE ");
        qb.push_bind(pattern.clone());
        qb.push(" ESCAPE '!' OR LOWER(COALESCE(gm.nick, '')) LIKE ");
        qb.push_bind(pattern.clone());
        qb.push(" ESCAPE '!' OR gm.user_id LIKE ");
        qb.push_bind(pattern);
        qb.push(" ESCAPE '!')");
    }

    for role_id in &params.role_ids {
        if role_id == guild_id {
            continue;
        }
        qb.push(" AND EXISTS (SELECT 1 FROM guild_member_roles gmr WHERE gmr.guild_id = gm.guild_id AND gmr.user_id = gm.user_id AND gmr.role_id = ");
        qb.push_bind(role_id.clone());
        qb.push(")");
    }

    push_secs_range(
        qb,
        "gm.joined_at",
        params.joined_at_gte,
        params.joined_at_lte,
    );
    push_secs_range(
        qb,
        "u.created_at",
        params.user_created_at_gte,
        params.user_created_at_lte,
    );

    if let Some(is_bot) = params.is_bot {
        qb.push(" AND u.bot = ");
        qb.push_bind(is_bot);
    }

    if can_view_inviter && !params.join_source_type.is_empty() {
        qb.push(" AND gm.join_source_type IN (");
        let mut sep = qb.separated(", ");
        for &kind in &params.join_source_type {
            sep.push_bind(kind);
        }
        qb.push(")");
    }

    if can_view_inviter && !params.source_invite_code.is_empty() {
        qb.push(" AND gm.source_invite_code IN (");
        let mut sep = qb.separated(", ");
        for code in &params.source_invite_code {
            sep.push_bind(code.clone());
        }
        qb.push(")");
    }
}

/// Searches and filters guild members for moderation (`POST /guilds/{guild_id}/members-search`).
pub async fn search_guild_members(
    state: &AppState,
    guild_id: &str,
    actor_id: &str,
    payload: GuildMemberSearchRequest,
) -> Result<GuildMemberSearchResponse, AppError> {
    let params = validate_member_search_request(payload)?;

    let perms = permission_service::compute_guild_permissions(state, guild_id, actor_id).await?;
    if !perms.intersects(MEMBERS_SEARCH_PERMS) {
        return Err(AppError::missing_permissions());
    }
    let can_view_inviter = perms.contains(PermissionFlags::MANAGE_GUILD);

    let mut count_qb = QueryBuilder::<MySql>::new(
        "SELECT COUNT(*) FROM guild_members gm INNER JOIN users u ON u.id = gm.user_id",
    );
    push_member_search_filters(&mut count_qb, guild_id, &params, can_view_inviter);
    let total_raw: i64 = count_qb.build_query_scalar().fetch_one(&state.db).await?;
    let total_result_count = total_raw.max(0) as u64;

    if total_result_count == 0 || params.offset >= total_result_count {
        return Ok(GuildMemberSearchResponse {
            guild_id: guild_id.to_string(),
            members: Vec::new(),
            page_result_count: 0,
            total_result_count,
            indexing: false,
        });
    }

    let mut qb = QueryBuilder::<MySql>::new(
        "SELECT gm.user_id, gm.joined_at, gm.nick, gm.join_source_type, gm.source_invite_code, gm.inviter_id, u.username, u.discriminator, u.global_name, u.bot FROM guild_members gm INNER JOIN users u ON u.id = gm.user_id",
    );
    push_member_search_filters(&mut qb, guild_id, &params, can_view_inviter);

    if params.sort_by == MemberSearchSortBy::Relevance && !params.query.is_empty() {
        let exact = params.query.to_lowercase();
        let prefix = format!("{}%", escape_like(&exact));
        qb.push(" ORDER BY CASE WHEN LOWER(COALESCE(gm.nick, '')) = ");
        qb.push_bind(exact.clone());
        qb.push(" OR LOWER(u.username) = ");
        qb.push_bind(exact.clone());
        qb.push(" OR LOWER(COALESCE(u.global_name, '')) = ");
        qb.push_bind(exact.clone());
        qb.push(" OR gm.user_id = ");
        qb.push_bind(exact);
        qb.push(" THEN 0 WHEN LOWER(COALESCE(gm.nick, '')) LIKE ");
        qb.push_bind(prefix.clone());
        qb.push(" ESCAPE '!' OR LOWER(u.username) LIKE ");
        qb.push_bind(prefix.clone());
        qb.push(" ESCAPE '!' OR LOWER(COALESCE(u.global_name, '')) LIKE ");
        qb.push_bind(prefix);
        qb.push(" ESCAPE '!' THEN 1 ELSE 2 END ASC, gm.joined_at DESC, gm.user_id ASC");
    } else {
        match params.sort_order {
            SortOrder::Asc => qb.push(" ORDER BY gm.joined_at ASC, gm.user_id ASC"),
            SortOrder::Desc => qb.push(" ORDER BY gm.joined_at DESC, gm.user_id ASC"),
        };
    }

    qb.push(" LIMIT ");
    qb.push_bind(params.limit as u64);
    qb.push(" OFFSET ");
    qb.push_bind(params.offset);

    let rows: Vec<GuildMemberSearchRow> = qb.build_query_as().fetch_all(&state.db).await?;
    let user_ids: Vec<String> = rows.iter().map(|r| r.user_id.clone()).collect();
    let mut roles_by_user =
        queries::fetch_member_roles_for_users(&state.db, guild_id, &user_ids).await?;

    let members: Vec<GuildMemberSearchResult> = rows
        .into_iter()
        .map(|row| {
            let role_ids = roles_by_user.remove(&row.user_id).unwrap_or_default();
            let supplemental = if can_view_inviter {
                GuildMemberSearchSupplemental {
                    join_source_type: row.join_source_type,
                    source_invite_code: row.source_invite_code,
                    inviter_id: row.inviter_id,
                }
            } else {
                GuildMemberSearchSupplemental::default()
            };

            GuildMemberSearchResult {
                id: format!("{guild_id}_{}", row.user_id),
                guild_id: guild_id.to_string(),
                user_id: row.user_id,
                username: row.username,
                discriminator: row.discriminator,
                global_name: row.global_name,
                nickname: row.nick,
                role_ids,
                joined_at: row.joined_at / 1000,
                supplemental,
                is_bot: row.bot,
            }
        })
        .collect();

    Ok(GuildMemberSearchResponse {
        guild_id: guild_id.to_string(),
        page_result_count: members.len(),
        members,
        total_result_count,
        indexing: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_member_search_defaults_and_bounds() {
        let valid = validate_member_search_request(GuildMemberSearchRequest {
            query: Some("  alice  ".to_string()),
            role_ids: Some(vec![
                "111".to_string(),
                "111".to_string(),
                "222".to_string(),
            ]),
            join_source_type: Some(vec![1, 6, 1]),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(valid.query, "alice");
        assert_eq!(valid.limit, DEFAULT_MEMBER_SEARCH_LIMIT);
        assert_eq!(valid.offset, 0);
        assert_eq!(valid.role_ids, vec!["111", "222"]);
        assert_eq!(valid.join_source_type, vec![1, 6]);
        assert_eq!(valid.sort_by, MemberSearchSortBy::JoinedAt);
        assert_eq!(valid.sort_order, SortOrder::Desc);

        assert!(
            validate_member_search_request(GuildMemberSearchRequest {
                limit: Some(0),
                ..Default::default()
            })
            .is_err()
        );
        assert!(
            validate_member_search_request(GuildMemberSearchRequest {
                limit: Some(MAX_MEMBER_SEARCH_LIMIT + 1),
                ..Default::default()
            })
            .is_err()
        );
        assert!(
            validate_member_search_request(GuildMemberSearchRequest {
                offset: Some(-1),
                ..Default::default()
            })
            .is_err()
        );
        assert!(
            validate_member_search_request(GuildMemberSearchRequest {
                query: Some("a".repeat(MAX_SEARCH_QUERY_LENGTH + 1)),
                ..Default::default()
            })
            .is_err()
        );
        assert!(
            validate_member_search_request(GuildMemberSearchRequest {
                role_ids: Some((0..=10).map(|i| (1000 + i).to_string()).collect()),
                ..Default::default()
            })
            .is_err()
        );
        assert!(
            validate_member_search_request(GuildMemberSearchRequest {
                join_source_type: Some(vec![5]),
                ..Default::default()
            })
            .is_err()
        );
    }

    #[test]
    fn serializes_member_search_result_and_supplemental_per_fluxer_spec() {
        let res = GuildMemberSearchResult {
            id: "100_200".to_string(),
            guild_id: "100".to_string(),
            user_id: "200".to_string(),
            username: "ada".to_string(),
            discriminator: "0042".to_string(),
            global_name: Some("Ada".to_string()),
            nickname: None,
            role_ids: vec!["300".to_string()],
            joined_at: 1_755_158_400,
            supplemental: GuildMemberSearchSupplemental::default(),
            is_bot: false,
        };
        let val = serde_json::to_value(&res).unwrap();
        assert_eq!(val["id"], "100_200");
        assert!(val["nickname"].is_null());
        assert!(val["supplemental"]["join_source_type"].is_null());
        assert!(val["supplemental"]["source_invite_code"].is_null());
        assert!(val["supplemental"]["inviter_id"].is_null());
        assert_eq!(val["joined_at"], 1_755_158_400);
        assert_eq!(val["is_bot"], false);
    }
}
