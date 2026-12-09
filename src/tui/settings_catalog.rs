use crate::settings::RuntimeSettings;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingCategory {
    Auth,
    Discovery,
    Community,
    Media,
    Branding,
    Updates,
}

impl SettingCategory {
    pub const ALL: [Self; 6] = [
        Self::Auth,
        Self::Discovery,
        Self::Community,
        Self::Media,
        Self::Branding,
        Self::Updates,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Auth => "Authentication",
            Self::Discovery => "Discovery",
            Self::Community => "Community",
            Self::Media => "Media",
            Self::Branding => "Branding & Legal",
            Self::Updates => "Updates",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingKind {
    Bool,
    Enum(&'static [&'static str]),
    U64,
    Text { nullable: bool },
}

#[derive(Debug, Clone, Copy)]
pub struct SettingSpec {
    pub key: &'static str,
    pub category: SettingCategory,
    pub label: &'static str,
    pub description: &'static str,
    pub kind: SettingKind,
}

pub const SETTINGS_CATALOG: &[SettingSpec] = &[
    SettingSpec {
        key: "auth.login_mode",
        category: SettingCategory::Auth,
        label: "Login Mode",
        description: "How users sign in: 'username' (email-less) or 'email'. Avoid changing after accounts exist.",
        kind: SettingKind::Enum(&["username", "email"]),
    },
    SettingSpec {
        key: "auth.tag_style",
        category: SettingCategory::Auth,
        label: "Tag Style",
        description: "Username discriminator style: 'none' (0000) or 'random' (4-digit tag).",
        kind: SettingKind::Enum(&["none", "random"]),
    },
    SettingSpec {
        key: "auth.registration_mode",
        category: SettingCategory::Auth,
        label: "Registration Mode",
        description: "Whether new users can register: 'open' or 'closed'.",
        kind: SettingKind::Enum(&["open", "closed"]),
    },
    SettingSpec {
        key: "discovery.enabled",
        category: SettingCategory::Discovery,
        label: "Discovery Enabled",
        description: "Enable or disable the Explore public guild directory instance-wide.",
        kind: SettingKind::Bool,
    },
    SettingSpec {
        key: "discovery.min_member_count",
        category: SettingCategory::Discovery,
        label: "Min Member Count",
        description: "Minimum number of members a guild needs to apply for discovery (0 - 1,000,000).",
        kind: SettingKind::U64,
    },
    SettingSpec {
        key: "discovery.auto_approve",
        category: SettingCategory::Discovery,
        label: "Auto-Approve Listings",
        description: "Immediately approve discovery applications upon submission (false keeps them pending).",
        kind: SettingKind::Bool,
    },
    SettingSpec {
        key: "community.guild_creation_policy",
        category: SettingCategory::Community,
        label: "Guild Creation Policy",
        description: "Who can create communities: 'staff' (STAFF flag only) or 'everyone'.",
        kind: SettingKind::Enum(&["staff", "everyone"]),
    },
    SettingSpec {
        key: "community.premium_everyone",
        category: SettingCategory::Community,
        label: "Premium Perks For Everyone",
        description: "Grant all users and communities full premium perks globally (false allows targeted grants).",
        kind: SettingKind::Bool,
    },
    SettingSpec {
        key: "media.uploads_enabled",
        category: SettingCategory::Media,
        label: "Media Uploads",
        description: "Allow uploading avatars, banners, guild icons, stickers, custom emojis, and attachments.",
        kind: SettingKind::Bool,
    },
    SettingSpec {
        key: "media.max_storage_mib",
        category: SettingCategory::Media,
        label: "Max Media Storage (MiB)",
        description: "Global media_dir storage quota in MiB (0 = unlimited; blocks new uploads once reached).",
        kind: SettingKind::U64,
    },
    SettingSpec {
        key: "media.min_free_disk_mib",
        category: SettingCategory::Media,
        label: "Min Free Disk Reserve (MiB)",
        description: "Minimum free disk space in MiB required on media volume before blocking new uploads (0 = disabled).",
        kind: SettingKind::U64,
    },
    SettingSpec {
        key: "media.attachment_max_size_mib",
        category: SettingCategory::Media,
        label: "Attachment Max Size (MiB)",
        description: "Default per-file attachment upload limit in MiB for standard accounts (1 - 4096).",
        kind: SettingKind::U64,
    },
    SettingSpec {
        key: "media.attachment_premium_max_size_mib",
        category: SettingCategory::Media,
        label: "Premium Attachment Max (MiB)",
        description: "Per-file attachment upload limit in MiB for premium/bot accounts (>= default limit, max 4096).",
        kind: SettingKind::U64,
    },
    SettingSpec {
        key: "media.attachment_retention_days",
        category: SettingCategory::Media,
        label: "Attachment Retention (Days)",
        description: "Automatically purge message attachments older than N days (0 = keep forever, max 3650).",
        kind: SettingKind::U64,
    },
    SettingSpec {
        key: "gif.enabled",
        category: SettingCategory::Media,
        label: "GIF Picker & Klipy",
        description: "Enable Klipy GIF search, trending, and GIF embeds (requires KLIPY_API_KEY in .env).",
        kind: SettingKind::Bool,
    },
    SettingSpec {
        key: "branding.name",
        category: SettingCategory::Branding,
        label: "Instance Name",
        description: "Public display name returned in /.well-known/fluxer and /api/ping.",
        kind: SettingKind::Text { nullable: false },
    },
    SettingSpec {
        key: "branding.description",
        category: SettingCategory::Branding,
        label: "Description",
        description: "Short public instance description (max 300 chars; empty clears it).",
        kind: SettingKind::Text { nullable: true },
    },
    SettingSpec {
        key: "branding.image",
        category: SettingCategory::Branding,
        label: "Logo / Icon URL",
        description: "Public http(s) URL to the instance logo/icon (empty clears it).",
        kind: SettingKind::Text { nullable: true },
    },
    SettingSpec {
        key: "branding.color",
        category: SettingCategory::Branding,
        label: "Theme Color",
        description: "Brand hex color in #rrggbb format (empty clears it).",
        kind: SettingKind::Text { nullable: true },
    },
    SettingSpec {
        key: "branding.country_code",
        category: SettingCategory::Branding,
        label: "Country Code",
        description: "Two-letter ISO 3166-1 alpha-2 country code sent in Gateway READY (e.g. US, FR).",
        kind: SettingKind::Text { nullable: false },
    },
    SettingSpec {
        key: "branding.contact_email",
        category: SettingCategory::Branding,
        label: "Contact Email",
        description: "Public operator contact email returned by /api/ping (empty clears it).",
        kind: SettingKind::Text { nullable: true },
    },
    SettingSpec {
        key: "branding.owner_id",
        category: SettingCategory::Branding,
        label: "Owner User ID",
        description: "Snowflake ID of the instance operator returned by /api/ping (empty clears it).",
        kind: SettingKind::Text { nullable: true },
    },
    SettingSpec {
        key: "branding.website_url",
        category: SettingCategory::Branding,
        label: "Website URL",
        description: "Public website / marketing http(s) URL (empty clears it).",
        kind: SettingKind::Text { nullable: true },
    },
    SettingSpec {
        key: "branding.terms_url",
        category: SettingCategory::Branding,
        label: "Terms of Service URL",
        description: "Public http(s) URL to your Terms of Service (empty clears it).",
        kind: SettingKind::Text { nullable: true },
    },
    SettingSpec {
        key: "branding.privacy_url",
        category: SettingCategory::Branding,
        label: "Privacy Policy URL",
        description: "Public http(s) URL to your Privacy Policy (empty clears it).",
        kind: SettingKind::Text { nullable: true },
    },
    SettingSpec {
        key: "branding.guidelines_url",
        category: SettingCategory::Branding,
        label: "Guidelines URL",
        description: "Public http(s) URL to your Community Guidelines (empty clears it).",
        kind: SettingKind::Text { nullable: true },
    },
    SettingSpec {
        key: "branding.webapp_url",
        category: SettingCategory::Branding,
        label: "Web App URL",
        description: "Hosted web client http(s) URL (empty clears it).",
        kind: SettingKind::Text { nullable: true },
    },
    SettingSpec {
        key: "updates.include_prerelease",
        category: SettingCategory::Updates,
        label: "Include Pre-releases",
        description: "Include alpha/beta/rc GitHub pre-releases when checking for updates.",
        kind: SettingKind::Bool,
    },
    SettingSpec {
        key: "updates.auto_check",
        category: SettingCategory::Updates,
        label: "Auto-Check Updates",
        description: "Periodically check GitHub Releases for newer server versions in background.",
        kind: SettingKind::Bool,
    },
    SettingSpec {
        key: "updates.auto_update",
        category: SettingCategory::Updates,
        label: "Auto-Install Updates",
        description: "Automatically download, SHA-256 verify, install, and restart on new releases (Unix .tar.gz).",
        kind: SettingKind::Bool,
    },
    SettingSpec {
        key: "updates.check_interval_hours",
        category: SettingCategory::Updates,
        label: "Check Interval (Hours)",
        description: "Hours between background update checks (1 - 168).",
        kind: SettingKind::U64,
    },
];

pub fn specs_for_category(category: SettingCategory) -> Vec<&'static SettingSpec> {
    SETTINGS_CATALOG
        .iter()
        .filter(|spec| spec.category == category)
        .collect()
}

pub fn value_for_key(settings: &RuntimeSettings, key: &str) -> Option<String> {
    settings
        .to_kv_pairs()
        .into_iter()
        .find(|(k, _)| *k == key)
        .and_then(|(_, v)| v)
}

pub fn format_display_value(val: Option<&str>) -> String {
    match val.filter(|s| !s.is_empty()) {
        Some(v) => v.to_string(),
        None => "(unset)".to_string(),
    }
}

pub fn default_display_value(key: &str) -> String {
    let defaults = RuntimeSettings::default();
    let val = value_for_key(&defaults, key);
    format_display_value(val.as_deref())
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn settings_catalog_matches_runtime_settings_keys_exactly() {
        let catalog_keys: HashSet<&str> = SETTINGS_CATALOG.iter().map(|s| s.key).collect();
        assert_eq!(
            catalog_keys.len(),
            SETTINGS_CATALOG.len(),
            "Duplicate key in SETTINGS_CATALOG"
        );

        let runtime_keys: HashSet<&str> = RuntimeSettings::default()
            .to_kv_pairs()
            .into_iter()
            .map(|(k, _)| k)
            .collect();

        assert_eq!(catalog_keys, runtime_keys);
    }
}
