use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::{
    Json,
    body::Body,
    extract::{ConnectInfo, State},
    http::{HeaderMap, HeaderName, HeaderValue, Method, Request, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use chrono::Utc;
use serde::Serialize;

use crate::config::AppConfig;

const SHARD_COUNT: usize = 16;
const MAX_CLIENTS_PER_SHARD: usize = 1_500;
const MAX_SCOPED_BUCKETS_PER_CLIENT: usize = 128;
const SWEEP_INTERVAL: Duration = Duration::from_secs(5);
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
    GatewayConnect,
    AuthStrict,
    AuthProbe,
    UserSelfUpdate,
    InviteLookup,
    InviteJoin,
    GuildCreate,
    GuildUpdate,
    GuildDelete,
    ReadStateAckBulk,
    ChannelMessageCreate,
    ChannelTyping,
    ChannelThreadCreate,
    ChannelThreadSearch,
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
    GuildEmojiList,
    GuildEmojiCreate,
    GuildEmojiBulkCreate,
    GuildEmojiUpdate,
    GuildEmojiDelete,
    EmojiMetadataRead,
    GuildStickerList,
    GuildStickerCreate,
    GuildStickerBulkCreate,
    GuildStickerUpdate,
    GuildStickerDelete,
    StickerMetadataRead,
    OauthDevList,
    OauthDevCreate,
    OauthDevUpdate,
    OauthDevRotateSecret,
    OauthDevDelete,
    OauthAuthorize,
    SudoMfaMethods,
    UserChannels,
    GifSearch,
    GifFeatured,
    GifTrending,
    GifSuggest,
    GifRegisterShare,
    FavoriteGifResolve,
    ApiWrite,
    ApiRead,
}

impl BucketKind {
    const fn policy(self) -> (u32, Duration) {
        match self {
            Self::Global => (50, Duration::from_secs(1)),
            Self::GatewayConnect => (20, Duration::from_secs(60)),
            Self::AuthStrict => (15, Duration::from_secs(60)),
            Self::AuthProbe => (30, Duration::from_secs(60)),
            Self::UserSelfUpdate => (10, Duration::from_secs(60)),
            Self::InviteLookup => (30, Duration::from_secs(60)),
            Self::InviteJoin => (10, Duration::from_secs(60)),
            Self::GuildCreate => (5, Duration::from_secs(60)),
            Self::GuildUpdate => (20, Duration::from_secs(10)),
            Self::GuildDelete => (5, Duration::from_secs(60)),
            Self::ReadStateAckBulk => (20, Duration::from_secs(10)),
            Self::ChannelMessageCreate => (30, Duration::from_secs(10)),
            Self::ChannelTyping => (20, Duration::from_secs(10)),
            Self::ChannelThreadCreate => (10, Duration::from_secs(10)),
            Self::ChannelThreadSearch => (20, Duration::from_secs(10)),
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
            Self::GuildEmojiList => (60, Duration::from_secs(10)),
            Self::GuildEmojiCreate => (10, Duration::from_secs(30)),
            Self::GuildEmojiBulkCreate => (6, Duration::from_secs(60)),
            Self::GuildEmojiUpdate => (20, Duration::from_secs(10)),
            Self::GuildEmojiDelete => (10, Duration::from_secs(30)),
            Self::EmojiMetadataRead => (60, Duration::from_secs(10)),
            Self::GuildStickerList => (60, Duration::from_secs(10)),
            Self::GuildStickerCreate => (10, Duration::from_secs(30)),
            Self::GuildStickerBulkCreate => (6, Duration::from_secs(60)),
            Self::GuildStickerUpdate => (20, Duration::from_secs(10)),
            Self::GuildStickerDelete => (10, Duration::from_secs(30)),
            Self::StickerMetadataRead => (60, Duration::from_secs(10)),
            Self::OauthDevList => (60, Duration::from_secs(60)),
            Self::OauthDevCreate => (10, Duration::from_secs(3600)),
            Self::OauthDevUpdate => (30, Duration::from_secs(60)),
            Self::OauthDevRotateSecret => (10, Duration::from_secs(3600)),
            Self::OauthDevDelete => (10, Duration::from_secs(3600)),
            Self::OauthAuthorize => (60, Duration::from_secs(60)),
            Self::SudoMfaMethods => (20, Duration::from_secs(60)),
            Self::UserChannels => (40, Duration::from_secs(10)),
            Self::GifSearch => (40, Duration::from_secs(10)),
            Self::GifFeatured => (40, Duration::from_secs(10)),
            Self::GifTrending => (40, Duration::from_secs(10)),
            Self::GifSuggest => (40, Duration::from_secs(10)),
            Self::GifRegisterShare => (60, Duration::from_secs(10)),
            Self::FavoriteGifResolve => (30, Duration::from_secs(60)),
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
            Self::GatewayConnect => "0000000000000019",
            Self::UserSelfUpdate => "000000000000001a",
            Self::InviteLookup => "000000000000001b",
            Self::InviteJoin => "000000000000001c",
            Self::GuildCreate => "000000000000001d",
            Self::GuildDelete => "000000000000001e",
            Self::ChannelMessageCreate => "000000000000001f",
            Self::ChannelThreadSearch => "0000000000000020",
            Self::GuildEmojiList => "0000000000000021",
            Self::GuildEmojiCreate => "0000000000000022",
            Self::GuildEmojiBulkCreate => "0000000000000023",
            Self::GuildEmojiUpdate => "0000000000000024",
            Self::GuildEmojiDelete => "0000000000000025",
            Self::EmojiMetadataRead => "0000000000000026",
            Self::GuildStickerList => "0000000000000027",
            Self::GuildStickerCreate => "0000000000000028",
            Self::GuildStickerBulkCreate => "0000000000000029",
            Self::GuildStickerUpdate => "000000000000002a",
            Self::GuildStickerDelete => "000000000000002b",
            Self::StickerMetadataRead => "000000000000002c",
            Self::OauthDevList => "000000000000002d",
            Self::OauthDevCreate => "000000000000002e",
            Self::OauthDevRotateSecret => "000000000000002f",
            Self::OauthDevDelete => "0000000000000030",
            Self::SudoMfaMethods => "0000000000000031",
            Self::OauthDevUpdate => "0000000000000032",
            Self::OauthAuthorize => "0000000000000033",
            Self::UserChannels => "0000000000000034",
            Self::GuildUpdate => "0000000000000035",
            Self::GifSearch => "0000000000000036",
            Self::GifFeatured => "0000000000000037",
            Self::GifTrending => "0000000000000038",
            Self::GifSuggest => "0000000000000039",
            Self::GifRegisterShare => "000000000000003a",
            Self::FavoriteGifResolve => "000000000000003b",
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

impl Bucket {
    fn hit(
        &mut self,
        limit: u32,
        window: Duration,
        now: Instant,
    ) -> Result<RateLimitQuota, RateLimitQuota> {
        if now < self.reset_at {
            let reset_after = self.reset_at.saturating_duration_since(now);
            if self.count >= limit {
                return Err(RateLimitQuota {
                    limit,
                    remaining: 0,
                    reset_after,
                });
            }
            self.count += 1;
            Ok(RateLimitQuota {
                limit,
                remaining: limit.saturating_sub(self.count),
                reset_after,
            })
        } else {
            self.count = 1;
            self.reset_at = now + window;
            Ok(RateLimitQuota {
                limit,
                remaining: limit.saturating_sub(1),
                reset_after: window,
            })
        }
    }

    fn new_hit(limit: u32, window: Duration, now: Instant) -> (Self, RateLimitQuota) {
        (
            Self {
                count: 1,
                reset_at: now + window,
            },
            RateLimitQuota {
                limit,
                remaining: limit.saturating_sub(1),
                reset_after: window,
            },
        )
    }
}

enum ScopeBuckets {
    Single(Bucket),
    Scoped(HashMap<String, Bucket>),
}

impl ScopeBuckets {
    fn is_expired(&self, now: Instant) -> bool {
        match self {
            Self::Single(b) => now >= b.reset_at,
            Self::Scoped(map) => map.values().all(|b| now >= b.reset_at),
        }
    }

    fn sweep(&mut self, now: Instant) {
        if let Self::Scoped(map) = self {
            map.retain(|_, b| now < b.reset_at);
        }
    }
}

struct ClientBuckets {
    global: Option<Bucket>,
    routes: HashMap<BucketKind, ScopeBuckets>,
    last_seen: Instant,
}

impl ClientBuckets {
    fn new(now: Instant) -> Self {
        Self {
            global: None,
            routes: HashMap::new(),
            last_seen: now,
        }
    }

    fn has_active_auth_strict(&self, now: Instant) -> bool {
        self.routes
            .get(&BucketKind::AuthStrict)
            .is_some_and(|sb| !sb.is_expired(now))
    }

    fn is_fully_expired(&self, now: Instant) -> bool {
        self.global.is_none_or(|b| now >= b.reset_at)
            && self.routes.values().all(|sb| sb.is_expired(now))
    }

    fn sweep(&mut self, now: Instant) {
        if self.global.is_some_and(|b| now >= b.reset_at) {
            self.global = None;
        }
        self.routes.retain(|_, sb| {
            sb.sweep(now);
            !sb.is_expired(now)
        });
    }

    fn hit_route(
        &mut self,
        kind: BucketKind,
        scope: Option<&str>,
        now: Instant,
    ) -> Result<RateLimitQuota, RateLimitQuota> {
        let (limit, window) = kind.policy();
        match scope {
            None => match self.routes.get_mut(&kind) {
                Some(ScopeBuckets::Single(b)) => b.hit(limit, window, now),
                _ => {
                    let (b, q) = Bucket::new_hit(limit, window, now);
                    self.routes.insert(kind, ScopeBuckets::Single(b));
                    Ok(q)
                }
            },
            Some(raw_scope) => {
                let entry = self
                    .routes
                    .entry(kind)
                    .or_insert_with(|| ScopeBuckets::Scoped(HashMap::new()));
                let ScopeBuckets::Scoped(map) = entry else {
                    let mut map = HashMap::new();
                    let (b, q) = Bucket::new_hit(limit, window, now);
                    map.insert(raw_scope.to_string(), b);
                    *entry = ScopeBuckets::Scoped(map);
                    return Ok(q);
                };

                if let Some(bucket) = map.get_mut(raw_scope) {
                    return bucket.hit(limit, window, now);
                }

                if map.len() >= MAX_SCOPED_BUCKETS_PER_CLIENT {
                    map.retain(|_, b| now < b.reset_at);
                }
                let effective_scope = if map.len() >= MAX_SCOPED_BUCKETS_PER_CLIENT {
                    "_overflow"
                } else {
                    raw_scope
                };
                if let Some(bucket) = map.get_mut(effective_scope) {
                    bucket.hit(limit, window, now)
                } else {
                    let (b, q) = Bucket::new_hit(limit, window, now);
                    map.insert(effective_scope.to_string(), b);
                    Ok(q)
                }
            }
        }
    }
}

struct RateLimitShard {
    clients: HashMap<String, ClientBuckets>,
    last_sweep: Instant,
}

impl Default for RateLimitShard {
    fn default() -> Self {
        Self {
            clients: HashMap::new(),
            last_sweep: Instant::now(),
        }
    }
}

impl RateLimitShard {
    fn ensure_capacity(&mut self, now: Instant) -> bool {
        if self.clients.len() < MAX_CLIENTS_PER_SHARD {
            if now.saturating_duration_since(self.last_sweep) >= SWEEP_INTERVAL
                && self.clients.len() >= MAX_CLIENTS_PER_SHARD / 2
            {
                self.sweep_expired(now);
            }
            return true;
        }

        self.sweep_expired(now);
        if self.clients.len() < MAX_CLIENTS_PER_SHARD {
            return true;
        }

        // Evict only the stalest non-AuthStrict entries so brute-force lockouts are never cleared.
        let evict_target = (MAX_CLIENTS_PER_SHARD / 10).max(1);
        let mut candidates: Vec<(Instant, String)> = self
            .clients
            .iter()
            .filter(|(_, cb)| !cb.has_active_auth_strict(now))
            .map(|(k, cb)| (cb.last_seen, k.clone()))
            .collect();
        candidates.sort_unstable_by_key(|(seen, _)| *seen);
        for (_, key) in candidates.into_iter().take(evict_target) {
            self.clients.remove(&key);
        }

        self.clients.len() < MAX_CLIENTS_PER_SHARD
    }

    fn sweep_expired(&mut self, now: Instant) {
        self.last_sweep = now;
        self.clients.retain(|_, cb| {
            cb.sweep(now);
            !cb.is_fully_expired(now)
        });
    }
}

#[derive(Clone)]
pub struct RateLimiter {
    shards: Arc<[Mutex<RateLimitShard>; SHARD_COUNT]>,
}

impl Default for RateLimiter {
    fn default() -> Self {
        Self::new()
    }
}

impl RateLimiter {
    pub fn new() -> Self {
        Self {
            shards: Arc::new(std::array::from_fn(|_| {
                Mutex::new(RateLimitShard::default())
            })),
        }
    }

    fn shard_for(&self, client_key: &str) -> &Mutex<RateLimitShard> {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for b in client_key.as_bytes() {
            hash ^= *b as u64;
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        &self.shards[(hash as usize) % SHARD_COUNT]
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
        let (base_key, scope) = match client_key.split_once("::") {
            Some((base, sc)) => (base, Some(sc)),
            None => (client_key, None),
        };
        let mut shard = self
            .shard_for(base_key)
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        let cb = if let Some(existing) = shard.clients.get_mut(base_key) {
            existing.last_seen = now;
            existing
        } else {
            if !shard.ensure_capacity(now) {
                let (limit, window) = kind.policy();
                return Err(RateLimitQuota {
                    limit,
                    remaining: 0,
                    reset_after: window,
                });
            }
            shard
                .clients
                .entry(base_key.to_string())
                .or_insert_with(|| ClientBuckets::new(now))
        };

        if kind == BucketKind::Global {
            let (limit, window) = BucketKind::Global.policy();
            match &mut cb.global {
                Some(b) => b.hit(limit, window, now),
                None => {
                    let (b, q) = Bucket::new_hit(limit, window, now);
                    cb.global = Some(b);
                    Ok(q)
                }
            }
        } else {
            cb.hit_route(kind, scope, now)
        }
    }

    pub fn check_global_and_route(
        &self,
        client_key: &str,
        kind: BucketKind,
        scope: Option<&str>,
        now: Instant,
    ) -> Result<RateLimitQuota, (bool, RateLimitQuota)> {
        let mut shard = self
            .shard_for(client_key)
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        let cb = if let Some(existing) = shard.clients.get_mut(client_key) {
            existing.last_seen = now;
            existing
        } else {
            if !shard.ensure_capacity(now) {
                let (limit, window) = BucketKind::Global.policy();
                return Err((
                    true,
                    RateLimitQuota {
                        limit,
                        remaining: 0,
                        reset_after: window,
                    },
                ));
            }
            shard
                .clients
                .entry(client_key.to_string())
                .or_insert_with(|| ClientBuckets::new(now))
        };

        let (g_limit, g_window) = BucketKind::Global.policy();
        let global_res = match &mut cb.global {
            Some(b) => b.hit(g_limit, g_window, now),
            None => {
                let (b, q) = Bucket::new_hit(g_limit, g_window, now);
                cb.global = Some(b);
                Ok(q)
            }
        };
        if let Err(global_quota) = global_res {
            return Err((true, global_quota));
        }

        cb.hit_route(kind, scope, now).map_err(|q| (false, q))
    }
}

#[derive(Clone)]
pub struct RateLimitMiddlewareState {
    pub limiter: RateLimiter,
    pub config: Arc<AppConfig>,
}

fn classify_route<'a>(method: &Method, path: &'a str) -> Option<(BucketKind, Option<&'a str>)> {
    if path == "/gateway" && *method == Method::GET {
        return Some((BucketKind::GatewayConnect, None));
    }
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
        (&Method::PATCH, ["users", "@me"] | ["users", "@me", "settings"]) => {
            return Some((BucketKind::UserSelfUpdate, None));
        }
        (&Method::POST, ["users", "@me", "profile-badges", "preview"]) => {
            return Some((BucketKind::ApiRead, None));
        }
        (&Method::GET, ["users", "check-tag"]) => {
            return Some((BucketKind::AuthProbe, None));
        }
        (&Method::GET, ["invites", _]) => {
            return Some((BucketKind::InviteLookup, None));
        }
        (&Method::POST, ["invites", _]) => {
            return Some((BucketKind::InviteJoin, None));
        }
        (&Method::POST, ["guilds"]) => {
            return Some((BucketKind::GuildCreate, None));
        }
        (&Method::PATCH, ["guilds", guild_id])
        | (&Method::POST, ["guilds", guild_id, "transfer-ownership"]) => {
            return Some((BucketKind::GuildUpdate, Some(guild_id)));
        }
        (&Method::POST, ["guilds", guild_id, "delete"]) => {
            return Some((BucketKind::GuildDelete, Some(guild_id)));
        }
        (&Method::POST, ["read-states", "ack" | "ack-bulk"]) => {
            return Some((BucketKind::ReadStateAckBulk, None));
        }
        (&Method::GET, ["discovery", "guilds"] | ["discoverable-guilds"]) => {
            return Some((BucketKind::DiscoverySearch, None));
        }
        (&Method::POST, ["discovery", "guilds", guild_id, "join"]) => {
            return Some((BucketKind::DiscoveryJoin, Some(guild_id)));
        }
        (&Method::POST | &Method::PATCH | &Method::DELETE, ["guilds", guild_id, "discovery"]) => {
            return Some((BucketKind::DiscoveryApply, Some(guild_id)));
        }
        (&Method::POST, ["channels", channel_id, "messages"]) => {
            return Some((BucketKind::ChannelMessageCreate, Some(channel_id)));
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
        (&Method::GET, ["channels", channel_id, "threads", "search"]) => {
            return Some((BucketKind::ChannelThreadSearch, Some(channel_id)));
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
        (&Method::GET, ["guilds", guild_id, "emojis"]) => {
            return Some((BucketKind::GuildEmojiList, Some(guild_id)));
        }
        (
            &Method::POST,
            ["guilds", guild_id, "emojis"] | ["guilds", guild_id, "emojis", "clone"],
        ) => {
            return Some((BucketKind::GuildEmojiCreate, Some(guild_id)));
        }
        (&Method::POST, ["guilds", guild_id, "emojis", "bulk"]) => {
            return Some((BucketKind::GuildEmojiBulkCreate, Some(guild_id)));
        }
        (&Method::PATCH, ["guilds", guild_id, "emojis", _]) => {
            return Some((BucketKind::GuildEmojiUpdate, Some(guild_id)));
        }
        (&Method::DELETE, ["guilds", guild_id, "emojis", _]) => {
            return Some((BucketKind::GuildEmojiDelete, Some(guild_id)));
        }
        (&Method::GET, ["emojis", _, "metadata" | "source"]) => {
            return Some((BucketKind::EmojiMetadataRead, None));
        }
        (&Method::GET, ["guilds", guild_id, "stickers"]) => {
            return Some((BucketKind::GuildStickerList, Some(guild_id)));
        }
        (
            &Method::POST,
            ["guilds", guild_id, "stickers"] | ["guilds", guild_id, "stickers", "clone"],
        ) => {
            return Some((BucketKind::GuildStickerCreate, Some(guild_id)));
        }
        (&Method::POST, ["guilds", guild_id, "stickers", "bulk"]) => {
            return Some((BucketKind::GuildStickerBulkCreate, Some(guild_id)));
        }
        (&Method::PATCH, ["guilds", guild_id, "stickers", _]) => {
            return Some((BucketKind::GuildStickerUpdate, Some(guild_id)));
        }
        (&Method::DELETE, ["guilds", guild_id, "stickers", _]) => {
            return Some((BucketKind::GuildStickerDelete, Some(guild_id)));
        }
        (&Method::GET, ["stickers", _, "metadata" | "source"]) => {
            return Some((BucketKind::StickerMetadataRead, None));
        }
        (&Method::GET, ["users", "@me", "applications"])
        | (&Method::GET, ["oauth2", "applications", "@me"])
        | (&Method::GET, ["oauth2", "applications", _])
        | (&Method::GET, ["oauth2", "applications", _, "public"])
        | (&Method::GET, ["applications", "@me"]) => {
            return Some((BucketKind::OauthDevList, None));
        }
        (&Method::GET, ["users", "@me", "channels"]) => {
            return Some((BucketKind::UserChannels, None));
        }
        (&Method::GET, ["users", "@me", "sudo", "mfa-methods"]) => {
            return Some((BucketKind::SudoMfaMethods, None));
        }
        (&Method::POST, ["users", "@me", "favorite-gifs", "resolve"]) => {
            return Some((BucketKind::FavoriteGifResolve, None));
        }
        (&Method::GET, ["gifs" | "klipy" | "tenor", "search"]) => {
            return Some((BucketKind::GifSearch, None));
        }
        (&Method::GET, ["gifs" | "klipy" | "tenor", "featured"]) => {
            return Some((BucketKind::GifFeatured, None));
        }
        (&Method::GET, ["gifs", "trending"])
        | (&Method::GET, ["klipy" | "tenor", "trending-gifs"]) => {
            return Some((BucketKind::GifTrending, None));
        }
        (&Method::GET, ["gifs" | "klipy" | "tenor", "suggest"]) => {
            return Some((BucketKind::GifSuggest, None));
        }
        (&Method::POST, ["gifs" | "klipy" | "tenor", "register-share"]) => {
            return Some((BucketKind::GifRegisterShare, None));
        }
        (&Method::POST, ["oauth2", "applications"]) => {
            return Some((BucketKind::OauthDevCreate, None));
        }
        (&Method::PATCH, ["oauth2", "applications", app_id])
        | (&Method::PATCH, ["oauth2", "applications", app_id, "bot"]) => {
            return Some((BucketKind::OauthDevUpdate, Some(app_id)));
        }
        (&Method::POST, ["oauth2", "applications", app_id, "bot", "reset-token"]) => {
            return Some((BucketKind::OauthDevRotateSecret, Some(app_id)));
        }
        (&Method::DELETE, ["oauth2", "applications", app_id]) => {
            return Some((BucketKind::OauthDevDelete, Some(app_id)));
        }
        (&Method::POST, ["oauth2", "authorize", "consent"]) => {
            return Some((BucketKind::OauthAuthorize, None));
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
            if let Some(v4) = v6.to_ipv4_mapped() {
                return v4.to_string();
            }
            // Group public IPv6 callers by /64 prefix to prevent suffix rotation bypasses.
            let masked = Ipv6Addr::from(u128::from(v6) & (!0u128 << 64));
            let seg = masked.segments();
            format!("{:x}:{:x}:{:x}:{:x}::/64", seg[0], seg[1], seg[2], seg[3])
        }
    }
}

fn normalize_scope_id(raw: &str) -> &str {
    if !raw.is_empty() && raw.len() <= MAX_SCOPE_ID_LEN && raw.bytes().all(|b| b.is_ascii_digit()) {
        raw
    } else {
        "_invalid"
    }
}

pub(crate) fn extract_client_key_from_parts(
    headers: &HeaderMap,
    peer_ip: Option<IpAddr>,
    config: &AppConfig,
) -> String {
    let Some(peer) = peer_ip else {
        return "local".to_string();
    };

    if !config.is_trusted_proxy(peer) {
        return normalize_ip_key(peer);
    }

    if let Some(xff) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
        for part in xff.rsplit(',') {
            let trimmed = part.trim();
            if let Ok(ip) = trimmed.parse::<IpAddr>()
                && !config.is_trusted_proxy(ip)
            {
                return normalize_ip_key(ip);
            }
        }
    }

    if let Some(real_ip) = headers
        .get("x-real-ip")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .and_then(|raw| raw.parse::<IpAddr>().ok())
        && !config.is_trusted_proxy(real_ip)
    {
        return normalize_ip_key(real_ip);
    }

    normalize_ip_key(peer)
}

fn extract_client_key(req: &Request<Body>, config: &AppConfig) -> String {
    let peer_ip = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ci| ci.0.ip());
    extract_client_key_from_parts(req.headers(), peer_ip, config)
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
    State(rl_state): State<RateLimitMiddlewareState>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let Some((kind, scope_opt)) = classify_route(req.method(), req.uri().path()) else {
        return next.run(req).await;
    };

    let client_key = extract_client_key(&req, &rl_state.config);
    let normalized_scope = scope_opt.map(normalize_scope_id);
    let is_bot = is_bot_authorization(&req);
    let now = Instant::now();

    let route_quota =
        match rl_state
            .limiter
            .check_global_and_route(&client_key, kind, normalized_scope, now)
        {
            Ok(q) => q,
            Err((true, global_quota)) => {
                return rate_limited_response(BucketKind::Global, true, global_quota);
            }
            Err((false, route_quota)) => {
                return rate_limited_response(kind, false, route_quota);
            }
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
    use crate::config::TrustedProxyNet;

    fn cfg_with_proxies(proxies: Vec<TrustedProxyNet>) -> AppConfig {
        AppConfig {
            host: "127.0.0.1".to_string(),
            port: 3000,
            public_http_url: String::new(),
            public_ws_url: String::new(),
            cors_allowed_origins: vec![],
            trusted_proxies: proxies,
            database_url: String::new(),
            db_max_connections: 1,
            media_dir: String::new(),
            auth_secret: String::new(),
            klipy_api_key: None,
        }
    }

    #[test]
    fn route_classification_skips_static_and_isolates_gateway_auth_and_expensive_routes() {
        assert_eq!(
            classify_route(&Method::GET, "/static/emoji/1f600.svg"),
            None
        );
        assert_eq!(
            classify_route(&Method::GET, "/gateway"),
            Some((BucketKind::GatewayConnect, None))
        );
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
            Some((BucketKind::ChannelMessageCreate, Some("123")))
        );
        assert_eq!(
            classify_route(&Method::POST, "/api/guilds"),
            Some((BucketKind::GuildCreate, None))
        );
        assert_eq!(
            classify_route(&Method::GET, "/api/discoverable-guilds"),
            Some((BucketKind::DiscoverySearch, None))
        );
        assert_eq!(
            classify_route(&Method::GET, "/api/invites/abc12345"),
            Some((BucketKind::InviteLookup, None))
        );
        assert_eq!(
            classify_route(&Method::POST, "/api/invites/abc12345"),
            Some((BucketKind::InviteJoin, None))
        );
        assert_eq!(
            classify_route(&Method::PATCH, "/api/users/@me/settings"),
            Some((BucketKind::UserSelfUpdate, None))
        );
        assert_eq!(
            classify_route(&Method::PATCH, "/api/guilds/123"),
            Some((BucketKind::GuildUpdate, Some("123")))
        );
        assert_eq!(
            classify_route(&Method::POST, "/api/v9/guilds/123/transfer-ownership"),
            Some((BucketKind::GuildUpdate, Some("123")))
        );
        assert_eq!(
            classify_route(&Method::GET, "/api/gifs/search"),
            Some((BucketKind::GifSearch, None))
        );
        assert_eq!(
            classify_route(&Method::GET, "/api/klipy/featured"),
            Some((BucketKind::GifFeatured, None))
        );
        assert_eq!(
            classify_route(&Method::GET, "/api/gifs/trending"),
            Some((BucketKind::GifTrending, None))
        );
        assert_eq!(
            classify_route(&Method::GET, "/api/tenor/trending-gifs"),
            Some((BucketKind::GifTrending, None))
        );
        assert_eq!(
            classify_route(&Method::GET, "/api/gifs/suggest"),
            Some((BucketKind::GifSuggest, None))
        );
        assert_eq!(
            classify_route(&Method::POST, "/api/gifs/register-share"),
            Some((BucketKind::GifRegisterShare, None))
        );
        assert_eq!(
            classify_route(&Method::POST, "/api/users/@me/favorite-gifs/resolve"),
            Some((BucketKind::FavoriteGifResolve, None))
        );
        assert_eq!(
            classify_route(&Method::GET, "/api/channels/123/threads/search"),
            Some((BucketKind::ChannelThreadSearch, Some("123")))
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
            classify_route(&Method::GET, "/api/guilds/333/emojis"),
            Some((BucketKind::GuildEmojiList, Some("333")))
        );
        assert_eq!(
            classify_route(&Method::POST, "/api/v9/guilds/333/emojis"),
            Some((BucketKind::GuildEmojiCreate, Some("333")))
        );
        assert_eq!(
            classify_route(&Method::POST, "/api/guilds/333/emojis/bulk"),
            Some((BucketKind::GuildEmojiBulkCreate, Some("333")))
        );
        assert_eq!(
            classify_route(&Method::POST, "/api/guilds/333/emojis/clone"),
            Some((BucketKind::GuildEmojiCreate, Some("333")))
        );
        assert_eq!(
            classify_route(&Method::PATCH, "/api/guilds/333/emojis/555"),
            Some((BucketKind::GuildEmojiUpdate, Some("333")))
        );
        assert_eq!(
            classify_route(&Method::DELETE, "/api/guilds/333/emojis/555"),
            Some((BucketKind::GuildEmojiDelete, Some("333")))
        );
        assert_eq!(
            classify_route(&Method::GET, "/api/emojis/555/metadata"),
            Some((BucketKind::EmojiMetadataRead, None))
        );
        assert_eq!(
            classify_route(&Method::GET, "/api/v9/emojis/555/source"),
            Some((BucketKind::EmojiMetadataRead, None))
        );
        assert_eq!(
            classify_route(&Method::GET, "/api/guilds/333/stickers"),
            Some((BucketKind::GuildStickerList, Some("333")))
        );
        assert_eq!(
            classify_route(&Method::POST, "/api/v9/guilds/333/stickers"),
            Some((BucketKind::GuildStickerCreate, Some("333")))
        );
        assert_eq!(
            classify_route(&Method::POST, "/api/guilds/333/stickers/bulk"),
            Some((BucketKind::GuildStickerBulkCreate, Some("333")))
        );
        assert_eq!(
            classify_route(&Method::POST, "/api/guilds/333/stickers/clone"),
            Some((BucketKind::GuildStickerCreate, Some("333")))
        );
        assert_eq!(
            classify_route(&Method::PATCH, "/api/guilds/333/stickers/555"),
            Some((BucketKind::GuildStickerUpdate, Some("333")))
        );
        assert_eq!(
            classify_route(&Method::DELETE, "/api/guilds/333/stickers/555"),
            Some((BucketKind::GuildStickerDelete, Some("333")))
        );
        assert_eq!(
            classify_route(&Method::GET, "/api/stickers/555/metadata"),
            Some((BucketKind::StickerMetadataRead, None))
        );
        assert_eq!(
            classify_route(&Method::GET, "/api/v9/stickers/555/source"),
            Some((BucketKind::StickerMetadataRead, None))
        );
        assert_eq!(
            classify_route(&Method::GET, "/media/avatars/333/0123abcd.webp"),
            None
        );
        assert_eq!(
            classify_route(&Method::GET, "/media/attachments/111/222/hello.png"),
            None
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
        assert_eq!(
            classify_route(&Method::GET, "/api/users/@me/applications"),
            Some((BucketKind::OauthDevList, None))
        );
        assert_eq!(
            classify_route(&Method::GET, "/api/v9/users/@me/sudo/mfa-methods"),
            Some((BucketKind::SudoMfaMethods, None))
        );
        assert_eq!(
            classify_route(&Method::POST, "/api/oauth2/applications"),
            Some((BucketKind::OauthDevCreate, None))
        );
        assert_eq!(
            classify_route(&Method::GET, "/api/oauth2/applications/@me"),
            Some((BucketKind::OauthDevList, None))
        );
        assert_eq!(
            classify_route(&Method::GET, "/api/applications/@me"),
            Some((BucketKind::OauthDevList, None))
        );
        assert_eq!(
            classify_route(&Method::GET, "/api/oauth2/applications/777"),
            Some((BucketKind::OauthDevList, None))
        );
        assert_eq!(
            classify_route(
                &Method::POST,
                "/api/v9/oauth2/applications/777/bot/reset-token"
            ),
            Some((BucketKind::OauthDevRotateSecret, Some("777")))
        );
        assert_eq!(
            classify_route(&Method::DELETE, "/api/oauth2/applications/777"),
            Some((BucketKind::OauthDevDelete, Some("777")))
        );
        assert_eq!(
            classify_route(&Method::GET, "/api/oauth2/applications/777/public"),
            Some((BucketKind::OauthDevList, None))
        );
        assert_eq!(
            classify_route(&Method::PATCH, "/api/oauth2/applications/777"),
            Some((BucketKind::OauthDevUpdate, Some("777")))
        );
        assert_eq!(
            classify_route(&Method::PATCH, "/api/v9/oauth2/applications/777/bot"),
            Some((BucketKind::OauthDevUpdate, Some("777")))
        );
        assert_eq!(
            classify_route(&Method::POST, "/api/oauth2/authorize/consent"),
            Some((BucketKind::OauthAuthorize, None))
        );
        assert_eq!(
            classify_route(&Method::GET, "/api/users/@me/channels"),
            Some((BucketKind::UserChannels, None))
        );
        assert_eq!(
            classify_route(&Method::GET, "/api/v9/users/@me/channels"),
            Some((BucketKind::UserChannels, None))
        );
    }

    #[test]
    fn trusted_proxy_extraction_uses_rightmost_untrusted_xff_and_ignores_spoofing() {
        let peer: IpAddr = "127.0.0.1".parse().unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-forwarded-for",
            HeaderValue::from_static("9.9.9.9, 198.51.100.7, 127.0.0.1"),
        );
        headers.insert("x-real-ip", HeaderValue::from_static("spoofed-value"));

        let untrusted_cfg = cfg_with_proxies(vec![]);
        assert_eq!(
            extract_client_key_from_parts(&headers, Some(peer), &untrusted_cfg),
            "127.0.0.1"
        );

        let trusted_cfg = cfg_with_proxies(vec![TrustedProxyNet::parse("127.0.0.1").unwrap()]);
        assert_eq!(
            extract_client_key_from_parts(&headers, Some(peer), &trusted_cfg),
            "198.51.100.7"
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

    #[test]
    fn scoped_bucket_flood_does_not_evict_active_auth_lockout() {
        let limiter = RateLimiter::new();
        let now = Instant::now();

        for _ in 0..15 {
            assert!(
                limiter
                    .check_global_and_route("9.9.9.9", BucketKind::AuthStrict, None, now)
                    .is_ok()
            );
        }
        assert!(
            limiter
                .check_global_and_route("9.9.9.9", BucketKind::AuthStrict, None, now)
                .is_err()
        );

        for i in 0..200 {
            let scope = format!("ch_{i}");
            let _ = limiter.check_global_and_route(
                "9.9.9.9",
                BucketKind::ChannelTyping,
                Some(&scope),
                now,
            );
        }

        assert!(
            limiter
                .check_global_and_route("9.9.9.9", BucketKind::AuthStrict, None, now)
                .is_err()
        );
    }
}
