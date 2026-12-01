use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::{
    Json,
    body::Body,
    extract::{ConnectInfo, State},
    http::{HeaderName, HeaderValue, Method, Request, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use chrono::Utc;
use serde::Serialize;

const MAX_TRACKED_BUCKETS: usize = 20_000;
const CLEANUP_THRESHOLD: usize = 10_000;
const MAX_CLIENT_KEY_LEN: usize = 64;
const MAX_SCOPE_ID_LEN: usize = 32;

const HEADER_RATELIMIT_SCOPE: HeaderName = HeaderName::from_static("x-ratelimit-scope");
const HEADER_RATELIMIT_GLOBAL: HeaderName = HeaderName::from_static("x-ratelimit-global");
const HEADER_RATELIMIT_LIMIT: HeaderName = HeaderName::from_static("x-ratelimit-limit");
const HEADER_RATELIMIT_REMAINING: HeaderName = HeaderName::from_static("x-ratelimit-remaining");
const HEADER_RATELIMIT_RESET: HeaderName = HeaderName::from_static("x-ratelimit-reset");
const HEADER_RATELIMIT_RESET_AFTER: HeaderName = HeaderName::from_static("x-ratelimit-reset-after");
const HEADER_RATELIMIT_BUCKET: HeaderName = HeaderName::from_static("x-ratelimit-bucket");

#[derive(Serialize)]
struct RateLimitBody {
    code: &'static str,
    message: &'static str,
    global: bool,
    retry_after: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BucketKind {
    Global,
    AuthStrict,
    AuthProbe,
    ReadStateAckBulk,
    ChannelTyping,
    ChannelThreadCreate,
    MessageDelete,
    MessageBulkDelete,
    DiscoveryApply,
    DiscoveryJoin,
    DiscoverySearch,
    GuildAuditLogs,
    GuildMemberSearch,
    GuildMembersRead,
    GuildBanWrite,
    GuildModerationRemove,
    GuildMemberUpdate,
    GuildMemberRoleAdd,
    GuildMemberRoleRemove,
    GuildChannelCreate,
    GuildRoleCreate,
    GuildRoleDelete,
    ApiWrite,
    ApiRead,
}

impl BucketKind {
    const fn policy(self) -> (u32, Duration) {
        match self {
            Self::Global => (50, Duration::from_secs(1)),
            Self::AuthStrict => (15, Duration::from_secs(60)),
            Self::AuthProbe => (30, Duration::from_secs(60)),
            Self::ReadStateAckBulk => (20, Duration::from_secs(10)),
            Self::ChannelTyping => (20, Duration::from_secs(10)),
            Self::ChannelThreadCreate => (10, Duration::from_secs(10)),
            Self::MessageDelete => (20, Duration::from_secs(10)),
            Self::MessageBulkDelete => (10, Duration::from_secs(10)),
            Self::DiscoveryApply => (5, Duration::from_secs(60)),
            Self::DiscoveryJoin => (10, Duration::from_secs(60)),
            Self::DiscoverySearch => (30, Duration::from_secs(10)),
            Self::GuildAuditLogs => (20, Duration::from_secs(10)),
            // Stricter than plain member listing to guard dynamic SQL LIKE queries.
            Self::GuildMemberSearch => (15, Duration::from_secs(10)),
            Self::GuildMembersRead => (40, Duration::from_secs(10)),
            // Bans can trigger multi-channel message purges in addition to member removal.
            Self::GuildBanWrite => (10, Duration::from_secs(10)),
            Self::GuildModerationRemove => (20, Duration::from_secs(10)),
            Self::GuildMemberUpdate => (20, Duration::from_secs(10)),
            Self::GuildMemberRoleAdd => (20, Duration::from_secs(10)),
            Self::GuildMemberRoleRemove => (20, Duration::from_secs(10)),
            Self::GuildChannelCreate => (10, Duration::from_secs(60)),
            Self::GuildRoleCreate => (10, Duration::from_secs(60)),
            Self::GuildRoleDelete => (10, Duration::from_secs(60)),
            Self::ApiWrite => (60, Duration::from_secs(10)),
            Self::ApiRead => (120, Duration::from_secs(10)),
        }
    }

    const fn bucket_id(self) -> &'static str {
        match self {
            Self::Global => "0000000000000001",
            Self::AuthStrict => "0000000000000002",
            Self::AuthProbe => "0000000000000003",
            Self::ReadStateAckBulk => "0000000000000004",
            Self::ChannelTyping => "0000000000000005",
            Self::ChannelThreadCreate => "0000000000000006",
            Self::MessageDelete => "0000000000000007",
            Self::MessageBulkDelete => "0000000000000008",
            Self::DiscoveryApply => "0000000000000009",
            Self::DiscoveryJoin => "000000000000000a",
            Self::DiscoverySearch => "000000000000000b",
            Self::GuildAuditLogs => "000000000000000c",
            Self::GuildMemberSearch => "000000000000000d",
            Self::GuildMembersRead => "000000000000000e",
            Self::GuildBanWrite => "000000000000000f",
            Self::GuildModerationRemove => "0000000000000010",
            Self::GuildMemberUpdate => "0000000000000011",
            Self::GuildMemberRoleAdd => "0000000000000012",
            Self::GuildMemberRoleRemove => "0000000000000013",
            Self::GuildChannelCreate => "0000000000000014",
            Self::GuildRoleCreate => "0000000000000015",
            Self::GuildRoleDelete => "0000000000000016",
            Self::ApiWrite => "0000000000000017",
            Self::ApiRead => "0000000000000018",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateLimitQuota {
    pub limit: u32,
    pub remaining: u32,
    pub reset_after: Duration,
}

#[derive(Debug, Clone, Copy)]
struct Bucket {
    count: u32,
    reset_at: Instant,
}

#[derive(Clone, Default)]
pub struct RateLimiter {
    buckets: Arc<Mutex<HashMap<(BucketKind, String), Bucket>>>,
}

impl RateLimiter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn check(&self, kind: BucketKind, client_key: &str, now: Instant) -> Result<(), Duration> {
        self.check_with_quota(kind, client_key, now)
            .map(|_| ())
            .map_err(|q| q.reset_after)
    }

    pub fn check_with_quota(
        &self,
        kind: BucketKind,
        client_key: &str,
        now: Instant,
    ) -> Result<RateLimitQuota, RateLimitQuota> {
        let (limit, window) = kind.policy();
        let mut map = self.buckets.lock().unwrap_or_else(|e| e.into_inner());

        if map.len() >= CLEANUP_THRESHOLD {
            map.retain(|_, bucket| now < bucket.reset_at);
            if map.len() >= MAX_TRACKED_BUCKETS {
                map.clear();
            }
        }

        let key = (kind, client_key.to_string());
        match map.get_mut(&key) {
            Some(bucket) if now < bucket.reset_at => {
                let reset_after = bucket.reset_at.saturating_duration_since(now);
                if bucket.count >= limit {
                    return Err(RateLimitQuota {
                        limit,
                        remaining: 0,
                        reset_after,
                    });
                }
                bucket.count += 1;
                Ok(RateLimitQuota {
                    limit,
                    remaining: limit.saturating_sub(bucket.count),
                    reset_after,
                })
            }
            Some(bucket) => {
                bucket.count = 1;
                bucket.reset_at = now + window;
                Ok(RateLimitQuota {
                    limit,
                    remaining: limit.saturating_sub(1),
                    reset_after: window,
                })
            }
            None => {
                map.insert(
                    key,
                    Bucket {
                        count: 1,
                        reset_at: now + window,
                    },
                );
                Ok(RateLimitQuota {
                    limit,
                    remaining: limit.saturating_sub(1),
                    reset_after: window,
                })
            }
        }
    }
}

fn classify_route<'a>(method: &Method, path: &'a str) -> Option<(BucketKind, Option<&'a str>)> {
    if !path.starts_with("/api") {
        return None;
    }

    let stripped = path
        .strip_prefix("/api/v9")
        .or_else(|| path.strip_prefix("/api"))
        .unwrap_or(path);

    let mut parts = [""; 7];
    let mut len = 0;
    for seg in stripped.trim_start_matches('/').split('/') {
        if seg.is_empty() {
            continue;
        }
        if len == parts.len() {
            len = usize::MAX;
            break;
        }
        parts[len] = seg;
        len += 1;
    }
    let segs = if len <= parts.len() {
        &parts[..len]
    } else {
        &[]
    };

    match (method, segs) {
        (&Method::POST, ["auth", "login" | "register"]) => {
            return Some((BucketKind::AuthStrict, None));
        }
        (_, ["auth", "username-availability" | "username-suggestions"]) => {
            return Some((BucketKind::AuthProbe, None));
        }
        (&Method::POST, ["read-states", "ack" | "ack-bulk"]) => {
            return Some((BucketKind::ReadStateAckBulk, None));
        }
        (&Method::GET, ["discovery", "guilds"]) => {
            return Some((BucketKind::DiscoverySearch, None));
        }
        (&Method::POST, ["discovery", "guilds", guild_id, "join"]) => {
            return Some((BucketKind::DiscoveryJoin, Some(guild_id)));
        }
        (&Method::POST | &Method::PATCH | &Method::DELETE, ["guilds", guild_id, "discovery"]) => {
            return Some((BucketKind::DiscoveryApply, Some(guild_id)));
        }
        (&Method::POST, ["channels", channel_id, "typing"]) => {
            return Some((BucketKind::ChannelTyping, Some(channel_id)));
        }
        (
            &Method::POST,
            ["channels", channel_id, "threads"]
            | ["channels", channel_id, "messages", _, "threads"],
        ) => {
            return Some((BucketKind::ChannelThreadCreate, Some(channel_id)));
        }
        (&Method::POST, ["channels", channel_id, "messages", "bulk-delete"]) => {
            return Some((BucketKind::MessageBulkDelete, Some(channel_id)));
        }
        (&Method::DELETE, ["channels", channel_id, "messages", _]) => {
            return Some((BucketKind::MessageDelete, Some(channel_id)));
        }
        (&Method::GET, ["guilds", guild_id, "audit-logs"]) => {
            return Some((BucketKind::GuildAuditLogs, Some(guild_id)));
        }
        (&Method::POST, ["guilds", guild_id, "members-search"]) => {
            return Some((BucketKind::GuildMemberSearch, Some(guild_id)));
        }
        (
            &Method::GET,
            ["guilds", guild_id, "bans"]
            | ["guilds", guild_id, "bans", _]
            | ["guilds", guild_id, "members"]
            | ["guilds", guild_id, "members", _],
        ) => {
            return Some((BucketKind::GuildMembersRead, Some(guild_id)));
        }
        (&Method::PUT, ["guilds", guild_id, "bans", _]) => {
            return Some((BucketKind::GuildBanWrite, Some(guild_id)));
        }
        (&Method::DELETE, ["guilds", guild_id, "bans", _] | ["guilds", guild_id, "members", _]) => {
            return Some((BucketKind::GuildModerationRemove, Some(guild_id)));
        }
        (&Method::PATCH, ["guilds", guild_id, "members", _]) => {
            return Some((BucketKind::GuildMemberUpdate, Some(guild_id)));
        }
        (&Method::PUT, ["guilds", guild_id, "members", _, "roles", _]) => {
            return Some((BucketKind::GuildMemberRoleAdd, Some(guild_id)));
        }
        (&Method::DELETE, ["guilds", guild_id, "members", _, "roles", _]) => {
            return Some((BucketKind::GuildMemberRoleRemove, Some(guild_id)));
        }
        (&Method::POST, ["guilds", guild_id, "channels"]) => {
            return Some((BucketKind::GuildChannelCreate, Some(guild_id)));
        }
        (&Method::POST, ["guilds", guild_id, "roles"]) => {
            return Some((BucketKind::GuildRoleCreate, Some(guild_id)));
        }
        (&Method::DELETE, ["guilds", guild_id, "roles", _]) => {
            return Some((BucketKind::GuildRoleDelete, Some(guild_id)));
        }
        _ => {}
    }

    if matches!(
        *method,
        Method::POST | Method::PATCH | Method::PUT | Method::DELETE
    ) {
        Some((BucketKind::ApiWrite, None))
    } else {
        Some((BucketKind::ApiRead, None))
    }
}

fn normalize_ip_key(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) if v6.is_loopback() => v6.to_string(),
        IpAddr::V6(v6) => {
            // Group public IPv6 callers by /64 prefix to prevent suffix rotation bypasses.
            let masked = Ipv6Addr::from(u128::from(v6) & (!0u128 << 64));
            let seg = masked.segments();
            format!("{:x}:{:x}:{:x}:{:x}::/64", seg[0], seg[1], seg[2], seg[3])
        }
    }
}

fn normalize_forwarded_key(raw: &str) -> String {
    if let Ok(ip) = raw.parse::<IpAddr>() {
        normalize_ip_key(ip)
    } else {
        raw.chars().take(MAX_CLIENT_KEY_LEN).collect()
    }
}

fn normalize_scope_id(raw: &str) -> &str {
    if !raw.is_empty() && raw.len() <= MAX_SCOPE_ID_LEN && raw.bytes().all(|b| b.is_ascii_digit()) {
        raw
    } else {
        "_invalid"
    }
}

fn extract_client_key(req: &Request<Body>) -> String {
    let peer_ip = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ci| ci.0.ip());

    if let Some(ip) = peer_ip
        && !ip.is_loopback()
    {
        return normalize_ip_key(ip);
    }

    if let Some(real_ip) = req
        .headers()
        .get("x-real-ip")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return normalize_forwarded_key(real_ip);
    }

    if let Some(forwarded) = req
        .headers()
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return normalize_forwarded_key(forwarded);
    }

    peer_ip
        .map(normalize_ip_key)
        .unwrap_or_else(|| "local".to_string())
}

fn is_bot_authorization(req: &Request<Body>) -> bool {
    req.headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|raw| raw.trim_start().starts_with("Bot "))
}

fn format_reset_after(wait: Duration) -> String {
    let ms_rounded = (wait.as_secs_f64() * 1000.0).ceil() / 1000.0;
    let formatted = format!("{ms_rounded:.3}");
    let trimmed = formatted.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() {
        "0".to_string()
    } else {
        trimmed.to_string()
    }
}

fn insert_header(headers: &mut axum::http::HeaderMap, name: HeaderName, val: &str) {
    if let Ok(hv) = HeaderValue::from_str(val) {
        headers.insert(name, hv);
    }
}

fn apply_route_headers(
    headers: &mut axum::http::HeaderMap,
    kind: BucketKind,
    quota: RateLimitQuota,
) {
    let reset_unix = (Utc::now().timestamp() as f64 + quota.reset_after.as_secs_f64())
        .floor()
        .max(0.0) as u64;
    insert_header(headers, HEADER_RATELIMIT_LIMIT, &quota.limit.to_string());
    insert_header(
        headers,
        HEADER_RATELIMIT_REMAINING,
        &quota.remaining.to_string(),
    );
    insert_header(headers, HEADER_RATELIMIT_RESET, &reset_unix.to_string());
    insert_header(
        headers,
        HEADER_RATELIMIT_RESET_AFTER,
        &format_reset_after(quota.reset_after),
    );
    insert_header(headers, HEADER_RATELIMIT_BUCKET, kind.bucket_id());
}

fn rate_limited_response(kind: BucketKind, global: bool, quota: RateLimitQuota) -> Response {
    let retry_after = ((quota.reset_after.as_secs_f64() * 1000.0).ceil() / 1000.0).max(0.001);
    let retry_after_header = (quota.reset_after.as_secs_f64().ceil() as u64).max(1);
    let mut resp = (
        StatusCode::TOO_MANY_REQUESTS,
        Json(RateLimitBody {
            code: "RATE_LIMITED",
            message: "You're being rate limited.",
            global,
            retry_after,
        }),
    )
        .into_response();

    let headers = resp.headers_mut();
    insert_header(
        headers,
        header::RETRY_AFTER,
        &retry_after_header.to_string(),
    );
    insert_header(
        headers,
        HEADER_RATELIMIT_SCOPE,
        if global { "global" } else { "user" },
    );
    if global {
        insert_header(headers, HEADER_RATELIMIT_GLOBAL, "true");
    } else {
        apply_route_headers(headers, kind, quota);
    }
    resp
}

pub async fn middleware(
    State(limiter): State<RateLimiter>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let Some((kind, scope_opt)) = classify_route(req.method(), req.uri().path()) else {
        return next.run(req).await;
    };

    let client_key = extract_client_key(&req);
    let bucket_key = match scope_opt {
        Some(scope) => format!("{client_key}::{}", normalize_scope_id(scope)),
        None => client_key.clone(),
    };
    let is_bot = is_bot_authorization(&req);
    let now = Instant::now();

    if let Err(global_quota) = limiter.check_with_quota(BucketKind::Global, &client_key, now) {
        return rate_limited_response(BucketKind::Global, true, global_quota);
    }

    let route_quota = match limiter.check_with_quota(kind, &bucket_key, now) {
        Ok(q) => q,
        Err(q) => return rate_limited_response(kind, false, q),
    };

    let mut resp = next.run(req).await;
    if is_bot {
        apply_route_headers(resp.headers_mut(), kind, route_quota);
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_classification_skips_static_and_gateway_and_isolates_auth() {
        assert_eq!(
            classify_route(&Method::GET, "/static/emoji/1f600.svg"),
            None
        );
        assert_eq!(classify_route(&Method::GET, "/gateway"), None);
        assert_eq!(
            classify_route(&Method::POST, "/api/auth/login"),
            Some((BucketKind::AuthStrict, None))
        );
        assert_eq!(
            classify_route(&Method::POST, "/api/v9/auth/register"),
            Some((BucketKind::AuthStrict, None))
        );
        assert_eq!(
            classify_route(&Method::GET, "/api/auth/username-availability"),
            Some((BucketKind::AuthProbe, None))
        );
        assert_eq!(
            classify_route(&Method::POST, "/api/channels/123/messages"),
            Some((BucketKind::ApiWrite, None))
        );
        assert_eq!(
            classify_route(&Method::POST, "/api/channels/123/typing"),
            Some((BucketKind::ChannelTyping, Some("123")))
        );
        assert_eq!(
            classify_route(&Method::POST, "/api/v9/channels/123/typing"),
            Some((BucketKind::ChannelTyping, Some("123")))
        );
        assert_eq!(
            classify_route(&Method::POST, "/api/read-states/ack"),
            Some((BucketKind::ReadStateAckBulk, None))
        );
        assert_eq!(
            classify_route(&Method::POST, "/api/v9/read-states/ack-bulk"),
            Some((BucketKind::ReadStateAckBulk, None))
        );
        assert_eq!(
            classify_route(&Method::GET, "/api/discovery/guilds"),
            Some((BucketKind::DiscoverySearch, None))
        );
        assert_eq!(
            classify_route(&Method::POST, "/api/v9/discovery/guilds/123/join"),
            Some((BucketKind::DiscoveryJoin, Some("123")))
        );
        assert_eq!(
            classify_route(&Method::POST, "/api/guilds/123/discovery"),
            Some((BucketKind::DiscoveryApply, Some("123")))
        );
        assert_eq!(
            classify_route(&Method::PATCH, "/api/v9/guilds/123/discovery"),
            Some((BucketKind::DiscoveryApply, Some("123")))
        );
        assert_eq!(
            classify_route(&Method::DELETE, "/api/guilds/123/discovery"),
            Some((BucketKind::DiscoveryApply, Some("123")))
        );
        assert_eq!(
            classify_route(&Method::GET, "/api/guilds/123/discovery"),
            Some((BucketKind::ApiRead, None))
        );
        assert_eq!(
            classify_route(&Method::GET, "/api/ping"),
            Some((BucketKind::ApiRead, None))
        );
    }

    #[test]
    fn route_classification_isolates_moderation_search_audit_and_bulk_delete() {
        assert_eq!(
            classify_route(&Method::POST, "/api/channels/111/messages/bulk-delete"),
            Some((BucketKind::MessageBulkDelete, Some("111")))
        );
        assert_eq!(
            classify_route(&Method::POST, "/api/v9/channels/111/messages/bulk-delete"),
            Some((BucketKind::MessageBulkDelete, Some("111")))
        );
        assert_eq!(
            classify_route(&Method::DELETE, "/api/channels/111/messages/222"),
            Some((BucketKind::MessageDelete, Some("111")))
        );
        assert_eq!(
            classify_route(&Method::POST, "/api/channels/111/threads"),
            Some((BucketKind::ChannelThreadCreate, Some("111")))
        );
        assert_eq!(
            classify_route(&Method::POST, "/api/channels/111/messages/222/threads"),
            Some((BucketKind::ChannelThreadCreate, Some("111")))
        );
        assert_eq!(
            classify_route(&Method::GET, "/api/guilds/333/audit-logs"),
            Some((BucketKind::GuildAuditLogs, Some("333")))
        );
        assert_eq!(
            classify_route(&Method::POST, "/api/v9/guilds/333/members-search"),
            Some((BucketKind::GuildMemberSearch, Some("333")))
        );
        assert_eq!(
            classify_route(&Method::GET, "/api/guilds/333/bans"),
            Some((BucketKind::GuildMembersRead, Some("333")))
        );
        assert_eq!(
            classify_route(&Method::GET, "/api/guilds/333/bans/444"),
            Some((BucketKind::GuildMembersRead, Some("333")))
        );
        assert_eq!(
            classify_route(&Method::PUT, "/api/guilds/333/bans/444"),
            Some((BucketKind::GuildBanWrite, Some("333")))
        );
        assert_eq!(
            classify_route(&Method::DELETE, "/api/v9/guilds/333/bans/444"),
            Some((BucketKind::GuildModerationRemove, Some("333")))
        );
        assert_eq!(
            classify_route(&Method::DELETE, "/api/guilds/333/members/444"),
            Some((BucketKind::GuildModerationRemove, Some("333")))
        );
        assert_eq!(
            classify_route(&Method::PATCH, "/api/guilds/333/members/444"),
            Some((BucketKind::GuildMemberUpdate, Some("333")))
        );
        assert_eq!(
            classify_route(&Method::PATCH, "/api/v9/guilds/333/members/@me"),
            Some((BucketKind::GuildMemberUpdate, Some("333")))
        );
        assert_eq!(
            classify_route(&Method::PUT, "/api/guilds/333/members/444/roles/555"),
            Some((BucketKind::GuildMemberRoleAdd, Some("333")))
        );
        assert_eq!(
            classify_route(&Method::DELETE, "/api/guilds/333/members/444/roles/555"),
            Some((BucketKind::GuildMemberRoleRemove, Some("333")))
        );
        assert_eq!(
            classify_route(&Method::POST, "/api/guilds/333/channels"),
            Some((BucketKind::GuildChannelCreate, Some("333")))
        );
        assert_eq!(
            classify_route(&Method::POST, "/api/guilds/333/roles"),
            Some((BucketKind::GuildRoleCreate, Some("333")))
        );
        assert_eq!(
            classify_route(&Method::DELETE, "/api/guilds/333/roles/555"),
            Some((BucketKind::GuildRoleDelete, Some("333")))
        );
    }

    #[test]
    fn scope_and_ipv6_keys_prevent_bucket_evasion() {
        assert_eq!(
            normalize_scope_id("123456789012345678"),
            "123456789012345678"
        );
        assert_eq!(normalize_scope_id("not_a_snowflake"), "_invalid");
        assert_eq!(normalize_scope_id(&"9".repeat(64)), "_invalid");

        let v6_a: IpAddr = "2001:db8:abcd:ef01::1".parse().unwrap();
        let v6_b: IpAddr = "2001:db8:abcd:ef01:1234:5678:9abc:def0".parse().unwrap();
        assert_eq!(normalize_ip_key(v6_a), normalize_ip_key(v6_b));
        assert_eq!(normalize_ip_key(v6_a), "2001:db8:abcd:ef01::/64");
        assert_eq!(normalize_ip_key("::1".parse().unwrap()), "::1");
    }

    #[test]
    fn limiter_enforces_quota_and_resets_after_window() {
        let limiter = RateLimiter::new();
        let start = Instant::now();

        for _ in 0..15 {
            assert!(
                limiter
                    .check(BucketKind::AuthStrict, "1.2.3.4", start)
                    .is_ok()
            );
        }
        assert!(
            limiter
                .check(BucketKind::AuthStrict, "1.2.3.4", start)
                .is_err()
        );
        assert!(
            limiter
                .check(BucketKind::AuthStrict, "5.6.7.8", start)
                .is_ok()
        );

        let after_window = start + Duration::from_secs(61);
        assert!(
            limiter
                .check(BucketKind::AuthStrict, "1.2.3.4", after_window)
                .is_ok()
        );

        for i in 0..10 {
            let q = limiter
                .check_with_quota(BucketKind::MessageBulkDelete, "1.2.3.4::111", start)
                .unwrap();
            assert_eq!(q.limit, 10);
            assert_eq!(q.remaining, 9 - i);
        }
        let denied = limiter
            .check_with_quota(BucketKind::MessageBulkDelete, "1.2.3.4::111", start)
            .unwrap_err();
        assert_eq!(denied.limit, 10);
        assert_eq!(denied.remaining, 0);

        // Different channel scope remains independent.
        assert!(
            limiter
                .check_with_quota(BucketKind::MessageBulkDelete, "1.2.3.4::222", start)
                .is_ok()
        );

        assert!(
            limiter
                .check(
                    BucketKind::MessageBulkDelete,
                    "1.2.3.4::111",
                    start + Duration::from_secs(11)
                )
                .is_ok()
        );

        for _ in 0..20 {
            assert!(
                limiter
                    .check(BucketKind::ReadStateAckBulk, "1.2.3.4", start)
                    .is_ok()
            );
        }
        assert!(
            limiter
                .check(BucketKind::ReadStateAckBulk, "1.2.3.4", start)
                .is_err()
        );
        assert!(
            limiter
                .check(
                    BucketKind::ReadStateAckBulk,
                    "1.2.3.4",
                    start + Duration::from_secs(11)
                )
                .is_ok()
        );
    }
}
