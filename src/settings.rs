use std::sync::{Arc, RwLock};

use serde::{Deserialize, Serialize};

use crate::constants::guild::{DISCOVERY_AUTO_APPROVE, DISCOVERY_ENABLED};
use crate::constants::limits::{
    DEFAULT_ATTACHMENT_MAX_SIZE_MIB, DEFAULT_ATTACHMENT_PREMIUM_MAX_SIZE_MIB,
    DEFAULT_ATTACHMENT_RETENTION_DAYS, DEFAULT_MEDIA_MAX_STORAGE_MIB,
    DEFAULT_MEDIA_MIN_FREE_DISK_MIB, DISCOVERY_MIN_MEMBER_COUNT, MAX_ATTACHMENT_RETENTION_DAYS,
    MAX_ATTACHMENT_SIZE_CONFIG_MIB, MAX_MEDIA_MAX_STORAGE_MIB, MAX_MEDIA_MIN_FREE_DISK_MIB,
};

pub const MAX_RUNTIME_DISCOVERY_MIN_MEMBERS: u64 = 1_000_000;
pub const DEFAULT_UPDATE_CHECK_INTERVAL_HOURS: u64 = 24;
pub const MAX_UPDATE_CHECK_INTERVAL_HOURS: u64 = 168;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LoginMode {
    #[default]
    Username,
    Email,
}

impl LoginMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Username => "username",
            Self::Email => "email",
        }
    }

    pub fn parse(raw: &str) -> Self {
        if raw.trim().eq_ignore_ascii_case("email") {
            Self::Email
        } else {
            Self::Username
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TagStyle {
    #[default]
    None,
    Random,
}

impl TagStyle {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Random => "random",
        }
    }

    pub fn parse(raw: &str) -> Self {
        if raw.trim().eq_ignore_ascii_case("random") {
            Self::Random
        } else {
            Self::None
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RegistrationMode {
    #[default]
    Open,
    Closed,
}

impl RegistrationMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Closed => "closed",
        }
    }

    pub fn parse(raw: &str) -> Self {
        if raw.trim().eq_ignore_ascii_case("closed") {
            Self::Closed
        } else {
            Self::Open
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GuildCreationPolicy {
    #[default]
    Staff,
    Everyone,
}

impl GuildCreationPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Staff => "staff",
            Self::Everyone => "everyone",
        }
    }

    pub fn parse(raw: &str) -> Self {
        if raw.trim().eq_ignore_ascii_case("everyone") {
            Self::Everyone
        } else {
            Self::Staff
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RuntimeAuthSettings {
    pub login_mode: LoginMode,
    pub tag_style: TagStyle,
    pub registration_mode: RegistrationMode,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RuntimeDiscoverySettings {
    pub enabled: bool,
    pub min_member_count: u64,
    pub auto_approve: bool,
}

impl Default for RuntimeDiscoverySettings {
    fn default() -> Self {
        Self {
            enabled: DISCOVERY_ENABLED,
            min_member_count: DISCOVERY_MIN_MEMBER_COUNT,
            auto_approve: DISCOVERY_AUTO_APPROVE,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RuntimeCommunitySettings {
    pub guild_creation_policy: GuildCreationPolicy,
    pub premium_everyone: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RuntimeGifSettings {
    pub enabled: bool,
}

impl Default for RuntimeGifSettings {
    fn default() -> Self {
        Self { enabled: true }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RuntimeMediaSettings {
    pub uploads_enabled: bool,
    pub max_storage_mib: u64,
    pub min_free_disk_mib: u64,
    pub attachment_max_size_mib: u64,
    pub attachment_premium_max_size_mib: u64,
    pub attachment_retention_days: u64,
}

impl Default for RuntimeMediaSettings {
    fn default() -> Self {
        Self {
            uploads_enabled: true,
            max_storage_mib: DEFAULT_MEDIA_MAX_STORAGE_MIB,
            min_free_disk_mib: DEFAULT_MEDIA_MIN_FREE_DISK_MIB,
            attachment_max_size_mib: DEFAULT_ATTACHMENT_MAX_SIZE_MIB,
            attachment_premium_max_size_mib: DEFAULT_ATTACHMENT_PREMIUM_MAX_SIZE_MIB,
            attachment_retention_days: DEFAULT_ATTACHMENT_RETENTION_DAYS,
        }
    }
}

impl RuntimeMediaSettings {
    pub fn max_storage_bytes(&self) -> Option<u64> {
        (self.max_storage_mib > 0).then(|| self.max_storage_mib.saturating_mul(1024 * 1024))
    }

    pub fn min_free_disk_bytes(&self) -> u64 {
        self.min_free_disk_mib.saturating_mul(1024 * 1024)
    }

    pub fn attachment_max_size_bytes(&self) -> u64 {
        self.attachment_max_size_mib
            .clamp(1, MAX_ATTACHMENT_SIZE_CONFIG_MIB)
            .saturating_mul(1024 * 1024)
    }

    pub fn attachment_premium_max_size_bytes(&self) -> u64 {
        self.attachment_premium_max_size_mib
            .max(self.attachment_max_size_mib)
            .clamp(1, MAX_ATTACHMENT_SIZE_CONFIG_MIB)
            .saturating_mul(1024 * 1024)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RuntimeBrandingSettings {
    pub name: String,
    pub description: Option<String>,
    pub image: Option<String>,
    pub color: Option<String>,
    pub country_code: String,
    pub contact_email: Option<String>,
    pub owner_id: Option<String>,
    pub website_url: Option<String>,
    pub terms_url: Option<String>,
    pub privacy_url: Option<String>,
    pub guidelines_url: Option<String>,
    pub webapp_url: Option<String>,
}

impl Default for RuntimeBrandingSettings {
    fn default() -> Self {
        Self {
            name: "Rigel".to_string(),
            description: Some("A self-hosted Rigel server.".to_string()),
            image: None,
            color: None,
            country_code: "US".to_string(),
            contact_email: None,
            owner_id: None,
            website_url: None,
            terms_url: None,
            privacy_url: None,
            guidelines_url: None,
            webapp_url: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RuntimeUpdateSettings {
    pub include_prerelease: bool,
    pub auto_check: bool,
    pub auto_update: bool,
    pub check_interval_hours: u64,
}

impl Default for RuntimeUpdateSettings {
    fn default() -> Self {
        Self {
            include_prerelease: false,
            auto_check: false,
            auto_update: false,
            check_interval_hours: DEFAULT_UPDATE_CHECK_INTERVAL_HOURS,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RuntimeSettings {
    pub auth: RuntimeAuthSettings,
    pub discovery: RuntimeDiscoverySettings,
    pub community: RuntimeCommunitySettings,
    pub media: RuntimeMediaSettings,
    pub gif: RuntimeGifSettings,
    pub branding: RuntimeBrandingSettings,
    pub updates: RuntimeUpdateSettings,
}

impl RuntimeSettings {
    pub fn sanitize(&mut self) {
        self.discovery.min_member_count = self
            .discovery
            .min_member_count
            .min(MAX_RUNTIME_DISCOVERY_MIN_MEMBERS);

        self.media.max_storage_mib = self.media.max_storage_mib.min(MAX_MEDIA_MAX_STORAGE_MIB);
        self.media.min_free_disk_mib = self
            .media
            .min_free_disk_mib
            .min(MAX_MEDIA_MIN_FREE_DISK_MIB);
        self.media.attachment_max_size_mib = self
            .media
            .attachment_max_size_mib
            .clamp(1, MAX_ATTACHMENT_SIZE_CONFIG_MIB);
        self.media.attachment_premium_max_size_mib = self
            .media
            .attachment_premium_max_size_mib
            .max(self.media.attachment_max_size_mib)
            .clamp(1, MAX_ATTACHMENT_SIZE_CONFIG_MIB);
        self.media.attachment_retention_days = self
            .media
            .attachment_retention_days
            .min(MAX_ATTACHMENT_RETENTION_DAYS);

        self.updates.check_interval_hours = self
            .updates
            .check_interval_hours
            .clamp(1, MAX_UPDATE_CHECK_INTERVAL_HOURS);

        let name: String = self.branding.name.trim().chars().take(100).collect();
        self.branding.name = if name.is_empty() {
            "Rigel".to_string()
        } else {
            name
        };

        self.branding.color = self
            .branding
            .color
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_lowercase().chars().take(16).collect());

        let cc = self.branding.country_code.trim().to_ascii_uppercase();
        self.branding.country_code = if cc.len() == 2 && cc.chars().all(|c| c.is_ascii_alphabetic())
        {
            cc
        } else {
            "US".to_string()
        };

        for (field, max_len) in [
            (&mut self.branding.description, 300usize),
            (&mut self.branding.image, 2048usize),
            (&mut self.branding.contact_email, 255usize),
            (&mut self.branding.owner_id, 20usize),
            (&mut self.branding.website_url, 2048usize),
            (&mut self.branding.terms_url, 2048usize),
            (&mut self.branding.privacy_url, 2048usize),
            (&mut self.branding.guidelines_url, 2048usize),
            (&mut self.branding.webapp_url, 2048usize),
        ] {
            *field = field
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.chars().take(max_len).collect());
        }
    }

    pub fn to_kv_pairs(&self) -> Vec<(&'static str, Option<String>)> {
        vec![
            (
                "auth.login_mode",
                Some(self.auth.login_mode.as_str().to_string()),
            ),
            (
                "auth.tag_style",
                Some(self.auth.tag_style.as_str().to_string()),
            ),
            (
                "auth.registration_mode",
                Some(self.auth.registration_mode.as_str().to_string()),
            ),
            (
                "discovery.enabled",
                Some(self.discovery.enabled.to_string()),
            ),
            (
                "discovery.min_member_count",
                Some(self.discovery.min_member_count.to_string()),
            ),
            (
                "discovery.auto_approve",
                Some(self.discovery.auto_approve.to_string()),
            ),
            (
                "community.guild_creation_policy",
                Some(self.community.guild_creation_policy.as_str().to_string()),
            ),
            (
                "community.premium_everyone",
                Some(self.community.premium_everyone.to_string()),
            ),
            (
                "media.uploads_enabled",
                Some(self.media.uploads_enabled.to_string()),
            ),
            (
                "media.max_storage_mib",
                Some(self.media.max_storage_mib.to_string()),
            ),
            (
                "media.min_free_disk_mib",
                Some(self.media.min_free_disk_mib.to_string()),
            ),
            (
                "media.attachment_max_size_mib",
                Some(self.media.attachment_max_size_mib.to_string()),
            ),
            (
                "media.attachment_premium_max_size_mib",
                Some(self.media.attachment_premium_max_size_mib.to_string()),
            ),
            (
                "media.attachment_retention_days",
                Some(self.media.attachment_retention_days.to_string()),
            ),
            ("gif.enabled", Some(self.gif.enabled.to_string())),
            ("branding.name", Some(self.branding.name.clone())),
            ("branding.description", self.branding.description.clone()),
            ("branding.image", self.branding.image.clone()),
            ("branding.color", self.branding.color.clone()),
            (
                "branding.country_code",
                Some(self.branding.country_code.clone()),
            ),
            (
                "branding.contact_email",
                self.branding.contact_email.clone(),
            ),
            ("branding.owner_id", self.branding.owner_id.clone()),
            ("branding.website_url", self.branding.website_url.clone()),
            ("branding.terms_url", self.branding.terms_url.clone()),
            ("branding.privacy_url", self.branding.privacy_url.clone()),
            (
                "branding.guidelines_url",
                self.branding.guidelines_url.clone(),
            ),
            ("branding.webapp_url", self.branding.webapp_url.clone()),
            (
                "updates.include_prerelease",
                Some(self.updates.include_prerelease.to_string()),
            ),
            (
                "updates.auto_check",
                Some(self.updates.auto_check.to_string()),
            ),
            (
                "updates.auto_update",
                Some(self.updates.auto_update.to_string()),
            ),
            (
                "updates.check_interval_hours",
                Some(self.updates.check_interval_hours.to_string()),
            ),
        ]
    }

    pub fn from_kv_pairs<'a>(pairs: impl IntoIterator<Item = (&'a str, Option<&'a str>)>) -> Self {
        let mut s = Self::default();
        for (key, val_opt) in pairs {
            let val = val_opt.map(str::trim).filter(|v| !v.is_empty());
            match key {
                "auth.login_mode" => {
                    if let Some(v) = val {
                        s.auth.login_mode = LoginMode::parse(v);
                    }
                }
                "auth.tag_style" => {
                    if let Some(v) = val {
                        s.auth.tag_style = TagStyle::parse(v);
                    }
                }
                "auth.registration_mode" => {
                    if let Some(v) = val {
                        s.auth.registration_mode = RegistrationMode::parse(v);
                    }
                }
                "discovery.enabled" => {
                    if let Some(b) = val.and_then(parse_bool_str) {
                        s.discovery.enabled = b;
                    }
                }
                "discovery.min_member_count" => {
                    if let Some(n) = val.and_then(|v| v.parse::<u64>().ok()) {
                        s.discovery.min_member_count = n;
                    }
                }
                "discovery.auto_approve" => {
                    if let Some(b) = val.and_then(parse_bool_str) {
                        s.discovery.auto_approve = b;
                    }
                }
                "community.guild_creation_policy" => {
                    if let Some(v) = val {
                        s.community.guild_creation_policy = GuildCreationPolicy::parse(v);
                    }
                }
                "community.premium_everyone" => {
                    if let Some(b) = val.and_then(parse_bool_str) {
                        s.community.premium_everyone = b;
                    }
                }
                "media.uploads_enabled" => {
                    if let Some(b) = val.and_then(parse_bool_str) {
                        s.media.uploads_enabled = b;
                    }
                }
                "media.max_storage_mib" => {
                    if let Some(n) = val.and_then(|v| v.parse::<u64>().ok()) {
                        s.media.max_storage_mib = n;
                    }
                }
                "media.min_free_disk_mib" => {
                    if let Some(n) = val.and_then(|v| v.parse::<u64>().ok()) {
                        s.media.min_free_disk_mib = n;
                    }
                }
                "media.attachment_max_size_mib" => {
                    if let Some(n) = val.and_then(|v| v.parse::<u64>().ok()) {
                        s.media.attachment_max_size_mib = n;
                    }
                }
                "media.attachment_premium_max_size_mib" => {
                    if let Some(n) = val.and_then(|v| v.parse::<u64>().ok()) {
                        s.media.attachment_premium_max_size_mib = n;
                    }
                }
                "media.attachment_retention_days" => {
                    if let Some(n) = val.and_then(|v| v.parse::<u64>().ok()) {
                        s.media.attachment_retention_days = n;
                    }
                }
                "gif.enabled" => {
                    if let Some(b) = val.and_then(parse_bool_str) {
                        s.gif.enabled = b;
                    }
                }
                "branding.name" => {
                    if let Some(v) = val {
                        s.branding.name = v.to_string();
                    }
                }
                "branding.description" => s.branding.description = val.map(str::to_string),
                "branding.image" => s.branding.image = val.map(str::to_string),
                "branding.color" => s.branding.color = val.map(str::to_string),
                "branding.country_code" => {
                    if let Some(v) = val {
                        s.branding.country_code = v.to_string();
                    }
                }
                "branding.contact_email" => s.branding.contact_email = val.map(str::to_string),
                "branding.owner_id" => s.branding.owner_id = val.map(str::to_string),
                "branding.website_url" => s.branding.website_url = val.map(str::to_string),
                "branding.terms_url" => s.branding.terms_url = val.map(str::to_string),
                "branding.privacy_url" => s.branding.privacy_url = val.map(str::to_string),
                "branding.guidelines_url" => s.branding.guidelines_url = val.map(str::to_string),
                "branding.webapp_url" => s.branding.webapp_url = val.map(str::to_string),
                "updates.include_prerelease" => {
                    if let Some(b) = val.and_then(parse_bool_str) {
                        s.updates.include_prerelease = b;
                    }
                }
                "updates.auto_check" => {
                    if let Some(b) = val.and_then(parse_bool_str) {
                        s.updates.auto_check = b;
                    }
                }
                "updates.auto_update" => {
                    if let Some(b) = val.and_then(parse_bool_str) {
                        s.updates.auto_update = b;
                    }
                }
                "updates.check_interval_hours" => {
                    if let Some(n) = val.and_then(|v| v.parse::<u64>().ok()) {
                        s.updates.check_interval_hours = n;
                    }
                }
                _ => {}
            }
        }
        s.sanitize();
        s
    }
}

fn parse_bool_str(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => Some(true),
        "false" | "0" | "no" => Some(false),
        _ => None,
    }
}

struct CachedSettings {
    version: u64,
    value: Arc<RuntimeSettings>,
}

#[derive(Clone)]
pub struct SettingsStore {
    inner: Arc<RwLock<CachedSettings>>,
}

impl SettingsStore {
    pub fn new(mut initial: RuntimeSettings) -> Self {
        initial.sanitize();
        Self::with_version(1, initial)
    }

    pub fn with_version(version: u64, mut initial: RuntimeSettings) -> Self {
        initial.sanitize();
        Self {
            inner: Arc::new(RwLock::new(CachedSettings {
                version,
                value: Arc::new(initial),
            })),
        }
    }

    pub fn get(&self) -> Arc<RuntimeSettings> {
        self.inner
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .value
            .clone()
    }

    pub fn version(&self) -> u64 {
        self.inner.read().unwrap_or_else(|e| e.into_inner()).version
    }

    pub fn replace(&self, version: u64, mut next: RuntimeSettings) {
        next.sanitize();
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        guard.version = version;
        guard.value = Arc::new(next);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_settings_defaults_and_sanitize_work() {
        let mut s = RuntimeSettings::default();
        assert!(s.discovery.enabled);
        assert_eq!(s.discovery.min_member_count, 1);
        assert!(s.discovery.auto_approve);
        assert_eq!(s.auth.login_mode, LoginMode::Username);
        assert_eq!(s.auth.tag_style, TagStyle::None);
        assert_eq!(s.auth.registration_mode, RegistrationMode::Open);
        assert_eq!(
            s.community.guild_creation_policy,
            GuildCreationPolicy::Staff
        );
        assert!(!s.community.premium_everyone);
        assert!(s.media.uploads_enabled);
        assert!(s.gif.enabled);

        s.branding.name = "   ".to_string();
        s.branding.country_code = "invalid".to_string();
        s.branding.color = Some("  #AABBCC  ".to_string());
        s.branding.description = Some("   ".to_string());
        s.sanitize();

        assert_eq!(s.branding.name, "Rigel");
        assert_eq!(s.branding.country_code, "US");
        assert_eq!(s.branding.color.as_deref(), Some("#aabbcc"));
        assert_eq!(s.branding.description, None);
    }

    #[test]
    fn kv_pairs_roundtrip_preserves_all_fields() {
        let mut orig = RuntimeSettings::default();
        orig.auth.login_mode = LoginMode::Email;
        orig.auth.tag_style = TagStyle::Random;
        orig.auth.registration_mode = RegistrationMode::Closed;
        orig.discovery.enabled = false;
        orig.discovery.min_member_count = 42;
        orig.discovery.auto_approve = false;
        orig.community.guild_creation_policy = GuildCreationPolicy::Everyone;
        orig.community.premium_everyone = true;
        orig.media.uploads_enabled = false;
        orig.media.max_storage_mib = 10_240;
        orig.media.min_free_disk_mib = 1_024;
        orig.media.attachment_max_size_mib = 50;
        orig.media.attachment_premium_max_size_mib = 250;
        orig.media.attachment_retention_days = 90;
        orig.gif.enabled = false;
        orig.branding.name = "Test Instance".to_string();
        orig.branding.description = Some("Hello".to_string());
        orig.branding.color = Some("#112233".to_string());
        orig.updates.include_prerelease = true;
        orig.updates.auto_check = true;
        orig.updates.auto_update = true;
        orig.updates.check_interval_hours = 12;

        let pairs = orig.to_kv_pairs();
        let rebuilt = RuntimeSettings::from_kv_pairs(pairs.iter().map(|(k, v)| (*k, v.as_deref())));
        assert_eq!(rebuilt, orig);
    }
}
