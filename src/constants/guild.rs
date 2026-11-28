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
pub const SYSTEM_CHANNEL_FLAGS_MASK: u32 = 1 << 0;
