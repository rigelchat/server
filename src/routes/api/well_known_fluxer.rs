use std::collections::BTreeMap;

use axum::{Json, Router, extract::State, routing::get};

use crate::AppState;
use crate::constants::API_VERSION;
use crate::constants::guild::{
    FEATURE_MORE_EMOJI, FEATURE_UNLIMITED_EMOJI, FEATURE_UNLIMITED_STICKERS,
    FEATURE_VERY_LARGE_GUILD,
};
use crate::constants::limits::{
    AVATAR_MAX_BYTES, DEFAULT_ATTACHMENT_MAX_SIZE_MIB, DEFAULT_ATTACHMENT_PREMIUM_MAX_SIZE_MIB,
    EMOJI_MAX_BYTES, MAX_BIO_LENGTH, MAX_CHANNELS_PER_GUILD, MAX_GUILD_EMOJIS,
    MAX_GUILD_EMOJIS_ANIMATED, MAX_GUILD_EMOJIS_ANIMATED_MORE, MAX_GUILD_EMOJIS_STATIC,
    MAX_GUILD_EMOJIS_STATIC_MORE, MAX_GUILD_EXPRESSION_SLOTS_UNLIMITED,
    MAX_GUILD_MEMBERS_VERY_LARGE_GUILD, MAX_GUILD_STICKERS, MAX_GUILDS_PER_USER,
    MAX_GUILDS_PREMIUM, MAX_INVITES_PER_GUILD, MAX_MESSAGE_LENGTH, MAX_MESSAGE_LENGTH_PREMIUM,
    STICKER_MAX_BYTES,
};
use crate::models::rest::well_known::fluxer;
use crate::services::entitlement_service::{DEFAULT_PREMIUM_PRODUCT_NAME, TRAIT_PREMIUM};
use crate::settings::{
    GuildCreationPolicy, LoginMode, RegistrationMode, RuntimeMediaSettings, TagStyle,
};

pub fn router() -> Router<AppState> {
    Router::new().route("/", get(get_config))
}

async fn get_config(State(state): State<AppState>) -> Json<fluxer::InstanceResponse> {
    let cfg = &state.config;
    let settings = state.settings();

    let account_identity = match settings.auth.login_mode {
        LoginMode::Username => fluxer::AccountIdentity::Username,
        LoginMode::Email => fluxer::AccountIdentity::Email,
    };

    let tag_style = match settings.auth.tag_style {
        TagStyle::None => fluxer::TagStyle::None,
        TagStyle::Random => fluxer::TagStyle::Random,
    };

    let email_delivery_state = match settings.auth.login_mode {
        LoginMode::Username => fluxer::EmailDeliveryState::OffUsernameMode,
        LoginMode::Email => fluxer::EmailDeliveryState::OffDisabled,
    };

    let registration_mode = match settings.auth.registration_mode {
        RegistrationMode::Open => fluxer::RegistrationModes::Open,
        RegistrationMode::Closed => fluxer::RegistrationModes::Closed,
    };

    let limits = build_limits(
        settings.community.premium_everyone,
        settings.auth.tag_style,
        &settings.media,
    );

    Json(fluxer::InstanceResponse {
        codename: None,
        api_code_version: API_VERSION,
        endpoints: fluxer::Endpoints {
            api: format!("{}/api", cfg.public_http_url),
            api_client: format!("{}/api", cfg.public_http_url),
            api_public: format!("{}/api", cfg.public_http_url),
            api_transport: None,
            gateway: format!("{}/gateway", cfg.public_ws_url),
            media: format!("{}/media", cfg.public_http_url),
            upload_relay: None,
            static_cdn: format!("{}/static", cfg.public_http_url),
            marketing: settings.branding.website_url.clone().unwrap_or_default(),
            docs: None,
            admin: format!("{}/admin", cfg.public_http_url),
            invite: format!("{}/invite", cfg.public_http_url),
            gift: format!("{}/gifts", cfg.public_http_url),
            webapp: settings.branding.webapp_url.clone().unwrap_or_default(),
        },
        captcha: fluxer::Captcha {
            provider: fluxer::CaptchaProviders::None,
        },
        features: fluxer::Features {
            voice_enabled: false,
            stripe_enabled: false,
            premium_enabled: false,
            stripe_serviceable: false,
            self_hosted: true,
            presigned_attachment_uploads: false,
            proxy_attachments_through_api: Some(false),
            emails_enabled: false,
            phone_verification_enabled: false,
            discovery_enabled: Some(settings.discovery.enabled),
            desktop_modules_enabled: None,
            account_deletion_grace_period_hours: None,
            max_background_gateway_connections: None,
            account_identity,
            tag_style,
            identifier_first: Some(false),
            instant_accounts: Some(false),
            email_codes: Some(false),
            date_of_birth_step: Some(false),
            interaction_tier: Some(fluxer::InteractionTier::Legacy),
            guild_join_gate: Some("off".to_string()),
            email_delivery_state: Some(email_delivery_state),
            verification_basis: Some(fluxer::VerificationBasis::LocalCredential),
        },
        gif: fluxer::Gif {
            provider: fluxer::GifProviders::Klipy,
            display_name: "Klipy".to_string(),
            attribution_required: false,
        },
        sso: fluxer::Sso {
            enabled: false,
            enforced: false,
            username_from_provider: false,
            display_name: None,
            button_label: None,
            redirect_uri: String::new(),
            available: Some(false),
        },
        registration: fluxer::Registration {
            mode: registration_mode,
            admin_registration_urls_enabled: false,
        },
        community: fluxer::Community {
            single_community: false,
            single_community_guild_id: None,
            direct_messages_disabled: true,
            friends_disabled: Some(true),
            personal_notes_enabled: Some(false),
            guild_create_access: settings.community.guild_creation_policy
                == GuildCreationPolicy::Everyone,
        },
        services: fluxer::Services {
            gif_enabled: settings.gif.enabled && cfg.klipy_api_key.is_some(),
            youtube_enabled: false,
            bluesky_enabled: false,
            connection_providers: vec![],
        },
        limits,
        push: fluxer::Push {
            public_vapid_key: None,
            delivery_mode: None,
            event_resolution_path: None,
            external_relay_url: None,
            relay_signing_key_hashes: None,
        },
        app_public: fluxer::AppPublic {
            branding: fluxer::Branding {
                product_name: settings.branding.name.clone(),
                icon_url: settings.branding.image.clone(),
                symbol_url: None,
                logo_url: settings.branding.image.clone(),
                wordmark_url: None,
                favicon_url: settings.branding.image.clone(),
                favicon_dark_url: None,
                theme_color: settings.branding.color.clone(),
                status_page_url: None,
                status_page_instatus: false,
                status_page_incident_history_url: None,
                premium_product_name: DEFAULT_PREMIUM_PRODUCT_NAME.to_string(),
                premium_info_url: None,
                sign_in_backdrop_url: None,
                premium_page_color: None,
                premium_showcase_expressions_url: None,
                premium_showcase_profile_url: None,
                premium_showcase_stream_url: None,
                premium_showcase_upload_url: None,
                custom_css: None,
                upload_limit_message: None,
                trusted_domains: vec![],
            },
            setup: fluxer::Setup {
                configured: true,
                admin_url: None,
                account_identity_locked: Some(true),
            },
            legal: fluxer::Legal {
                terms_url: settings.branding.terms_url.clone(),
                privacy_url: settings.branding.privacy_url.clone(),
                guidelines_url: settings.branding.guidelines_url.clone(),
            },
            registration: fluxer::AppRegistration {
                collect_date_of_birth: false,
            },
        },
        age_policy: fluxer::AgePolicy { geos: vec![] },
        domain_migration: None,
    })
}

/// Build Fluxer v2 client limit rules according to premium, tag style, and media upload settings.
pub fn build_limits(
    premium_everyone: bool,
    tag_style: TagStyle,
    media: &RuntimeMediaSettings,
) -> fluxer::Limits {
    let media_uploads_enabled = media.uploads_enabled;
    let custom_disc_allowed = i64::from(tag_style == TagStyle::Random);
    let avatar_max = if media_uploads_enabled {
        AVATAR_MAX_BYTES as i64
    } else {
        0
    };
    let emoji_max = if media_uploads_enabled {
        EMOJI_MAX_BYTES as i64
    } else {
        0
    };
    let sticker_max = if media_uploads_enabled {
        STICKER_MAX_BYTES as i64
    } else {
        0
    };
    let attachment_default_max = if media_uploads_enabled {
        media.attachment_max_size_bytes() as i64
    } else {
        0
    };
    let attachment_premium_max = if media_uploads_enabled {
        media.attachment_premium_max_size_bytes() as i64
    } else {
        0
    };
    let tag_suffix = tag_style.as_str();
    let media_suffix = if !media_uploads_enabled {
        "nomedia".to_string()
    } else if media.attachment_max_size_mib == DEFAULT_ATTACHMENT_MAX_SIZE_MIB
        && media.attachment_premium_max_size_mib == DEFAULT_ATTACHMENT_PREMIUM_MAX_SIZE_MIB
    {
        "media".to_string()
    } else {
        format!(
            "media_{}_{}",
            media.attachment_max_size_mib, media.attachment_premium_max_size_mib
        )
    };

    let mut default_overrides = BTreeMap::new();
    default_overrides.insert("max_bio_length".to_string(), MAX_BIO_LENGTH as i64);
    default_overrides.insert(
        "max_guild_channels".to_string(),
        MAX_CHANNELS_PER_GUILD as i64,
    );
    default_overrides.insert(
        "max_guild_invites".to_string(),
        MAX_INVITES_PER_GUILD as i64,
    );
    default_overrides.insert("avatar_max_size".to_string(), avatar_max);
    default_overrides.insert("emoji_max_size".to_string(), emoji_max);
    default_overrides.insert("sticker_max_size".to_string(), sticker_max);

    let very_large_rule = fluxer::LimitRule {
        id: "very_large_guild".to_string(),
        filters: Some(fluxer::LimitFilters {
            traits: None,
            guild_features: Some(vec![FEATURE_VERY_LARGE_GUILD.to_string()]),
        }),
        overrides: BTreeMap::from([(
            "max_guild_members".to_string(),
            MAX_GUILD_MEMBERS_VERY_LARGE_GUILD as i64,
        )]),
    };

    if premium_everyone {
        default_overrides.insert(
            "max_message_length".to_string(),
            MAX_MESSAGE_LENGTH_PREMIUM as i64,
        );
        default_overrides.insert("max_guilds".to_string(), MAX_GUILDS_PREMIUM);
        default_overrides.insert(
            "max_attachment_file_size".to_string(),
            attachment_premium_max,
        );
        default_overrides.insert(
            "feature_animated_avatar".to_string(),
            i64::from(media_uploads_enabled),
        );
        default_overrides.insert(
            "feature_animated_banner".to_string(),
            i64::from(media_uploads_enabled),
        );
        default_overrides.insert(
            "feature_per_guild_profiles".to_string(),
            i64::from(media_uploads_enabled),
        );
        default_overrides.insert(
            "feature_custom_discriminator".to_string(),
            custom_disc_allowed,
        );
        let expression_slots = if media_uploads_enabled {
            MAX_GUILD_EXPRESSION_SLOTS_UNLIMITED
        } else {
            0
        };
        default_overrides.insert("max_guild_emojis".to_string(), expression_slots);
        default_overrides.insert("max_guild_emojis_static".to_string(), expression_slots);
        default_overrides.insert("max_guild_emojis_animated".to_string(), expression_slots);
        default_overrides.insert("max_guild_stickers".to_string(), expression_slots);
        default_overrides.insert("max_guild_stickers_more".to_string(), expression_slots);

        return fluxer::Limits {
            version: 2,
            trait_definitions: vec![],
            rules: vec![
                fluxer::LimitRule {
                    id: "default".to_string(),
                    filters: None,
                    overrides: default_overrides,
                },
                very_large_rule,
            ],
            defaults_hash: format!("everyone_{tag_suffix}_{media_suffix}"),
        };
    }

    default_overrides.insert("max_message_length".to_string(), MAX_MESSAGE_LENGTH as i64);
    default_overrides.insert("max_guilds".to_string(), MAX_GUILDS_PER_USER);
    default_overrides.insert(
        "max_attachment_file_size".to_string(),
        attachment_default_max,
    );
    default_overrides.insert("feature_animated_avatar".to_string(), 0);
    default_overrides.insert("feature_animated_banner".to_string(), 0);
    default_overrides.insert("feature_per_guild_profiles".to_string(), 0);
    default_overrides.insert("feature_custom_discriminator".to_string(), 0);
    default_overrides.insert(
        "max_guild_emojis".to_string(),
        if media_uploads_enabled {
            MAX_GUILD_EMOJIS
        } else {
            0
        },
    );
    default_overrides.insert(
        "max_guild_emojis_static".to_string(),
        if media_uploads_enabled {
            MAX_GUILD_EMOJIS_STATIC
        } else {
            0
        },
    );
    default_overrides.insert(
        "max_guild_emojis_animated".to_string(),
        if media_uploads_enabled {
            MAX_GUILD_EMOJIS_ANIMATED
        } else {
            0
        },
    );
    let sticker_slots = if media_uploads_enabled {
        MAX_GUILD_STICKERS
    } else {
        0
    };
    default_overrides.insert("max_guild_stickers".to_string(), sticker_slots);
    default_overrides.insert("max_guild_stickers_more".to_string(), sticker_slots);

    let mut premium_overrides = BTreeMap::new();
    premium_overrides.insert(
        "max_message_length".to_string(),
        MAX_MESSAGE_LENGTH_PREMIUM as i64,
    );
    premium_overrides.insert("max_guilds".to_string(), MAX_GUILDS_PREMIUM);
    premium_overrides.insert(
        "max_attachment_file_size".to_string(),
        attachment_premium_max,
    );
    premium_overrides.insert(
        "feature_animated_avatar".to_string(),
        i64::from(media_uploads_enabled),
    );
    premium_overrides.insert(
        "feature_animated_banner".to_string(),
        i64::from(media_uploads_enabled),
    );
    premium_overrides.insert(
        "feature_per_guild_profiles".to_string(),
        i64::from(media_uploads_enabled),
    );
    premium_overrides.insert(
        "feature_custom_discriminator".to_string(),
        custom_disc_allowed,
    );

    let mut rules = vec![
        fluxer::LimitRule {
            id: "default".to_string(),
            filters: None,
            overrides: default_overrides,
        },
        fluxer::LimitRule {
            id: "premium".to_string(),
            filters: Some(fluxer::LimitFilters {
                traits: Some(vec![TRAIT_PREMIUM.to_string()]),
                guild_features: None,
            }),
            overrides: premium_overrides,
        },
    ];

    if media_uploads_enabled {
        let more_emoji_total = MAX_GUILD_EMOJIS_STATIC_MORE + MAX_GUILD_EMOJIS_ANIMATED_MORE;
        let mut more_emoji_overrides = BTreeMap::new();
        more_emoji_overrides.insert("max_guild_emojis".to_string(), more_emoji_total);
        more_emoji_overrides.insert(
            "max_guild_emojis_static".to_string(),
            MAX_GUILD_EMOJIS_STATIC_MORE,
        );
        more_emoji_overrides.insert(
            "max_guild_emojis_animated".to_string(),
            MAX_GUILD_EMOJIS_ANIMATED_MORE,
        );
        more_emoji_overrides.insert(
            "max_guild_emojis_static_more".to_string(),
            MAX_GUILD_EMOJIS_STATIC_MORE,
        );
        more_emoji_overrides.insert(
            "max_guild_emojis_animated_more".to_string(),
            MAX_GUILD_EMOJIS_ANIMATED_MORE,
        );

        let mut unlimited_emoji_overrides = BTreeMap::new();
        for key in [
            "max_guild_emojis",
            "max_guild_emojis_static",
            "max_guild_emojis_animated",
            "max_guild_emojis_static_more",
            "max_guild_emojis_animated_more",
        ] {
            unlimited_emoji_overrides.insert(key.to_string(), MAX_GUILD_EXPRESSION_SLOTS_UNLIMITED);
        }

        rules.push(fluxer::LimitRule {
            id: "more_emoji".to_string(),
            filters: Some(fluxer::LimitFilters {
                traits: None,
                guild_features: Some(vec![FEATURE_MORE_EMOJI.to_string()]),
            }),
            overrides: more_emoji_overrides,
        });
        rules.push(fluxer::LimitRule {
            id: "unlimited_emoji".to_string(),
            filters: Some(fluxer::LimitFilters {
                traits: None,
                guild_features: Some(vec![FEATURE_UNLIMITED_EMOJI.to_string()]),
            }),
            overrides: unlimited_emoji_overrides,
        });

        let unlimited_sticker_overrides = BTreeMap::from([
            (
                "max_guild_stickers".to_string(),
                MAX_GUILD_EXPRESSION_SLOTS_UNLIMITED,
            ),
            (
                "max_guild_stickers_more".to_string(),
                MAX_GUILD_EXPRESSION_SLOTS_UNLIMITED,
            ),
        ]);
        rules.push(fluxer::LimitRule {
            id: "unlimited_stickers".to_string(),
            filters: Some(fluxer::LimitFilters {
                traits: None,
                guild_features: Some(vec![FEATURE_UNLIMITED_STICKERS.to_string()]),
            }),
            overrides: unlimited_sticker_overrides,
        });
    }

    rules.push(very_large_rule);

    fluxer::Limits {
        version: 2,
        trait_definitions: vec![TRAIT_PREMIUM.to_string()],
        rules,
        defaults_hash: format!("targeted_{tag_suffix}_{media_suffix}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn well_known_limits_switch_between_targeted_and_global() {
        let default_media = RuntimeMediaSettings::default();
        let targeted = build_limits(false, TagStyle::None, &default_media);
        assert_eq!(targeted.trait_definitions, vec!["premium"]);
        assert_eq!(targeted.rules[0].id, "default");
        assert_eq!(targeted.rules[0].overrides["feature_animated_avatar"], 0);
        assert_eq!(targeted.rules[0].overrides["feature_animated_banner"], 0);
        assert_eq!(targeted.rules[0].overrides["feature_per_guild_profiles"], 0);
        assert_eq!(
            targeted.rules[0].overrides["sticker_max_size"],
            STICKER_MAX_BYTES as i64
        );
        assert_eq!(
            targeted.rules[0].overrides["max_guild_stickers"],
            MAX_GUILD_STICKERS
        );
        assert_eq!(
            targeted.rules[0].overrides["feature_custom_discriminator"],
            0
        );
        assert_eq!(targeted.rules[0].overrides["max_message_length"], 2000);
        assert_eq!(
            targeted.rules[0].overrides["avatar_max_size"],
            AVATAR_MAX_BYTES as i64
        );
        assert_eq!(targeted.rules[1].id, "premium");
        assert_eq!(
            targeted.rules[1]
                .filters
                .as_ref()
                .and_then(|f| f.traits.as_ref()),
            Some(&vec!["premium".to_string()])
        );
        assert_eq!(targeted.rules[1].overrides["feature_animated_avatar"], 1);
        assert_eq!(targeted.rules[1].overrides["feature_per_guild_profiles"], 1);
        assert_eq!(targeted.rules[1].overrides["max_message_length"], 4000);
        assert_eq!(
            targeted.rules[1].overrides["feature_custom_discriminator"],
            0
        );
        assert!(targeted.rules.iter().any(|r| r.id == "unlimited_stickers"
            && r.overrides["max_guild_stickers"] == MAX_GUILD_EXPRESSION_SLOTS_UNLIMITED));

        let random_tags = build_limits(false, TagStyle::Random, &default_media);
        assert_eq!(
            random_tags.rules[0].overrides["feature_custom_discriminator"],
            0
        );
        assert_eq!(
            random_tags.rules[1].overrides["feature_custom_discriminator"],
            1
        );

        let global = build_limits(true, TagStyle::Random, &default_media);
        assert!(global.trait_definitions.is_empty());
        assert_eq!(global.rules[0].overrides["feature_animated_avatar"], 1);
        assert_eq!(global.rules[0].overrides["feature_animated_banner"], 1);
        assert_eq!(global.rules[0].overrides["feature_per_guild_profiles"], 1);
        assert_eq!(global.rules[0].overrides["feature_custom_discriminator"], 1);
        assert_eq!(global.rules[0].overrides["max_message_length"], 4000);
        assert_eq!(global.rules[0].overrides["max_guilds"], 200);
        assert_eq!(
            global.rules[0].overrides["max_guild_emojis"],
            MAX_GUILD_EXPRESSION_SLOTS_UNLIMITED
        );
        assert_eq!(
            global.rules[0].overrides["max_guild_stickers"],
            MAX_GUILD_EXPRESSION_SLOTS_UNLIMITED
        );

        let nomedia = RuntimeMediaSettings {
            uploads_enabled: false,
            ..Default::default()
        };
        let minimal = build_limits(true, TagStyle::None, &nomedia);
        assert_eq!(minimal.rules[0].overrides["avatar_max_size"], 0);
        assert_eq!(minimal.rules[0].overrides["emoji_max_size"], 0);
        assert_eq!(minimal.rules[0].overrides["sticker_max_size"], 0);
        assert_eq!(minimal.rules[0].overrides["max_attachment_file_size"], 0);
        assert_eq!(minimal.rules[0].overrides["feature_animated_avatar"], 0);
        assert_eq!(minimal.rules[0].overrides["feature_animated_banner"], 0);
        assert_eq!(minimal.rules[0].overrides["feature_per_guild_profiles"], 0);
        assert_eq!(minimal.rules[0].overrides["max_guild_emojis"], 0);
        assert_eq!(minimal.rules[0].overrides["max_guild_emojis_static"], 0);
        assert_eq!(minimal.rules[0].overrides["max_guild_emojis_animated"], 0);
        assert_eq!(minimal.rules[0].overrides["max_guild_stickers"], 0);
        assert_eq!(minimal.rules[0].overrides["max_guild_stickers_more"], 0);

        let custom_media = RuntimeMediaSettings {
            attachment_max_size_mib: 100,
            attachment_premium_max_size_mib: 1024,
            ..Default::default()
        };
        let custom = build_limits(false, TagStyle::None, &custom_media);
        assert_eq!(custom.defaults_hash, "targeted_none_media_100_1024");
        assert_eq!(
            custom.rules[0].overrides["max_attachment_file_size"],
            100 * 1024 * 1024
        );
        assert_eq!(
            custom.rules[1].overrides["max_attachment_file_size"],
            1024 * 1024 * 1024
        );
    }
}
