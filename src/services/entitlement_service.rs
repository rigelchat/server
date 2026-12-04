use std::collections::BTreeSet;

use chrono::DateTime;
use sqlx::{FromRow, MySqlPool};

use crate::constants::flags::{PremiumFlags, UserFlags, UserPremiumType};
use crate::constants::guild::{
    FEATURE_ANIMATED_BANNER, FEATURE_ANIMATED_ICON, FEATURE_AUDIO_BITRATE_128_KBPS,
    FEATURE_AUDIO_BITRATE_256_KBPS, FEATURE_AUDIO_BITRATE_384_KBPS, FEATURE_BANNER,
    FEATURE_INVITE_SPLASH, FEATURE_MORE_EMOJI, FEATURE_UNLIMITED_EMOJI, FEATURE_UNLIMITED_STICKERS,
};
use crate::constants::limits::{
    MAX_ATTACHMENT_SIZE_BYTES, MAX_ATTACHMENT_SIZE_PREMIUM_BYTES, MAX_GUILD_EMOJIS,
    MAX_GUILD_EMOJIS_ANIMATED, MAX_GUILD_EMOJIS_ANIMATED_MORE, MAX_GUILD_EMOJIS_STATIC,
    MAX_GUILD_EMOJIS_STATIC_MORE, MAX_GUILD_EXPRESSION_SLOTS_UNLIMITED, MAX_GUILD_STICKERS,
    MAX_GUILDS_PER_USER, MAX_GUILDS_PREMIUM, MAX_HIDDEN_PROFILE_BADGES, MAX_MESSAGE_LENGTH,
    MAX_MESSAGE_LENGTH_PREMIUM, MAX_VOICE_BITRATE_STANDARD,
};
use crate::error::{AppError, ValidationCode};
use crate::models::rest::users::{OwnProfileBadge, ProfileBadge};
use crate::services::media_service::strip_animation_prefix;
use crate::settings::{RuntimeSettings, TagStyle};

pub const TRAIT_PREMIUM: &str = "premium";
pub const BADGE_KEY_STAFF: &str = "staff";
pub const BADGE_KEY_PREMIUM: &str = "premium";
pub const BADGE_ASSET_STAFF: &str = "staff";
pub const BADGE_ASSET_PREMIUM: &str = "premium";
pub const DEFAULT_PREMIUM_PRODUCT_NAME: &str = "Neutronium";

const KNOWN_BADGE_KEYS: &[&str] = &[
    "staff",
    "partner",
    "bug_hunter",
    "operator_pass",
    "visionary",
    "visionary_number",
    "plutonium",
    "premium",
];

const BITRATE_128_KBPS: u32 = 128_000;
const BITRATE_256_KBPS: u32 = 256_000;
const BITRATE_384_KBPS: u32 = 384_000;

/// Effective user entitlements resolved from instance settings and account flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UserEntitlement {
    pub is_premium: bool,
    pub is_bot: bool,
    pub animated_avatar: bool,
    pub animated_banner: bool,
    pub per_guild_profiles: bool,
    pub custom_discriminator: bool,
    pub max_message_length: usize,
    pub max_guilds: i64,
    pub max_attachment_bytes: u64,
}

impl UserEntitlement {
    /// Resolve entitlements following Fluxer's precedence:
    /// `community.premium_everyone || is_bot || (!PERKS_DISABLED && ENABLED_OVERRIDE)`.
    pub fn resolve(settings: &RuntimeSettings, is_bot: bool, premium_flags: u32) -> Self {
        let is_premium =
            has_user_premium(settings.community.premium_everyone, is_bot, premium_flags);
        let flags = PremiumFlags::from_bits_truncate(premium_flags);
        let has_tag_grant = is_premium
            || (!flags.contains(PremiumFlags::PERKS_DISABLED)
                && flags.contains(PremiumFlags::DISCRIMINATOR));
        Self {
            is_premium,
            is_bot,
            animated_avatar: is_premium,
            animated_banner: is_premium,
            per_guild_profiles: is_premium,
            custom_discriminator: settings.auth.tag_style == TagStyle::Random && has_tag_grant,
            max_message_length: if is_premium {
                MAX_MESSAGE_LENGTH_PREMIUM
            } else {
                MAX_MESSAGE_LENGTH
            },
            max_guilds: if is_premium {
                MAX_GUILDS_PREMIUM
            } else {
                MAX_GUILDS_PER_USER
            },
            max_attachment_bytes: if is_premium {
                MAX_ATTACHMENT_SIZE_PREMIUM_BYTES
            } else {
                MAX_ATTACHMENT_SIZE_BYTES
            },
        }
    }

    pub fn traits(&self) -> Vec<String> {
        if self.is_premium {
            vec![TRAIT_PREMIUM.to_string()]
        } else {
            Vec::new()
        }
    }

    pub fn effective_premium_type(&self) -> UserPremiumType {
        if self.is_premium && !self.is_bot {
            UserPremiumType::Lifetime
        } else {
            UserPremiumType::None
        }
    }

    /// Strip the `a_` animation prefix on avatars when animated avatars are not unlocked.
    pub fn visible_avatar(&self, avatar: Option<&str>) -> Option<String> {
        let hash = avatar?;
        if self.animated_avatar {
            Some(hash.to_string())
        } else {
            Some(strip_animation_prefix(hash).to_string())
        }
    }

    /// Suppress user profile banners when banners are not unlocked.
    pub fn visible_banner(
        &self,
        banner: Option<&str>,
        banner_color: Option<u32>,
    ) -> (Option<String>, Option<u32>) {
        if self.animated_banner {
            (banner.map(str::to_string), banner_color)
        } else {
            (None, None)
        }
    }

    /// Suppress per-guild member avatar, banner, and accent color when per-guild profiles are not unlocked.
    pub fn visible_guild_profile(
        &self,
        avatar: Option<&str>,
        banner: Option<&str>,
        accent_color: Option<u32>,
    ) -> (Option<String>, Option<String>, Option<u32>) {
        if self.per_guild_profiles {
            (
                self.visible_avatar(avatar),
                banner.map(str::to_string),
                accent_color,
            )
        } else {
            (None, None, None)
        }
    }
}

/// Determine whether a user holds active premium perks.
pub fn has_user_premium(premium_everyone: bool, is_bot: bool, premium_flags: u32) -> bool {
    if premium_everyone || is_bot {
        return true;
    }
    let flags = PremiumFlags::from_bits_truncate(premium_flags);
    !flags.contains(PremiumFlags::PERKS_DISABLED) && flags.contains(PremiumFlags::ENABLED_OVERRIDE)
}

#[derive(FromRow)]
struct UserEntitlementRow {
    bot: bool,
    premium_flags: u32,
}

/// Fetch a user's resolved entitlements via a single primary-key lookup.
pub async fn fetch_user_entitlement(
    db: &MySqlPool,
    settings: &RuntimeSettings,
    user_id: &str,
) -> Result<Option<UserEntitlement>, AppError> {
    let row = sqlx::query_as::<_, UserEntitlementRow>(
        "SELECT bot, premium_flags FROM users WHERE id = ? LIMIT 1",
    )
    .bind(user_id)
    .fetch_optional(db)
    .await?;

    Ok(row.map(|r| UserEntitlement::resolve(settings, r.bot, r.premium_flags)))
}

/// Strip public user flags whose corresponding profile badge has been hidden.
pub fn visible_public_user_flags(public_flags: u32, hidden_badges: &[String]) -> u32 {
    let mut visible = UserFlags::from_bits_truncate(public_flags);
    if hidden_badges.iter().any(|k| k == BADGE_KEY_STAFF) {
        visible.remove(UserFlags::STAFF);
    }
    visible.bits()
}

fn is_valid_badge_key(raw: &str) -> bool {
    let trimmed = raw.trim();
    if KNOWN_BADGE_KEYS.contains(&trimmed) {
        return true;
    }
    if let Some(id) = trimmed.strip_prefix("custom:") {
        return !id.is_empty() && id.len() <= 20 && id.bytes().all(|b| b.is_ascii_digit());
    }
    false
}

/// Parse persisted `hidden_profile_badges` JSON column into a sorted deduplicated list.
pub fn parse_hidden_profile_badges(raw: Option<&str>) -> Vec<String> {
    let Some(text) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    let Ok(items) = serde_json::from_str::<Vec<String>>(text) else {
        return Vec::new();
    };
    let set: BTreeSet<String> = items
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| is_valid_badge_key(s))
        .take(MAX_HIDDEN_PROFILE_BADGES)
        .collect();
    set.into_iter().collect()
}

/// Validate and normalize caller-supplied `hidden_profile_badges` keys.
pub fn validate_and_normalize_hidden_badges(keys: &[String]) -> Result<Vec<String>, AppError> {
    if keys.len() > MAX_HIDDEN_PROFILE_BADGES {
        return Err(AppError::validation(
            "hidden_profile_badges",
            ValidationCode::InvalidFormat,
            format!(
                "hidden_profile_badges cannot contain more than {MAX_HIDDEN_PROFILE_BADGES} items."
            ),
        ));
    }
    let mut normalized = BTreeSet::new();
    for raw in keys {
        let trimmed = raw.trim();
        if !is_valid_badge_key(trimmed) {
            return Err(AppError::validation(
                "hidden_profile_badges",
                ValidationCode::InvalidFormat,
                format!("Unknown profile badge key '{trimmed}'."),
            ));
        }
        normalized.insert(trimmed.to_string());
    }
    Ok(normalized.into_iter().collect())
}

/// Serialize normalized hidden badge keys to DB JSON, returning `None` when empty.
pub fn serialize_hidden_profile_badges(keys: &[String]) -> Option<String> {
    if keys.is_empty() {
        None
    } else {
        serde_json::to_string(keys).ok()
    }
}

/// Apply legacy `premium_badge_hidden` toggle onto an existing hidden-badges list.
pub fn apply_legacy_premium_badge_hidden(current: &[String], hide: bool) -> Vec<String> {
    let mut set: BTreeSet<String> = current.iter().cloned().collect();
    if hide {
        set.insert(BADGE_KEY_PREMIUM.to_string());
    } else {
        set.remove(BADGE_KEY_PREMIUM);
    }
    set.into_iter().collect()
}

/// Toggle `BADGE_MASKED` and `BADGE_TIMESTAMP_HIDDEN` bits from request overrides.
pub fn apply_badge_flag_settings(
    current_flags: u32,
    masked: Option<bool>,
    timestamp_hidden: Option<bool>,
) -> u32 {
    let mut flags = PremiumFlags::from_bits_truncate(current_flags);
    if let Some(m) = masked {
        flags.set(PremiumFlags::BADGE_MASKED, m);
    }
    if let Some(t) = timestamp_hidden {
        flags.set(PremiumFlags::BADGE_TIMESTAMP_HIDDEN, t);
    }
    flags.bits()
}

fn format_since_date(millis: u64) -> Option<String> {
    let clamped = i64::try_from(millis).ok()?;
    let dt = DateTime::from_timestamp_millis(clamped)?;
    Some(dt.format("%B %-d, %Y").to_string())
}

fn format_premium_badge_label(
    brand: &str,
    masked: bool,
    timestamp_hidden: bool,
    premium_since: Option<u64>,
) -> String {
    let premium_name = format!("{brand} {DEFAULT_PREMIUM_PRODUCT_NAME}");
    if !masked {
        return format!("Lifetime {premium_name}");
    }
    if !timestamp_hidden
        && let Some(since_ms) = premium_since
        && let Some(date_str) = format_since_date(since_ms)
    {
        return format!("{premium_name} subscriber since {date_str}");
    }
    format!("{premium_name} subscriber")
}

/// Inputs required to build visible profile badges and owner preview badges.
pub struct BadgeBuildInput<'a> {
    pub brand_name: &'a str,
    pub public_flags: u32,
    pub premium_flags: u32,
    pub premium_since: Option<u64>,
    pub bot: bool,
    pub hidden_badges: &'a [String],
    pub restrict_public: bool,
    pub premium_everyone: bool,
}

/// Build held badges, separating the public profile list from the owner's preview list.
pub fn build_profile_badges(
    input: &BadgeBuildInput<'_>,
) -> (Vec<ProfileBadge>, Vec<OwnProfileBadge>) {
    let flags = UserFlags::from_bits_truncate(input.public_flags);
    let pflags = PremiumFlags::from_bits_truncate(input.premium_flags);
    let is_premium =
        !input.bot && has_user_premium(input.premium_everyone, input.bot, input.premium_flags);

    let mut held: Vec<ProfileBadge> = Vec::with_capacity(2);
    if flags.contains(UserFlags::STAFF) {
        held.push(ProfileBadge {
            key: BADGE_KEY_STAFF.to_string(),
            kind: BADGE_KEY_STAFF.to_string(),
            label: format!("{} Staff", input.brand_name),
            asset: Some(BADGE_ASSET_STAFF.to_string()),
            asset_url: None,
            small_asset: None,
            aspect_ratio: None,
            caption: None,
            href: None,
        });
    }
    if is_premium {
        let masked = pflags.contains(PremiumFlags::BADGE_MASKED);
        let ts_hidden = pflags.contains(PremiumFlags::BADGE_TIMESTAMP_HIDDEN);
        held.push(ProfileBadge {
            key: BADGE_KEY_PREMIUM.to_string(),
            kind: BADGE_KEY_PREMIUM.to_string(),
            label: format_premium_badge_label(
                input.brand_name,
                masked,
                ts_hidden,
                input.premium_since,
            ),
            asset: Some(BADGE_ASSET_PREMIUM.to_string()),
            asset_url: None,
            small_asset: None,
            aspect_ratio: None,
            caption: None,
            href: None,
        });
    }

    let own_badges: Vec<OwnProfileBadge> = held
        .iter()
        .map(|badge| OwnProfileBadge {
            badge: badge.clone(),
            hidden: input.hidden_badges.iter().any(|k| k == &badge.key),
        })
        .collect();

    let public_badges = if input.restrict_public {
        Vec::new()
    } else {
        held.into_iter()
            .filter(|badge| !input.hidden_badges.iter().any(|k| k == &badge.key))
            .collect()
    };

    (public_badges, own_badges)
}

/// Resolve the maximum allowed voice channel bitrate for a guild's feature set.
pub fn max_voice_bitrate_for_features(features: &[String]) -> u32 {
    if features.iter().any(|f| f == FEATURE_AUDIO_BITRATE_384_KBPS) {
        BITRATE_384_KBPS
    } else if features.iter().any(|f| f == FEATURE_AUDIO_BITRATE_256_KBPS) {
        BITRATE_256_KBPS
    } else if features.iter().any(|f| f == FEATURE_AUDIO_BITRATE_128_KBPS) {
        BITRATE_128_KBPS
    } else {
        MAX_VOICE_BITRATE_STANDARD
    }
}

/// Resolve `(max_total, max_static, max_animated)` guild emoji limits for a feature set.
pub fn guild_emoji_limits_for_features(features: &[String]) -> (i64, i64, i64) {
    if features.iter().any(|f| f == FEATURE_UNLIMITED_EMOJI) {
        return (
            MAX_GUILD_EXPRESSION_SLOTS_UNLIMITED,
            MAX_GUILD_EXPRESSION_SLOTS_UNLIMITED,
            MAX_GUILD_EXPRESSION_SLOTS_UNLIMITED,
        );
    }
    if features.iter().any(|f| f == FEATURE_MORE_EMOJI) {
        let more_total = MAX_GUILD_EMOJIS_STATIC_MORE + MAX_GUILD_EMOJIS_ANIMATED_MORE;
        return (
            more_total,
            MAX_GUILD_EMOJIS_STATIC_MORE,
            MAX_GUILD_EMOJIS_ANIMATED_MORE,
        );
    }
    (
        MAX_GUILD_EMOJIS,
        MAX_GUILD_EMOJIS_STATIC,
        MAX_GUILD_EMOJIS_ANIMATED,
    )
}

/// Resolve the maximum guild sticker slots for a feature set.
pub fn guild_sticker_limit_for_features(features: &[String]) -> i64 {
    if features.iter().any(|f| f == FEATURE_UNLIMITED_STICKERS) {
        MAX_GUILD_EXPRESSION_SLOTS_UNLIMITED
    } else {
        MAX_GUILD_STICKERS
    }
}

/// Strip animated `a_` prefix from guild icon hashes when `ANIMATED_ICON` is absent.
pub fn visible_guild_icon(icon: Option<&str>, features: &[String]) -> Option<String> {
    let hash = icon?;
    if features.iter().any(|f| f == FEATURE_ANIMATED_ICON) {
        Some(hash.to_string())
    } else {
        Some(strip_animation_prefix(hash).to_string())
    }
}

fn visible_guild_sized_asset(
    hash: Option<&str>,
    width: Option<u32>,
    height: Option<u32>,
    required_feature: &str,
    features: &[String],
) -> (Option<String>, Option<u32>, Option<u32>) {
    let Some(hash) = hash else {
        return (None, None, None);
    };
    if !features.iter().any(|f| f == required_feature) {
        return (None, None, None);
    }
    let visible_hash = if features.iter().any(|f| f == FEATURE_ANIMATED_BANNER) {
        hash.to_string()
    } else {
        strip_animation_prefix(hash).to_string()
    };
    (Some(visible_hash), width, height)
}

/// Suppress or strip animated guild banners when `BANNER` / `ANIMATED_BANNER` are absent.
pub fn visible_guild_banner(
    banner: Option<&str>,
    banner_width: Option<u32>,
    banner_height: Option<u32>,
    features: &[String],
) -> (Option<String>, Option<u32>, Option<u32>) {
    visible_guild_sized_asset(
        banner,
        banner_width,
        banner_height,
        FEATURE_BANNER,
        features,
    )
}

/// Suppress or strip animated guild splashes when `INVITE_SPLASH` / `ANIMATED_BANNER` are absent.
pub fn visible_guild_splash(
    splash: Option<&str>,
    splash_width: Option<u32>,
    splash_height: Option<u32>,
    features: &[String],
) -> (Option<String>, Option<u32>, Option<u32>) {
    visible_guild_sized_asset(
        splash,
        splash_width,
        splash_height,
        FEATURE_INVITE_SPLASH,
        features,
    )
}

/// Suppress or strip animated guild embed splashes when `INVITE_SPLASH` / `ANIMATED_BANNER` are absent.
pub fn visible_guild_embed_splash(
    embed_splash: Option<&str>,
    embed_splash_width: Option<u32>,
    embed_splash_height: Option<u32>,
    features: &[String],
) -> (Option<String>, Option<u32>, Option<u32>) {
    visible_guild_sized_asset(
        embed_splash,
        embed_splash_width,
        embed_splash_height,
        FEATURE_INVITE_SPLASH,
        features,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::constants::guild::effective_guild_features;

    #[test]
    fn resolves_entitlements_across_global_targeted_bot_and_disabled() {
        let mut settings = RuntimeSettings::default();
        assert!(!settings.community.premium_everyone);

        let standard = UserEntitlement::resolve(&settings, false, 0);
        assert!(!standard.is_premium);
        assert_eq!(standard.max_message_length, MAX_MESSAGE_LENGTH);
        assert_eq!(standard.max_guilds, MAX_GUILDS_PER_USER);
        assert_eq!(standard.effective_premium_type(), UserPremiumType::None);
        assert!(standard.traits().is_empty());

        let targeted =
            UserEntitlement::resolve(&settings, false, PremiumFlags::ENABLED_OVERRIDE.bits());
        assert!(targeted.is_premium);
        assert!(targeted.animated_avatar);
        assert!(targeted.animated_banner);
        assert_eq!(targeted.max_message_length, MAX_MESSAGE_LENGTH_PREMIUM);
        assert_eq!(targeted.max_guilds, MAX_GUILDS_PREMIUM);
        assert_eq!(targeted.effective_premium_type(), UserPremiumType::Lifetime);
        assert_eq!(targeted.traits(), vec!["premium"]);

        let blocked = UserEntitlement::resolve(
            &settings,
            false,
            (PremiumFlags::ENABLED_OVERRIDE | PremiumFlags::PERKS_DISABLED).bits(),
        );
        assert!(!blocked.is_premium);

        let bot = UserEntitlement::resolve(&settings, true, 0);
        assert!(bot.is_premium);
        assert_eq!(bot.effective_premium_type(), UserPremiumType::None);

        settings.community.premium_everyone = true;
        let global = UserEntitlement::resolve(&settings, false, 0);
        assert!(global.is_premium);
        assert_eq!(global.effective_premium_type(), UserPremiumType::Lifetime);
        assert!(!global.custom_discriminator);

        settings.auth.tag_style = TagStyle::Random;
        assert!(UserEntitlement::resolve(&settings, false, 0).custom_discriminator);

        settings.community.premium_everyone = false;
        assert!(
            UserEntitlement::resolve(&settings, false, PremiumFlags::DISCRIMINATOR.bits())
                .custom_discriminator
        );
        assert!(!UserEntitlement::resolve(&settings, false, 0).custom_discriminator);
    }

    #[test]
    fn strips_unentitled_animated_avatar_and_banner() {
        let settings = RuntimeSettings::default();
        let unentitled = UserEntitlement::resolve(&settings, false, 0);
        assert_eq!(
            unentitled.visible_avatar(Some("a_abc123")).as_deref(),
            Some("abc123")
        );
        assert_eq!(
            unentitled.visible_banner(Some("bannerhash"), Some(0x112233)),
            (None, None)
        );

        let entitled =
            UserEntitlement::resolve(&settings, false, PremiumFlags::ENABLED_OVERRIDE.bits());
        assert_eq!(
            entitled.visible_avatar(Some("a_abc123")).as_deref(),
            Some("a_abc123")
        );
        assert_eq!(
            entitled.visible_banner(Some("bannerhash"), Some(0x112233)),
            (Some("bannerhash".to_string()), Some(0x112233))
        );
    }

    #[test]
    fn builds_and_masks_profile_badges_cleanly() {
        let hidden = vec!["staff".to_string()];
        let (public, own) = build_profile_badges(&BadgeBuildInput {
            brand_name: "Rigel",
            public_flags: UserFlags::STAFF.bits(),
            premium_flags: (PremiumFlags::ENABLED_OVERRIDE | PremiumFlags::BADGE_MASKED).bits(),
            premium_since: Some(1_735_689_600_000), // 2025-01-01 UTC
            bot: false,
            hidden_badges: &hidden,
            restrict_public: false,
            premium_everyone: false,
        });

        assert_eq!(own.len(), 2);
        assert!(own[0].hidden);
        assert!(!own[1].hidden);

        assert_eq!(public.len(), 1);
        assert_eq!(public[0].key, "premium");
        assert_eq!(public[0].asset.as_deref(), Some(BADGE_ASSET_PREMIUM));
        assert_eq!(
            public[0].label,
            "Rigel Neutronium subscriber since January 1, 2025"
        );

        let (restricted_public, _) = build_profile_badges(&BadgeBuildInput {
            brand_name: "Rigel",
            public_flags: UserFlags::STAFF.bits(),
            premium_flags: PremiumFlags::ENABLED_OVERRIDE.bits(),
            premium_since: None,
            bot: false,
            hidden_badges: &[],
            restrict_public: true,
            premium_everyone: false,
        });
        assert!(restricted_public.is_empty());
    }

    #[test]
    fn resolves_guild_bitrate_and_emoji_limits_from_features() {
        let base = effective_guild_features(false, 0, false);
        assert_eq!(
            max_voice_bitrate_for_features(&base),
            MAX_VOICE_BITRATE_STANDARD
        );
        assert_eq!(
            guild_emoji_limits_for_features(&base),
            (
                MAX_GUILD_EMOJIS,
                MAX_GUILD_EMOJIS_STATIC,
                MAX_GUILD_EMOJIS_ANIMATED
            )
        );

        let global = effective_guild_features(false, 0, true);
        assert_eq!(max_voice_bitrate_for_features(&global), BITRATE_384_KBPS);
        assert_eq!(
            guild_emoji_limits_for_features(&global),
            (
                MAX_GUILD_EXPRESSION_SLOTS_UNLIMITED,
                MAX_GUILD_EXPRESSION_SLOTS_UNLIMITED,
                MAX_GUILD_EXPRESSION_SLOTS_UNLIMITED
            )
        );
        assert_eq!(guild_sticker_limit_for_features(&base), MAX_GUILD_STICKERS);
        assert_eq!(
            guild_sticker_limit_for_features(&global),
            MAX_GUILD_EXPRESSION_SLOTS_UNLIMITED
        );
    }

    #[test]
    fn resolves_member_profile_and_guild_splash_visibility() {
        let settings = RuntimeSettings::default();
        let free = UserEntitlement::resolve(&settings, false, 0);
        assert!(!free.per_guild_profiles);
        assert_eq!(
            free.visible_guild_profile(Some("a_123"), Some("456"), Some(0x112233)),
            (None, None, None)
        );

        let premium =
            UserEntitlement::resolve(&settings, false, PremiumFlags::ENABLED_OVERRIDE.bits());
        assert!(premium.per_guild_profiles);
        assert_eq!(
            premium.visible_guild_profile(Some("a_123"), Some("456"), Some(0x112233)),
            (
                Some("a_123".to_string()),
                Some("456".to_string()),
                Some(0x112233)
            )
        );

        let no_features: Vec<String> = Vec::new();
        assert_eq!(
            visible_guild_splash(Some("splash01"), Some(1280), Some(720), &no_features),
            (None, None, None)
        );
        assert_eq!(
            visible_guild_embed_splash(Some("embed01"), Some(1280), Some(720), &no_features),
            (None, None, None)
        );

        let with_splash = vec![
            FEATURE_INVITE_SPLASH.to_string(),
            FEATURE_BANNER.to_string(),
        ];
        assert_eq!(
            visible_guild_splash(Some("splash01"), Some(1280), Some(720), &with_splash),
            (Some("splash01".to_string()), Some(1280), Some(720))
        );
        assert_eq!(
            visible_guild_embed_splash(Some("embed01"), Some(1280), Some(720), &with_splash),
            (Some("embed01".to_string()), Some(1280), Some(720))
        );
    }
}
