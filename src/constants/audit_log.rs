#![allow(dead_code)]

use serde::{Deserialize, Serialize};

/// Fluxer guild audit log action types (`packages/constants/src/AuditLogActionType.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u32", into = "u32")]
#[repr(u32)]
pub enum AuditLogActionType {
    GuildUpdate = 1,
    ChannelCreate = 10,
    ChannelUpdate = 11,
    ChannelDelete = 12,
    ChannelOverwriteCreate = 13,
    ChannelOverwriteUpdate = 14,
    ChannelOverwriteDelete = 15,
    MemberKick = 20,
    MemberPrune = 21,
    MemberBanAdd = 22,
    MemberBanRemove = 23,
    MemberUpdate = 24,
    MemberRoleUpdate = 25,
    MemberMove = 26,
    MemberDisconnect = 27,
    BotAdd = 28,
    RoleCreate = 30,
    RoleUpdate = 31,
    RoleDelete = 32,
    InviteCreate = 40,
    InviteUpdate = 41,
    InviteDelete = 42,
    WebhookCreate = 50,
    WebhookUpdate = 51,
    WebhookDelete = 52,
    EmojiCreate = 60,
    EmojiUpdate = 61,
    EmojiDelete = 62,
    MessageDelete = 72,
    MessageBulkDelete = 73,
    MessagePin = 74,
    MessageUnpin = 75,
    StickerCreate = 90,
    StickerUpdate = 91,
    StickerDelete = 92,
    ThreadCreate = 110,
    ThreadUpdate = 111,
    ThreadDelete = 112,
}

impl AuditLogActionType {
    pub const fn try_from_u32(val: u32) -> Option<Self> {
        match val {
            1 => Some(Self::GuildUpdate),
            10 => Some(Self::ChannelCreate),
            11 => Some(Self::ChannelUpdate),
            12 => Some(Self::ChannelDelete),
            13 => Some(Self::ChannelOverwriteCreate),
            14 => Some(Self::ChannelOverwriteUpdate),
            15 => Some(Self::ChannelOverwriteDelete),
            20 => Some(Self::MemberKick),
            21 => Some(Self::MemberPrune),
            22 => Some(Self::MemberBanAdd),
            23 => Some(Self::MemberBanRemove),
            24 => Some(Self::MemberUpdate),
            25 => Some(Self::MemberRoleUpdate),
            26 => Some(Self::MemberMove),
            27 => Some(Self::MemberDisconnect),
            28 => Some(Self::BotAdd),
            30 => Some(Self::RoleCreate),
            31 => Some(Self::RoleUpdate),
            32 => Some(Self::RoleDelete),
            40 => Some(Self::InviteCreate),
            41 => Some(Self::InviteUpdate),
            42 => Some(Self::InviteDelete),
            50 => Some(Self::WebhookCreate),
            51 => Some(Self::WebhookUpdate),
            52 => Some(Self::WebhookDelete),
            60 => Some(Self::EmojiCreate),
            61 => Some(Self::EmojiUpdate),
            62 => Some(Self::EmojiDelete),
            72 => Some(Self::MessageDelete),
            73 => Some(Self::MessageBulkDelete),
            74 => Some(Self::MessagePin),
            75 => Some(Self::MessageUnpin),
            90 => Some(Self::StickerCreate),
            91 => Some(Self::StickerUpdate),
            92 => Some(Self::StickerDelete),
            110 => Some(Self::ThreadCreate),
            111 => Some(Self::ThreadUpdate),
            112 => Some(Self::ThreadDelete),
            _ => None,
        }
    }

    pub const fn is_thread_action(self) -> bool {
        matches!(
            self,
            Self::ThreadCreate | Self::ThreadUpdate | Self::ThreadDelete
        )
    }
}

impl TryFrom<u32> for AuditLogActionType {
    type Error = &'static str;

    fn try_from(value: u32) -> Result<Self, Self::Error> {
        Self::try_from_u32(value).ok_or("Unknown audit log action type")
    }
}

impl From<AuditLogActionType> for u32 {
    fn from(action: AuditLogActionType) -> u32 {
        action as u32
    }
}

/// How a member joined a guild (`JoinSourceTypes` in `GuildConstants.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum JoinSourceType {
    Creator = 0,
    InstantInvite = 1,
    VanityUrl = 2,
    BotInvite = 3,
    AdminForceAdd = 4,
    Discovery = 6,
}

impl JoinSourceType {
    pub const fn is_valid_u8(val: u8) -> bool {
        matches!(val, 0 | 1 | 2 | 3 | 4 | 6)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_audit_log_action_types() {
        for raw in [
            1, 10, 11, 12, 13, 14, 15, 20, 21, 22, 23, 24, 25, 26, 27, 28, 30, 31, 32, 40, 41, 42,
            50, 51, 52, 60, 61, 62, 72, 73, 74, 75, 90, 91, 92, 110, 111, 112,
        ] {
            let parsed = AuditLogActionType::try_from_u32(raw).expect("known action type");
            assert_eq!(u32::from(parsed), raw);
        }
        assert!(AuditLogActionType::try_from_u32(999).is_none());
        assert!(AuditLogActionType::ThreadCreate.is_thread_action());
        assert!(!AuditLogActionType::MemberKick.is_thread_action());
    }
}
