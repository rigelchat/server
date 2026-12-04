use std::collections::{HashMap, HashSet};

use chrono::Utc;
use sqlx::{Executor, FromRow, MySql, QueryBuilder};

use crate::AppState;
use crate::constants::channel::{ChannelType, OverwriteType};
use crate::constants::flags::PermissionFlags;
use crate::constants::gateway::events;
use crate::constants::guild::{
    DEFAULT_PRIMARY_LANGUAGE, DiscoveryApplicationStatus, DiscoveryCategory, VerificationLevel,
    effective_guild_features, normalize_primary_language,
};
use crate::constants::limits::{
    DEFAULT_DISCOVERY_LIMIT, MAX_DISCOVERY_CUSTOM_TAGS, MAX_DISCOVERY_DESCRIPTION_LENGTH,
    MAX_DISCOVERY_LIMIT, MAX_DISCOVERY_TAG_LENGTH, MAX_SEARCH_QUERY_LENGTH,
    MIN_DISCOVERY_DESCRIPTION_LENGTH, MIN_DISCOVERY_TAG_LENGTH,
};
use crate::error::{AppError, ValidationCode};
use crate::models::channel::PermissionOverwrite;
use crate::models::guild::{Guild, GuildRow};
use crate::models::rest::discoverable_guilds::{
    DiscoverableGuild as RestDiscoverableGuild, DiscoverableGuildsResponse,
};
use crate::models::rest::discovery::{
    ApplyDiscoveryRequest, CategoryCount, DiscoverableGuild, DiscoveryApplicationResponse,
    DiscoveryChannelPreviewResponse, DiscoveryPreviewChannel, DiscoveryPreviewGuild,
    DiscoverySearchQuery, DiscoveryStatusResponse, EditDiscoveryApplicationRequest,
    GuildDiscoveryResponse,
};
use crate::services::entitlement_service::visible_guild_splash;
use crate::services::permission_service;
use crate::utils::snowflake::validate_snowflake;
use crate::utils::validation::reject_control_chars;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiscoverySortBy {
    Relevance,
    MemberCount,
    OnlineCount,
}

#[derive(FromRow)]
struct ListedGuildRow {
    id: String,
    name: String,
    icon: Option<String>,
    banner: Option<String>,
    verification_level: u8,
    description: String,
    category_type: u8,
    primary_language: String,
    member_count: i64,
    feature_flags: u32,
}

#[derive(FromRow)]
struct LegacyDiscoverableGuildRow {
    id: String,
    name: String,
    icon: Option<String>,
    banner: Option<String>,
    splash: Option<String>,
    description: Option<String>,
    member_count: i64,
    feature_flags: u32,
}

#[derive(FromRow)]
struct DiscoveryApplicationRow {
    guild_id: String,
    status: String,
    description: String,
    category_type: u8,
    primary_language: String,
    applied_at: u64,
    reviewed_at: Option<u64>,
    review_reason: Option<String>,
    removed_at: Option<u64>,
    removal_reason: Option<String>,
}

impl DiscoveryApplicationRow {
    const SELECT_COLS: &'static str = "guild_id, status, description, category_type, primary_language, applied_at, reviewed_at, review_reason, removed_at, removal_reason";

    fn into_response(self, custom_tags: Vec<String>) -> DiscoveryApplicationResponse {
        let status = DiscoveryApplicationStatus::parse(&self.status)
            .unwrap_or(DiscoveryApplicationStatus::Pending);
        DiscoveryApplicationResponse {
            guild_id: self.guild_id,
            guild_nsfw_level: None,
            status,
            description: self.description,
            category_type: DiscoveryCategory::from(self.category_type),
            primary_language: Some(self.primary_language),
            custom_tags,
            applied_at: self.applied_at,
            reviewed_at: self.reviewed_at,
            review_reason: self.review_reason,
            removed_at: self.removed_at,
            removal_reason: self.removal_reason,
        }
    }
}

#[derive(FromRow)]
struct PreviewGuildRow {
    id: String,
    name: String,
    icon: Option<String>,
}

#[derive(FromRow)]
struct PreviewChannelRow {
    id: String,
    name: String,
    #[sqlx(rename = "type")]
    kind: u32,
}

struct DiscoveryFilters {
    query_lower: Option<String>,
    query_contains: Option<String>,
    query_prefix: Option<String>,
    language: Option<String>,
    tag: Option<String>,
}

fn require_discovery_enabled(state: &AppState) -> Result<(), AppError> {
    if !state.settings().discovery.enabled {
        return Err(AppError::discovery_disabled());
    }
    Ok(())
}

fn escape_like(input: &str) -> String {
    input
        .replace('!', "!!")
        .replace('%', "!%")
        .replace('_', "!_")
}

fn validate_description(raw: &str) -> Result<String, AppError> {
    let trimmed = raw.trim();
    let len = trimmed.chars().count();
    if !(MIN_DISCOVERY_DESCRIPTION_LENGTH..=MAX_DISCOVERY_DESCRIPTION_LENGTH).contains(&len) {
        return Err(AppError::validation(
            "description",
            ValidationCode::StringLengthInvalid,
            format!(
                "Description must be between {MIN_DISCOVERY_DESCRIPTION_LENGTH} and {MAX_DISCOVERY_DESCRIPTION_LENGTH} characters."
            ),
        ));
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Err(AppError::validation(
            "description",
            ValidationCode::InvalidFormat,
            "Description cannot contain control characters.",
        ));
    }
    Ok(trimmed.to_string())
}

fn validate_category(field: &str, raw: u8) -> Result<DiscoveryCategory, AppError> {
    DiscoveryCategory::try_from_u8(raw).ok_or_else(|| {
        AppError::validation(
            field,
            ValidationCode::ValueMustBeIntegerInRange,
            "Discovery category must be between 0 and 8.",
        )
    })
}

fn validate_primary_language_opt(field: &str, raw: Option<&str>) -> Result<String, AppError> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(DEFAULT_PRIMARY_LANGUAGE.to_string());
    };
    normalize_primary_language(trimmed)
        .map(str::to_string)
        .ok_or_else(|| {
            AppError::validation(
                field,
                ValidationCode::InvalidFormat,
                "Unsupported primary language.",
            )
        })
}

fn validate_search_language_opt(raw: Option<&str>) -> Result<Option<String>, AppError> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    normalize_primary_language(trimmed)
        .map(|lang| Some(lang.to_string()))
        .ok_or_else(|| {
            AppError::validation(
                "language",
                ValidationCode::InvalidFormat,
                "Unsupported primary language.",
            )
        })
}

fn validate_single_tag(field: &str, raw: &str) -> Result<String, AppError> {
    let normalized = raw.trim().to_lowercase();
    let len = normalized.chars().count();
    if !(MIN_DISCOVERY_TAG_LENGTH..=MAX_DISCOVERY_TAG_LENGTH).contains(&len) {
        return Err(AppError::validation(
            field,
            ValidationCode::StringLengthInvalid,
            format!(
                "Each custom tag must be between {MIN_DISCOVERY_TAG_LENGTH} and {MAX_DISCOVERY_TAG_LENGTH} characters."
            ),
        ));
    }
    let mut chars = normalized.chars();
    let first_ok = chars.next().is_some_and(char::is_alphanumeric);
    let rest_ok = chars.all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '+' | '&'));
    if !first_ok || !rest_ok {
        return Err(AppError::validation(
            field,
            ValidationCode::InvalidFormat,
            "Custom tags must start with a letter or digit and may only contain letters, digits, spaces, hyphens, underscores, plus signs, and ampersands.",
        ));
    }
    Ok(normalized)
}

fn validate_custom_tags(raw: &[String]) -> Result<Vec<String>, AppError> {
    if raw.len() > MAX_DISCOVERY_CUSTOM_TAGS {
        return Err(AppError::validation(
            "custom_tags",
            ValidationCode::InvalidFormat,
            format!("At most {MAX_DISCOVERY_CUSTOM_TAGS} custom tags are allowed."),
        ));
    }
    let mut out = Vec::with_capacity(raw.len());
    let mut seen = HashSet::with_capacity(raw.len());
    for tag in raw {
        let normalized = validate_single_tag("custom_tags", tag)?;
        if seen.insert(normalized.clone()) {
            out.push(normalized);
        }
    }
    Ok(out)
}

fn validate_search_query_opt(raw: Option<&str>) -> Result<Option<String>, AppError> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if trimmed.chars().count() > MAX_SEARCH_QUERY_LENGTH {
        return Err(AppError::validation(
            "query",
            ValidationCode::ContentExceedsMaxLength,
            format!("Search query must not exceed {MAX_SEARCH_QUERY_LENGTH} characters."),
        ));
    }
    reject_control_chars("query", trimmed)?;
    Ok(Some(trimmed.to_lowercase()))
}

fn validate_search_tag_opt(raw: Option<&str>) -> Result<Option<String>, AppError> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let normalized = trimmed.to_lowercase();
    if normalized.chars().count() > MAX_DISCOVERY_TAG_LENGTH {
        return Err(AppError::validation(
            "tag",
            ValidationCode::StringLengthInvalid,
            format!("Tag filter must not exceed {MAX_DISCOVERY_TAG_LENGTH} characters."),
        ));
    }
    reject_control_chars("tag", &normalized)?;
    Ok(Some(normalized))
}

fn parse_sort_by(raw: Option<&str>) -> Result<DiscoverySortBy, AppError> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None | Some("member_count") => Ok(DiscoverySortBy::MemberCount),
        Some("online_count") => Ok(DiscoverySortBy::OnlineCount),
        Some("relevance") => Ok(DiscoverySortBy::Relevance),
        Some(_) => Err(AppError::validation(
            "sort_by",
            ValidationCode::InvalidFormat,
            "sort_by must be 'relevance', 'member_count', or 'online_count'.",
        )),
    }
}

fn push_discovery_filters<'a>(qb: &mut QueryBuilder<'a, MySql>, filters: &'a DiscoveryFilters) {
    qb.push(" WHERE g.discoverable = TRUE AND da.status = 'approved'");

    if let Some(ref lang) = filters.language {
        qb.push(" AND da.primary_language = ");
        qb.push_bind(lang);
    }

    if let Some(ref tag) = filters.tag {
        qb.push(" AND EXISTS (SELECT 1 FROM discovery_application_tags dat WHERE dat.guild_id = g.id AND dat.tag = ");
        qb.push_bind(tag);
        qb.push(")");
    }

    if let Some(ref contains) = filters.query_contains {
        qb.push(" AND (LOWER(g.name) LIKE ");
        qb.push_bind(contains);
        qb.push(" ESCAPE '!' OR LOWER(da.description) LIKE ");
        qb.push_bind(contains);
        qb.push(" ESCAPE '!' OR EXISTS (SELECT 1 FROM discovery_application_tags dat WHERE dat.guild_id = g.id AND dat.tag LIKE ");
        qb.push_bind(contains);
        qb.push(" ESCAPE '!'))");
    }
}

async fn fetch_application_tags<'e, E>(executor: E, guild_id: &str) -> Result<Vec<String>, AppError>
where
    E: Executor<'e, Database = MySql>,
{
    Ok(sqlx::query_scalar(
        "SELECT tag FROM discovery_application_tags WHERE guild_id = ? ORDER BY position ASC",
    )
    .bind(guild_id)
    .fetch_all(executor)
    .await?)
}

async fn replace_application_tags_tx(
    tx: &mut sqlx::Transaction<'_, MySql>,
    guild_id: &str,
    tags: &[String],
) -> Result<(), AppError> {
    sqlx::query("DELETE FROM discovery_application_tags WHERE guild_id = ?")
        .bind(guild_id)
        .execute(&mut **tx)
        .await?;

    if !tags.is_empty() {
        let mut qb = QueryBuilder::<MySql>::new(
            "INSERT INTO discovery_application_tags (guild_id, tag, position) ",
        );
        qb.push_values(tags.iter().enumerate(), |mut b, (idx, tag)| {
            b.push_bind(guild_id).push_bind(tag).push_bind(idx as u8);
        });
        qb.build().execute(&mut **tx).await?;
    }

    Ok(())
}

pub async fn get_discovery_guilds(
    state: &AppState,
    params: DiscoverySearchQuery,
) -> Result<GuildDiscoveryResponse, AppError> {
    require_discovery_enabled(state)?;

    let category_filter = params
        .category
        .map(|cat| validate_category("category", cat))
        .transpose()?;
    let language = validate_search_language_opt(params.language.as_deref())?;
    let tag = validate_search_tag_opt(params.tag.as_deref())?;
    let query_lower = validate_search_query_opt(params.query.as_deref())?;
    let sort_by = parse_sort_by(params.sort_by.as_deref())?;

    let limit = params
        .limit
        .unwrap_or(DEFAULT_DISCOVERY_LIMIT)
        .clamp(1, MAX_DISCOVERY_LIMIT) as u32;
    let offset = params.offset.unwrap_or(0).min(u32::MAX as u64) as u32;

    let (query_contains, query_prefix) = match &query_lower {
        Some(q) => {
            let escaped = escape_like(q);
            (Some(format!("%{escaped}%")), Some(format!("{escaped}%")))
        }
        None => (None, None),
    };

    let filters = DiscoveryFilters {
        query_lower,
        query_contains,
        query_prefix,
        language,
        tag,
    };

    let mut count_qb = QueryBuilder::<MySql>::new(
        "SELECT da.category_type, COUNT(*) AS cnt FROM guilds g INNER JOIN discovery_applications da ON da.guild_id = g.id",
    );
    push_discovery_filters(&mut count_qb, &filters);
    count_qb.push(" GROUP BY da.category_type ORDER BY da.category_type ASC");

    let count_rows: Vec<(u8, i64)> = count_qb.build_query_as().fetch_all(&state.db).await?;

    let mut category_counts = Vec::with_capacity(count_rows.len());
    let mut total = 0u64;
    for (cat_raw, cnt_raw) in count_rows {
        let count = cnt_raw.max(0) as u64;
        if count == 0 {
            continue;
        }
        let cat = DiscoveryCategory::from(cat_raw);
        if category_filter.is_none() || category_filter == Some(cat) {
            total += count;
        }
        category_counts.push(CategoryCount {
            category_type: cat,
            count,
        });
    }

    if total == 0 || (offset as u64) >= total {
        return Ok(GuildDiscoveryResponse {
            guilds: vec![],
            total,
            category_counts,
        });
    }

    let mut list_qb = QueryBuilder::<MySql>::new(
        r#"
        SELECT
            g.id, g.name, g.icon, g.banner, g.verification_level,
            da.description, da.category_type, da.primary_language,
            (SELECT COUNT(*) FROM guild_members gm WHERE gm.guild_id = g.id) AS member_count,
            g.feature_flags
        FROM guilds g
        INNER JOIN discovery_applications da ON da.guild_id = g.id
        "#,
    );
    push_discovery_filters(&mut list_qb, &filters);

    if let Some(cat) = category_filter {
        list_qb.push(" AND da.category_type = ");
        list_qb.push_bind(cat as u8);
    }

    list_qb.push(" ORDER BY");
    if sort_by == DiscoverySortBy::Relevance
        && let (Some(exact), Some(prefix), Some(contains)) = (
            filters.query_lower.as_deref(),
            filters.query_prefix.as_deref(),
            filters.query_contains.as_deref(),
        )
    {
        list_qb.push(" CASE WHEN LOWER(g.name) = ");
        list_qb.push_bind(exact);
        list_qb.push(" THEN 0 WHEN LOWER(g.name) LIKE ");
        list_qb.push_bind(prefix);
        list_qb.push(" ESCAPE '!' THEN 1 WHEN LOWER(g.name) LIKE ");
        list_qb.push_bind(contains);
        list_qb.push(" ESCAPE '!' THEN 2 WHEN EXISTS (SELECT 1 FROM discovery_application_tags dat WHERE dat.guild_id = g.id AND dat.tag = ");
        list_qb.push_bind(exact);
        list_qb.push(") THEN 3 ELSE 4 END ASC,");
    }
    list_qb.push(" member_count DESC, g.name ASC, CAST(g.id AS UNSIGNED) ASC LIMIT ");
    list_qb.push_bind(limit);
    list_qb.push(" OFFSET ");
    list_qb.push_bind(offset);

    let page = list_qb
        .build_query_as::<ListedGuildRow>()
        .fetch_all(&state.db)
        .await?;

    if page.is_empty() {
        return Ok(GuildDiscoveryResponse {
            guilds: vec![],
            total,
            category_counts,
        });
    }

    let page_ids: Vec<String> = page.iter().map(|r| r.id.clone()).collect();
    let online_counts = state.hub.count_guilds_online(&page_ids);

    let mut tqb = QueryBuilder::<MySql>::new(
        "SELECT guild_id, tag FROM discovery_application_tags WHERE guild_id IN (",
    );
    let mut sep = tqb.separated(", ");
    for gid in &page_ids {
        sep.push_bind(gid);
    }
    tqb.push(") ORDER BY position ASC");

    let tag_rows: Vec<(String, String)> = tqb.build_query_as().fetch_all(&state.db).await?;
    let mut tags_by_guild: HashMap<String, Vec<String>> = HashMap::new();
    for (gid, tag_val) in tag_rows {
        tags_by_guild.entry(gid).or_default().push(tag_val);
    }

    let settings = state.settings();
    let guilds = page
        .into_iter()
        .map(|row| {
            let online_count = online_counts.get(&row.id).copied().unwrap_or(0);
            let custom_tags = tags_by_guild.remove(&row.id).unwrap_or_default();
            let verification_level =
                VerificationLevel::from(row.verification_level.max(VerificationLevel::Low as u8));
            DiscoverableGuild {
                id: row.id,
                name: row.name,
                icon: row.icon,
                banner: row.banner,
                description: Some(row.description),
                category_type: DiscoveryCategory::from(row.category_type),
                primary_language: Some(row.primary_language),
                custom_tags,
                member_count: row.member_count.max(0) as u64,
                online_count,
                features: effective_guild_features(
                    true,
                    row.feature_flags,
                    settings.community.premium_everyone,
                ),
                badge_ids: vec![],
                verification_level,
            }
        })
        .collect();

    Ok(GuildDiscoveryResponse {
        total,
        guilds,
        category_counts,
    })
}

pub async fn get_discoverable_guilds(
    state: &AppState,
) -> Result<DiscoverableGuildsResponse, AppError> {
    if !state.settings().discovery.enabled {
        return Ok(DiscoverableGuildsResponse {
            limit: 0,
            offset: 0,
            total: 0,
            guilds: vec![],
        });
    }

    let rows = sqlx::query_as::<_, LegacyDiscoverableGuildRow>(
        r#"
        SELECT
            g.id, g.name, g.icon, g.banner, g.splash,
            COALESCE(da.description, g.description) AS description,
            (SELECT COUNT(*) FROM guild_members gm WHERE gm.guild_id = g.id) AS member_count,
            g.feature_flags
        FROM guilds g
        INNER JOIN discovery_applications da ON da.guild_id = g.id AND da.status = 'approved'
        WHERE g.discoverable = TRUE
        ORDER BY member_count DESC, g.name ASC
        LIMIT 100
        "#,
    )
    .fetch_all(&state.db)
    .await?;

    let ids: Vec<String> = rows.iter().map(|r| r.id.clone()).collect();
    let online_counts = state.hub.count_guilds_online(&ids);

    let settings = state.settings();
    let guilds: Vec<RestDiscoverableGuild> = rows
        .into_iter()
        .map(|row| {
            let presence_count = online_counts.get(&row.id).copied().unwrap_or(0);
            let features = effective_guild_features(
                true,
                row.feature_flags,
                settings.community.premium_everyone,
            );
            let (splash, _, _) = visible_guild_splash(row.splash.as_deref(), None, None, &features);
            RestDiscoverableGuild {
                id: row.id,
                name: row.name,
                description: row.description,
                icon: row.icon,
                banner: row.banner,
                splash,
                discovery_splash: None,
                features,
                approximate_presence_count: presence_count,
                approximate_member_count: row.member_count.max(0) as u64,
                premium_subscription_count: 0,
            }
        })
        .collect();

    let total = guilds.len() as u64;

    Ok(DiscoverableGuildsResponse {
        limit: total,
        offset: 0,
        total,
        guilds,
    })
}

pub async fn preview_discovery_channel(
    state: &AppState,
    guild_id: &str,
    channel_id: &str,
    can_use_threads: bool,
) -> Result<DiscoveryChannelPreviewResponse, AppError> {
    require_discovery_enabled(state)?;
    if validate_snowflake("guild_id", guild_id).is_err()
        || validate_snowflake("channel_id", channel_id).is_err()
    {
        return Err(AppError::discovery_not_discoverable());
    }

    let guild = sqlx::query_as::<_, PreviewGuildRow>(
        r#"
        SELECT g.id, g.name, g.icon
        FROM guilds g
        INNER JOIN discovery_applications da ON da.guild_id = g.id
        WHERE g.id = ? AND g.discoverable = TRUE AND da.status = 'approved'
        LIMIT 1
        "#,
    )
    .bind(guild_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(AppError::discovery_not_discoverable)?;

    let channel = sqlx::query_as::<_, PreviewChannelRow>(
        "SELECT id, name, type FROM channels WHERE id = ? AND guild_id = ? LIMIT 1",
    )
    .bind(channel_id)
    .bind(guild_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(AppError::discovery_not_discoverable)?;

    if ChannelType::is_thread(channel.kind)
        || (ChannelType::is_forum_like(channel.kind) && !can_use_threads)
    {
        return Err(AppError::discovery_not_discoverable());
    }

    let everyone_perms: Option<u64> =
        sqlx::query_scalar("SELECT permissions FROM roles WHERE id = ? AND guild_id = ? LIMIT 1")
            .bind(guild_id)
            .bind(guild_id)
            .fetch_optional(&state.db)
            .await?;

    let everyone_ow: Option<(u64, u64)> = sqlx::query_as(
        "SELECT allow, deny FROM channel_permission_overwrites WHERE channel_id = ? AND type = ? AND target_id = ? LIMIT 1",
    )
    .bind(channel_id)
    .bind(OverwriteType::Role as u32)
    .bind(guild_id)
    .fetch_optional(&state.db)
    .await?;

    let base = PermissionFlags::from_bits_truncate(everyone_perms.unwrap_or(0));
    let base = if base.contains(PermissionFlags::ADMINISTRATOR) {
        PermissionFlags::all()
    } else {
        base
    };
    let overwrites: Vec<PermissionOverwrite> = everyone_ow
        .map(|(allow, deny)| PermissionOverwrite {
            id: guild_id.to_string(),
            kind: OverwriteType::Role as u32,
            allow,
            deny,
        })
        .into_iter()
        .collect();

    let effective =
        permission_service::compute_channel_permissions(base, guild_id, "", &[], &overwrites);
    if !effective.contains(PermissionFlags::VIEW_CHANNEL | PermissionFlags::READ_MESSAGE_HISTORY) {
        return Err(AppError::discovery_not_discoverable());
    }

    Ok(DiscoveryChannelPreviewResponse {
        guild: DiscoveryPreviewGuild {
            id: guild.id,
            name: guild.name,
            icon: guild.icon,
        },
        channel: DiscoveryPreviewChannel {
            id: channel.id,
            name: Some(channel.name),
            kind: channel.kind,
        },
    })
}

pub async fn join_guild(state: &AppState, user_id: &str, guild_id: &str) -> Result<(), AppError> {
    require_discovery_enabled(state)?;
    if validate_snowflake("guild_id", guild_id).is_err() {
        return Err(AppError::discovery_not_discoverable());
    }

    let listed: Option<(i32,)> = sqlx::query_as(
        r#"
        SELECT 1
        FROM guilds g
        INNER JOIN discovery_applications da ON da.guild_id = g.id
        WHERE g.id = ? AND g.discoverable = TRUE AND da.status = 'approved'
        LIMIT 1
        "#,
    )
    .bind(guild_id)
    .fetch_optional(&state.db)
    .await?;

    if listed.is_none() {
        return Err(AppError::discovery_not_discoverable());
    }

    crate::services::member_service::add_member_to_guild_with_source(
        state,
        user_id,
        guild_id,
        Some(crate::services::member_service::JoinSource {
            kind: crate::constants::audit_log::JoinSourceType::Discovery,
            invite_code: None,
            inviter_id: None,
        }),
    )
    .await
}

pub async fn get_discovery_status(
    state: &AppState,
    guild_id: &str,
    user_id: &str,
) -> Result<DiscoveryStatusResponse, AppError> {
    let perms = permission_service::compute_guild_permissions(state, guild_id, user_id).await?;
    if !perms.contains(PermissionFlags::MANAGE_GUILD) {
        return Err(AppError::missing_permissions());
    }

    let app_row = sqlx::query_as::<_, DiscoveryApplicationRow>(&format!(
        "SELECT {} FROM discovery_applications WHERE guild_id = ?",
        DiscoveryApplicationRow::SELECT_COLS
    ))
    .bind(guild_id)
    .fetch_optional(&state.db)
    .await?;

    let application = match app_row {
        Some(row) => {
            let tags = fetch_application_tags(&state.db, guild_id).await?;
            Some(row.into_response(tags))
        }
        None => None,
    };

    let discovery = state.settings().discovery.clone();
    let min_member_count = discovery.min_member_count;
    let eligible = if discovery.enabled {
        let member_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM guild_members WHERE guild_id = ?")
                .bind(guild_id)
                .fetch_one(&state.db)
                .await?;
        member_count.max(0) as u64 >= min_member_count
    } else {
        false
    };

    Ok(DiscoveryStatusResponse {
        application,
        eligible,
        min_member_count,
    })
}

pub async fn apply_for_discovery(
    state: &AppState,
    guild_id: &str,
    user_id: &str,
    payload: ApplyDiscoveryRequest,
) -> Result<DiscoveryApplicationResponse, AppError> {
    require_discovery_enabled(state)?;

    let description = validate_description(&payload.description)?;
    let category = validate_category("category_type", payload.category_type)?;
    let primary_language =
        validate_primary_language_opt("primary_language", payload.primary_language.as_deref())?;
    let custom_tags = match payload.custom_tags.as_deref() {
        Some(tags) => validate_custom_tags(tags)?,
        None => Vec::new(),
    };

    let perms = permission_service::compute_guild_permissions(state, guild_id, user_id).await?;
    if !perms.contains(PermissionFlags::MANAGE_GUILD) {
        return Err(AppError::missing_permissions());
    }

    let discovery = state.settings().discovery.clone();
    let auto_approve = discovery.auto_approve;
    let min_member_count = discovery.min_member_count;

    let mut tx = state.db.begin().await?;

    let mut guild_row =
        sqlx::query_as::<_, GuildRow>("SELECT * FROM guilds WHERE id = ? FOR UPDATE")
            .bind(guild_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(AppError::unknown_guild)?;

    if guild_row.nsfw {
        return Err(AppError::validation(
            "nsfw",
            ValidationCode::InvalidFormat,
            "NSFW communities cannot apply for discovery.",
        ));
    }

    let member_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM guild_members WHERE guild_id = ?")
            .bind(guild_id)
            .fetch_one(&mut *tx)
            .await?;
    if (member_count.max(0) as u64) < min_member_count {
        return Err(AppError::discovery_insufficient_members(min_member_count));
    }

    let existing_status: Option<String> = sqlx::query_scalar(
        "SELECT status FROM discovery_applications WHERE guild_id = ? FOR UPDATE",
    )
    .bind(guild_id)
    .fetch_optional(&mut *tx)
    .await?;

    let mut effective_auto_approve = auto_approve;
    if let Some(status_raw) = existing_status.as_deref() {
        match DiscoveryApplicationStatus::parse(status_raw) {
            Some(DiscoveryApplicationStatus::Approved) => {
                return Err(AppError::discovery_already_applied());
            }
            Some(DiscoveryApplicationStatus::Pending) if !auto_approve => {
                return Err(AppError::discovery_already_applied());
            }
            Some(DiscoveryApplicationStatus::Removed) => {
                return Err(AppError::access_denied());
            }
            Some(DiscoveryApplicationStatus::Rejected) => {
                effective_auto_approve = false;
            }
            _ => {}
        }
    }

    let now = Utc::now().timestamp_millis().max(0) as u64;
    let status = if effective_auto_approve {
        DiscoveryApplicationStatus::Approved
    } else {
        DiscoveryApplicationStatus::Pending
    };
    let reviewed_at = effective_auto_approve.then_some(now);

    sqlx::query(
        r#"
        INSERT INTO discovery_applications (
            guild_id, status, description, category_type, primary_language,
            applied_at, reviewed_at, review_reason, removed_at, removal_reason
        ) VALUES (?, ?, ?, ?, ?, ?, ?, NULL, NULL, NULL)
        ON DUPLICATE KEY UPDATE
            status = VALUES(status),
            description = VALUES(description),
            category_type = VALUES(category_type),
            primary_language = VALUES(primary_language),
            applied_at = VALUES(applied_at),
            reviewed_at = VALUES(reviewed_at),
            review_reason = NULL,
            removed_at = NULL,
            removal_reason = NULL
        "#,
    )
    .bind(guild_id)
    .bind(status.as_str())
    .bind(&description)
    .bind(category as u8)
    .bind(&primary_language)
    .bind(now)
    .bind(reviewed_at)
    .execute(&mut *tx)
    .await?;

    replace_application_tags_tx(&mut tx, guild_id, &custom_tags).await?;

    if effective_auto_approve {
        let next_verification_level = guild_row
            .verification_level
            .max(VerificationLevel::Low as u8);
        sqlx::query("UPDATE guilds SET discoverable = TRUE, verification_level = ? WHERE id = ?")
            .bind(next_verification_level)
            .bind(guild_id)
            .execute(&mut *tx)
            .await?;
        guild_row.discoverable = true;
        guild_row.verification_level = next_verification_level;
    }

    tx.commit().await?;

    if effective_auto_approve {
        let settings = state.settings();
        let updated_guild = Guild::from_row_with_settings(&settings, guild_row);
        state
            .dispatch_guild(events::GUILD_UPDATE, &updated_guild, guild_id)
            .await;
    }

    Ok(DiscoveryApplicationResponse {
        guild_id: guild_id.to_string(),
        guild_nsfw_level: None,
        status,
        description,
        category_type: category,
        primary_language: Some(primary_language),
        custom_tags,
        applied_at: now,
        reviewed_at,
        review_reason: None,
        removed_at: None,
        removal_reason: None,
    })
}

pub async fn edit_discovery_application(
    state: &AppState,
    guild_id: &str,
    user_id: &str,
    payload: EditDiscoveryApplicationRequest,
) -> Result<DiscoveryApplicationResponse, AppError> {
    require_discovery_enabled(state)?;

    let next_description = payload
        .description
        .as_deref()
        .map(validate_description)
        .transpose()?;
    let next_category = payload
        .category_type
        .map(|cat| validate_category("category_type", cat))
        .transpose()?;
    let next_language = payload
        .primary_language
        .as_ref()
        .map(|opt| validate_primary_language_opt("primary_language", opt.as_deref()))
        .transpose()?;
    let next_tags = payload
        .custom_tags
        .as_deref()
        .map(validate_custom_tags)
        .transpose()?;

    let perms = permission_service::compute_guild_permissions(state, guild_id, user_id).await?;
    if !perms.contains(PermissionFlags::MANAGE_GUILD) {
        return Err(AppError::missing_permissions());
    }

    let mut tx = state.db.begin().await?;

    let _: (String,) = sqlx::query_as("SELECT id FROM guilds WHERE id = ? FOR UPDATE")
        .bind(guild_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(AppError::unknown_guild)?;

    let mut row = sqlx::query_as::<_, DiscoveryApplicationRow>(&format!(
        "SELECT {} FROM discovery_applications WHERE guild_id = ? FOR UPDATE",
        DiscoveryApplicationRow::SELECT_COLS
    ))
    .bind(guild_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(AppError::discovery_application_not_found)?;

    if let Some(DiscoveryApplicationStatus::Rejected | DiscoveryApplicationStatus::Removed) =
        DiscoveryApplicationStatus::parse(&row.status)
    {
        return Err(AppError::discovery_application_already_reviewed());
    }

    let mut query = QueryBuilder::<MySql>::new("UPDATE discovery_applications SET ");
    let mut sep = query.separated(", ");
    let mut has_col_updates = false;

    if let Some(desc) = next_description {
        sep.push("description = ");
        sep.push_bind_unseparated(desc.clone());
        row.description = desc;
        has_col_updates = true;
    }
    if let Some(cat) = next_category {
        let cat_u8 = cat as u8;
        sep.push("category_type = ");
        sep.push_bind_unseparated(cat_u8);
        row.category_type = cat_u8;
        has_col_updates = true;
    }
    if let Some(lang) = next_language {
        sep.push("primary_language = ");
        sep.push_bind_unseparated(lang.clone());
        row.primary_language = lang;
        has_col_updates = true;
    }

    if has_col_updates {
        query.push(" WHERE guild_id = ");
        query.push_bind(guild_id);
        query.build().execute(&mut *tx).await?;
    }

    let final_tags = match next_tags {
        Some(tags) => {
            replace_application_tags_tx(&mut tx, guild_id, &tags).await?;
            tags
        }
        None => fetch_application_tags(&mut *tx, guild_id).await?,
    };

    tx.commit().await?;

    Ok(row.into_response(final_tags))
}

pub async fn withdraw_discovery_application(
    state: &AppState,
    guild_id: &str,
    user_id: &str,
) -> Result<(), AppError> {
    require_discovery_enabled(state)?;

    let perms = permission_service::compute_guild_permissions(state, guild_id, user_id).await?;
    if !perms.contains(PermissionFlags::MANAGE_GUILD) {
        return Err(AppError::missing_permissions());
    }

    let mut tx = state.db.begin().await?;

    let mut guild_row =
        sqlx::query_as::<_, GuildRow>("SELECT * FROM guilds WHERE id = ? FOR UPDATE")
            .bind(guild_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(AppError::unknown_guild)?;

    let existing_status: Option<String> = sqlx::query_scalar(
        "SELECT status FROM discovery_applications WHERE guild_id = ? FOR UPDATE",
    )
    .bind(guild_id)
    .fetch_optional(&mut *tx)
    .await?;

    let Some(status_raw) = existing_status else {
        return Err(AppError::discovery_application_not_found());
    };
    if matches!(
        DiscoveryApplicationStatus::parse(&status_raw),
        Some(DiscoveryApplicationStatus::Removed | DiscoveryApplicationStatus::Rejected)
    ) {
        return Err(AppError::discovery_application_already_reviewed());
    }

    sqlx::query("DELETE FROM discovery_applications WHERE guild_id = ?")
        .bind(guild_id)
        .execute(&mut *tx)
        .await?;

    let was_discoverable = guild_row.discoverable;
    if was_discoverable {
        sqlx::query("UPDATE guilds SET discoverable = FALSE WHERE id = ?")
            .bind(guild_id)
            .execute(&mut *tx)
            .await?;
        guild_row.discoverable = false;
    }

    tx.commit().await?;

    if was_discoverable {
        let settings = state.settings();
        let updated_guild = Guild::from_row_with_settings(&settings, guild_row);
        state
            .dispatch_guild(events::GUILD_UPDATE, &updated_guild, guild_id)
            .await;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_description_length_and_control_chars() {
        assert!(validate_description("short").is_err());
        assert!(validate_description("   123456789   ").is_err());
        assert_eq!(
            validate_description("  A valid community description!\nLine 2  ").unwrap(),
            "A valid community description!\nLine 2"
        );
        assert!(validate_description(&"a".repeat(MAX_DISCOVERY_DESCRIPTION_LENGTH + 1)).is_err());
        assert!(validate_description("valid desc with \0 nul").is_err());
    }

    #[test]
    fn validates_categories_languages_and_sort_by() {
        assert_eq!(
            validate_category("category_type", 4).unwrap(),
            DiscoveryCategory::ScienceAndTechnology
        );
        assert!(validate_category("category_type", 9).is_err());

        assert_eq!(
            validate_primary_language_opt("primary_language", None).unwrap(),
            "en-US"
        );
        assert_eq!(
            validate_primary_language_opt("primary_language", Some("  ")).unwrap(),
            "en-US"
        );
        assert_eq!(
            validate_primary_language_opt("primary_language", Some("fr")).unwrap(),
            "fr"
        );
        assert_eq!(
            validate_primary_language_opt("primary_language", Some("pt-br")).unwrap(),
            "pt-BR"
        );
        assert!(validate_primary_language_opt("primary_language", Some("xx-YY")).is_err());

        assert_eq!(parse_sort_by(None).unwrap(), DiscoverySortBy::MemberCount);
        assert_eq!(
            parse_sort_by(Some("online_count")).unwrap(),
            DiscoverySortBy::OnlineCount
        );
        assert_eq!(
            parse_sort_by(Some("relevance")).unwrap(),
            DiscoverySortBy::Relevance
        );
        assert!(parse_sort_by(Some("invalid")).is_err());
    }

    #[test]
    fn validates_normalizes_and_deduplicates_custom_tags() {
        let tags = vec![
            "  Open Source ".to_string(),
            "Rust".to_string(),
            "rust".to_string(),
            "C++".to_string(),
            "D&D".to_string(),
            "français_1-2".to_string(),
        ];
        assert_eq!(
            validate_custom_tags(&tags).unwrap(),
            vec!["open source", "rust", "c++", "d&d", "français_1-2"]
        );

        assert!(validate_custom_tags(&["a".to_string()]).is_err());
        assert!(validate_custom_tags(&["-leading".to_string()]).is_err());
        assert!(validate_custom_tags(&["bad!tag".to_string()]).is_err());
        assert!(validate_custom_tags(&["a".repeat(31)]).is_err());

        let too_many: Vec<String> = (0..=MAX_DISCOVERY_CUSTOM_TAGS)
            .map(|i| format!("tag{i}"))
            .collect();
        assert!(validate_custom_tags(&too_many).is_err());
    }
}
