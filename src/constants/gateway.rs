#![allow(dead_code)]

use serde::{Deserialize, Serialize};

pub const HEARTBEAT_INTERVAL: u32 = 41_250;
pub const HEARTBEAT_TIMEOUT_MS: u64 = (HEARTBEAT_INTERVAL as u64) * 2 + 5_000;
pub const IDENTIFY_TIMEOUT_MS: u64 = 30_000;
pub const REAPER_INTERVAL_SECS: u64 = 15;
pub const SESSION_REVALIDATE_INTERVAL_SECS: u64 = 300;

pub const MAX_PAYLOAD_BYTES: usize = 16_384;
pub const GATEWAY_RATE_LIMIT_WINDOW_SECS: u64 = 60;
pub const GATEWAY_MAX_EVENTS_PER_WINDOW: u32 = 120;
pub const GATEWAY_PRE_AUTH_MAX_EVENTS: u32 = 10;
pub const GATEWAY_MAX_EXPENSIVE_OPS_PER_WINDOW: u32 = 30;
pub const MAX_GATEWAY_SESSIONS_PER_USER: usize = 100;
pub const MAX_GATEWAY_BOT_SESSIONS_PER_USER: usize = 16;
pub const MAX_GATEWAY_CONNECTIONS_GLOBAL: usize = 10_000;
pub const MAX_GATEWAY_CONNECTIONS_PER_IP: usize = 64;
pub const GATEWAY_SEND_QUEUE_CAPACITY: usize = 512;
pub const GATEWAY_WRITE_TIMEOUT_SECS: u64 = 5;
pub const ZSTD_DECODE_CHUNK_BYTES: usize = 4_096;
pub const ZSTD_COMPRESSION_LEVEL: i32 = 3;
pub const ZSTD_ENCODER_WINDOW_LOG: u32 = 16;
pub const ZSTD_DECODER_WINDOW_LOG_MAX: u32 = 21;
pub const READY_VERSION: u8 = 1;
pub const READY_MAX_PRESENCES: usize = 2_000;
pub const MEMBER_LIST_RANGE_MAX_SPAN: i64 = 99;
pub const MAX_LAZY_REQUEST_ACTIONS_PER_FRAME: usize = 16;
pub const MAX_SUBSCRIBE_MEMBERS_DISPATCH_BATCH: usize = 250;
pub const LARGE_GUILD_THRESHOLD: usize = 250;
pub const MAX_IGNORED_EVENTS: usize = 256;
pub const REQUEST_GUILD_MEMBERS_CHUNK_SIZE: usize = 1_000;
pub const REQUEST_GUILD_MEMBERS_MAX_GUILDS: usize = 25;
pub const REQUEST_GUILD_MEMBERS_MAX_QUERY_LEN: usize = 100;
pub const REQUEST_GUILD_MEMBERS_FULL_LIST_LIMIT: u32 = 100_000;
pub const REQUEST_GUILD_MEMBERS_DEFAULT_QUERY_LIMIT: u32 = 25;
pub const REQUEST_GUILD_MEMBERS_ACCOUNT_WINDOW_MS: u64 = 10_000;
pub const REQUEST_GUILD_MEMBERS_ACCOUNT_MAX: usize = 12;
pub const REQUEST_GUILD_MEMBERS_GUILD_WINDOW_MS: u64 = 10_000;
pub const REQUEST_GUILD_MEMBERS_GUILD_MAX: usize = 40;
pub const REQUEST_GUILD_MEMBERS_BOT_FULL_LIST_COOLDOWN_MS: u64 = 30_000;

#[derive(Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum GatewayEncoding {
    Json,
}

#[derive(Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum GatewayCompression {
    ZstdStream,
}

/// See: https://docs.discord.com/developers/topics/opcodes-and-status-codes#gateway-gateway-close-event-codes
/// See: https://docs.fluxer.app/gateway/opcodes-and-close-codes
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub enum Opcode {
    Dispatch = 0,
    Heartbeat = 1,
    Identify = 2,
    PresenceUpdate = 3,
    VoiceStateUpdate = 4,
    VoiceServerPing = 5,
    Resume = 6,
    Reconnect = 7,
    RequestGuildMembers = 8,
    InvalidSession = 9,
    Hello = 10,
    HeartbeatAck = 11,
    GatewayError = 12,
    VoiceSignal = 13,
    LazyRequest = 14,
    RequestGuildCounts = 15,
    RequestChannelMemberCounts = 16,
    RequestForumUnreads = 28,
}

impl TryFrom<u8> for Opcode {
    type Error = String;

    fn try_from(op: u8) -> Result<Self, Self::Error> {
        match op {
            0 => Ok(Self::Dispatch),
            1 => Ok(Self::Heartbeat),
            2 => Ok(Self::Identify),
            3 => Ok(Self::PresenceUpdate),
            4 => Ok(Self::VoiceStateUpdate),
            5 => Ok(Self::VoiceServerPing),
            6 => Ok(Self::Resume),
            7 => Ok(Self::Reconnect),
            8 => Ok(Self::RequestGuildMembers),
            9 => Ok(Self::InvalidSession),
            10 => Ok(Self::Hello),
            11 => Ok(Self::HeartbeatAck),
            12 => Ok(Self::GatewayError),
            13 => Ok(Self::VoiceSignal),
            14 => Ok(Self::LazyRequest),
            15 => Ok(Self::RequestGuildCounts),
            16 => Ok(Self::RequestChannelMemberCounts),
            28 => Ok(Self::RequestForumUnreads),
            _ => Err(format!("Unknown gateway opcode: {op}")),
        }
    }
}

impl From<Opcode> for u8 {
    fn from(op: Opcode) -> u8 {
        op as u8
    }
}

pub mod close_codes {
    pub const UNKNOWN_ERROR: (u16, &str) =
        (4000, "We're not sure what went wrong. Try reconnecting?");
    pub const UNKNOWN_OPCODE: (u16, &str) = (
        4001,
        "You sent an invalid Gateway opcode or an invalid payload for an opcode. Don't do that!",
    );
    pub const DECODE_ERROR: (u16, &str) = (4002, "Invalid Gateway payload.");
    pub const NOT_AUTHENTICATED: (u16, &str) = (
        4003,
        "You sent us a payload prior to identifying, or this session has been invalidated.",
    );
    pub const AUTHENTICATION_FAILED: (u16, &str) = (
        4004,
        "The account token sent with your identify payload is incorrect.",
    );
    pub const ALREADY_AUTHENTICATED: (u16, &str) = (
        4005,
        "You sent more than one identify payload. Don't do that!",
    );
    pub const INVALID_SEQ: (u16, &str) = (
        4007,
        "The sequence sent when resuming the session was invalid. Reconnect and start a new session.",
    );
    pub const RATE_LIMITED: (u16, &str) = (
        4008,
        "Woah nelly! You're sending payloads to us too quickly. Slow it down! You will be disconnected on receiving this.",
    );
    pub const SESSION_TIMED_OUT: (u16, &str) = (
        4009,
        "Your session timed out. Reconnect and start a new one.",
    );
    pub const INVALID_SHARD: (u16, &str) = (4010, "You sent us an invalid shard when identifying.");
    pub const SHARDING_REQUIRED: (u16, &str) = (
        4011,
        "The session would have handled too many guilds - you are required to shard your connection in order to connect.",
    );
    pub const INVALID_API_VERSION: (u16, &str) =
        (4012, "You sent an invalid version for the gateway.");
    pub const INVALID_INTENTS: (u16, &str) = (
        4013,
        "You sent an invalid intent for a Gateway Intent. You may have incorrectly calculated the bitwise value.",
    );
    pub const DISALLOWED_INTENTS: (u16, &str) = (
        4014,
        "You sent a disallowed intent for a Gateway Intent. You may have tried to specify an intent that you have not enabled or are not approved for.",
    );
}

pub mod events {
    pub const READY: &str = "READY";
    pub const SESSIONS_REPLACE: &str = "SESSIONS_REPLACE";
    pub const RESUMED: &str = "RESUMED";
    pub const RATE_LIMITED: &str = "RATE_LIMITED";
    pub const GUILD_CREATE: &str = "GUILD_CREATE";
    pub const GUILD_UPDATE: &str = "GUILD_UPDATE";
    pub const GUILD_DELETE: &str = "GUILD_DELETE";
    pub const CHANNEL_CREATE: &str = "CHANNEL_CREATE";
    pub const CHANNEL_UPDATE: &str = "CHANNEL_UPDATE";
    pub const CHANNEL_DELETE: &str = "CHANNEL_DELETE";
    pub const THREAD_CREATE: &str = "THREAD_CREATE";
    pub const THREAD_UPDATE: &str = "THREAD_UPDATE";
    pub const THREAD_DELETE: &str = "THREAD_DELETE";
    pub const THREAD_LIST_SYNC: &str = "THREAD_LIST_SYNC";
    pub const THREAD_MEMBER_UPDATE: &str = "THREAD_MEMBER_UPDATE";
    pub const THREAD_MEMBERS_UPDATE: &str = "THREAD_MEMBERS_UPDATE";
    pub const THREAD_MEMBER_LIST_UPDATE: &str = "THREAD_MEMBER_LIST_UPDATE";
    pub const FORUM_UNREADS: &str = "FORUM_UNREADS";
    pub const GUILD_ROLE_CREATE: &str = "GUILD_ROLE_CREATE";
    pub const GUILD_ROLE_UPDATE: &str = "GUILD_ROLE_UPDATE";
    pub const GUILD_ROLE_UPDATE_BULK: &str = "GUILD_ROLE_UPDATE_BULK";
    pub const GUILD_ROLE_DELETE: &str = "GUILD_ROLE_DELETE";
    pub const GUILD_EMOJIS_UPDATE: &str = "GUILD_EMOJIS_UPDATE";
    pub const GUILD_STICKERS_UPDATE: &str = "GUILD_STICKERS_UPDATE";
    pub const GUILD_MEMBER_ADD: &str = "GUILD_MEMBER_ADD";
    pub const GUILD_MEMBER_UPDATE: &str = "GUILD_MEMBER_UPDATE";
    pub const GUILD_MEMBER_REMOVE: &str = "GUILD_MEMBER_REMOVE";
    pub const GUILD_MEMBERS_CHUNK: &str = "GUILD_MEMBERS_CHUNK";
    pub const GUILD_MEMBER_LIST_UPDATE: &str = "GUILD_MEMBER_LIST_UPDATE";
    pub const GUILD_AUDIT_LOG_ENTRY_CREATE: &str = "GUILD_AUDIT_LOG_ENTRY_CREATE";
    pub const GUILD_BAN_ADD: &str = "GUILD_BAN_ADD";
    pub const GUILD_BAN_REMOVE: &str = "GUILD_BAN_REMOVE";
    pub const MESSAGE_CREATE: &str = "MESSAGE_CREATE";
    pub const MESSAGE_UPDATE: &str = "MESSAGE_UPDATE";
    pub const MESSAGE_DELETE: &str = "MESSAGE_DELETE";
    pub const MESSAGE_DELETE_BULK: &str = "MESSAGE_DELETE_BULK";
    pub const MESSAGE_ACK: &str = "MESSAGE_ACK";
    pub const TYPING_START: &str = "TYPING_START";
    pub const PRESENCE_UPDATE: &str = "PRESENCE_UPDATE";
    pub const USER_UPDATE: &str = "USER_UPDATE";
    pub const USER_SETTINGS_UPDATE: &str = "USER_SETTINGS_UPDATE";
}
