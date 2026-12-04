use bitflags::bitflags;
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(into = "u8")]
pub enum VerificationLevel {
    None = 0,
    Low = 1,
    Medium = 2,
    High = 3,
    VeryHigh = 4,
}

impl From<u8> for VerificationLevel {
    fn from(level: u8) -> Self {
        match level {
            1 => Self::Low,
            2 => Self::Medium,
            3 => Self::High,
            4 => Self::VeryHigh,
            _ => Self::None,
        }
    }
}

impl From<VerificationLevel> for u8 {
    fn from(level: VerificationLevel) -> u8 {
        level as u8
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(into = "u8")]
pub enum DiscoveryCategory {
    Gaming = 0,
    Music = 1,
    Entertainment = 2,
    Education = 3,
    ScienceAndTechnology = 4,
    ContentCreator = 5,
    AnimeAndManga = 6,
    MoviesAndTV = 7,
    Other = 8,
}

impl DiscoveryCategory {
    pub const ALL: [Self; 9] = [
        Self::Gaming,
        Self::Music,
        Self::Entertainment,
        Self::Education,
        Self::ScienceAndTechnology,
        Self::ContentCreator,
        Self::AnimeAndManga,
        Self::MoviesAndTV,
        Self::Other,
    ];

    pub const fn try_from_u8(category: u8) -> Option<Self> {
        match category {
            0 => Some(Self::Gaming),
            1 => Some(Self::Music),
            2 => Some(Self::Entertainment),
            3 => Some(Self::Education),
            4 => Some(Self::ScienceAndTechnology),
            5 => Some(Self::ContentCreator),
            6 => Some(Self::AnimeAndManga),
            7 => Some(Self::MoviesAndTV),
            8 => Some(Self::Other),
            _ => None,
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Gaming => "Gaming",
            Self::Music => "Music",
            Self::Entertainment => "Entertainment",
            Self::Education => "Education",
            Self::ScienceAndTechnology => "Science & Technology",
            Self::ContentCreator => "Content Creator",
            Self::AnimeAndManga => "Anime & Manga",
            Self::MoviesAndTV => "Movies & TV",
            Self::Other => "Other",
        }
    }
}

impl From<u8> for DiscoveryCategory {
    fn from(category: u8) -> Self {
        Self::try_from_u8(category).unwrap_or(Self::Other)
    }
}

impl From<DiscoveryCategory> for u8 {
    fn from(category: DiscoveryCategory) -> u8 {
        category as u8
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DiscoveryApplicationStatus {
    Pending,
    Approved,
    Rejected,
    Removed,
}

impl DiscoveryApplicationStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
            Self::Removed => "removed",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "pending" => Some(Self::Pending),
            "approved" => Some(Self::Approved),
            "rejected" => Some(Self::Rejected),
            "removed" => Some(Self::Removed),
            _ => None,
        }
    }
}

pub const SUPPORTED_PRIMARY_LANGUAGES: [&str; 33] = [
    "ar", "bg", "cs", "da", "de", "el", "en-US", "es-ES", "es-419", "fi", "fr", "he", "hi", "hr",
    "hu", "id", "it", "ja", "ko", "lt", "nl", "no", "pl", "pt-BR", "ro", "ru", "sv-SE", "th", "tr",
    "uk", "vi", "zh-CN", "zh-TW",
];

pub fn normalize_primary_language(raw: &str) -> Option<&'static str> {
    let trimmed = raw.trim();
    SUPPORTED_PRIMARY_LANGUAGES
        .iter()
        .copied()
        .find(|lang| lang.eq_ignore_ascii_case(trimmed))
}

pub const DISCOVERY_ENABLED: bool = true;
pub const DISCOVERY_AUTO_APPROVE: bool = true;

pub const DEFAULT_GUILD_AFK_TIMEOUT: u32 = 300;
pub const DEFAULT_VOICE_BITRATE: u32 = 64_000;
pub const DEFAULT_VOICE_CONNECTION_LIMIT: u32 = 5;
pub const DEFAULT_PRIMARY_LANGUAGE: &str = "en-US";
pub const FEATURE_DISCOVERABLE: &str = "DISCOVERABLE";
pub const FEATURE_BANNER: &str = "BANNER";
pub const FEATURE_INVITE_SPLASH: &str = "INVITE_SPLASH";
pub const FEATURE_ANIMATED_ICON: &str = "ANIMATED_ICON";
pub const FEATURE_ANIMATED_BANNER: &str = "ANIMATED_BANNER";
pub const FEATURE_AUDIO_BITRATE_128_KBPS: &str = "AUDIO_BITRATE_128_KBPS";
pub const FEATURE_AUDIO_BITRATE_256_KBPS: &str = "AUDIO_BITRATE_256_KBPS";
pub const FEATURE_AUDIO_BITRATE_384_KBPS: &str = "AUDIO_BITRATE_384_KBPS";
pub const FEATURE_MORE_EMOJI: &str = "MORE_EMOJI";
pub const FEATURE_UNLIMITED_EMOJI: &str = "UNLIMITED_EMOJI";
pub const FEATURE_UNLIMITED_STICKERS: &str = "UNLIMITED_STICKERS";
pub const FEATURE_EXPRESSION_PURGE_ALLOWED: &str = "EXPRESSION_PURGE_ALLOWED";
pub const FEATURE_VERY_LARGE_GUILD: &str = "VERY_LARGE_GUILD";
pub const FEATURE_VIP_VOICE: &str = "VIP_VOICE";
pub const FEATURE_VERIFIED: &str = "VERIFIED";
pub const FEATURE_PARTNERED: &str = "PARTNERED";
pub const SYSTEM_CHANNEL_FLAGS_MASK: u32 = 1 << 0;

bitflags! {
    /// Operator-managed perk features persisted on `guilds.feature_flags`.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct GuildPerkFlags: u32 {
        const AUDIO_BITRATE_128_KBPS = 1 << 0;
        const AUDIO_BITRATE_256_KBPS = 1 << 1;
        const AUDIO_BITRATE_384_KBPS = 1 << 2;
        const MORE_EMOJI = 1 << 3;
        const UNLIMITED_EMOJI = 1 << 4;
        const EXPRESSION_PURGE_ALLOWED = 1 << 5;
        const VERY_LARGE_GUILD = 1 << 6;
        const VIP_VOICE = 1 << 7;
        const UNLIMITED_STICKERS = 1 << 8;
    }
}

impl GuildPerkFlags {
    pub const PREMIUM_MAX: Self = Self::AUDIO_BITRATE_384_KBPS
        .union(Self::MORE_EMOJI)
        .union(Self::UNLIMITED_EMOJI)
        .union(Self::UNLIMITED_STICKERS);

    const FEATURE_MAP: &[(Self, &str)] = &[
        (Self::AUDIO_BITRATE_128_KBPS, FEATURE_AUDIO_BITRATE_128_KBPS),
        (Self::AUDIO_BITRATE_256_KBPS, FEATURE_AUDIO_BITRATE_256_KBPS),
        (Self::AUDIO_BITRATE_384_KBPS, FEATURE_AUDIO_BITRATE_384_KBPS),
        (Self::MORE_EMOJI, FEATURE_MORE_EMOJI),
        (Self::UNLIMITED_EMOJI, FEATURE_UNLIMITED_EMOJI),
        (Self::UNLIMITED_STICKERS, FEATURE_UNLIMITED_STICKERS),
        (
            Self::EXPRESSION_PURGE_ALLOWED,
            FEATURE_EXPRESSION_PURGE_ALLOWED,
        ),
        (Self::VERY_LARGE_GUILD, FEATURE_VERY_LARGE_GUILD),
        (Self::VIP_VOICE, FEATURE_VIP_VOICE),
    ];

    pub fn push_feature_names(self, out: &mut Vec<String>) {
        for &(flag, name) in Self::FEATURE_MAP {
            if self.contains(flag) {
                out.push(name.to_string());
            }
        }
    }
}

pub fn effective_guild_features(
    discoverable: bool,
    feature_flags: u32,
    premium_everyone: bool,
) -> Vec<String> {
    let mut features = default_guild_features(discoverable);
    let mut perks = GuildPerkFlags::from_bits_truncate(feature_flags);
    if premium_everyone {
        perks |= GuildPerkFlags::PREMIUM_MAX;
    }
    perks.push_feature_names(&mut features);
    features
}

pub fn default_guild_features(discoverable: bool) -> Vec<String> {
    let mut features = vec![
        FEATURE_BANNER.to_string(),
        FEATURE_INVITE_SPLASH.to_string(),
        FEATURE_ANIMATED_ICON.to_string(),
        FEATURE_ANIMATED_BANNER.to_string(),
    ];
    if discoverable {
        features.push(FEATURE_DISCOVERABLE.to_string());
    }
    features
}
