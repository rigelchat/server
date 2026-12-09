use std::sync::Arc;

use base64::Engine as _;
use reqwest::StatusCode;
use rigel_server::services::entitlement_service::{BADGE_ASSET_PREMIUM, BADGE_ASSET_STAFF};
use rigel_server::services::external_media_service;
use rigel_server::services::media_service::{
    self, MediaStorageTarget, MediaUploadKind, decode_and_validate_upload,
};
use rigel_server::settings::{RegistrationMode, TagStyle};
use serde_json::Value;

use crate::{spawn_test_server_with_config, test_config_with_media_dir, test_settings};

fn png_128_base64() -> String {
    let img = image::DynamicImage::new_rgba8(128, 128);
    let mut bytes = Vec::new();
    img.write_with_encoder(image::codecs::png::PngEncoder::new(&mut bytes))
        .unwrap();
    format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    )
}

fn animated_gif_base64() -> String {
    let f1 = image::Frame::new(image::RgbaImage::from_pixel(
        16,
        16,
        image::Rgba([255, 0, 0, 255]),
    ));
    let f2 = image::Frame::new(image::RgbaImage::from_pixel(
        16,
        16,
        image::Rgba([0, 0, 255, 255]),
    ));
    let mut bytes = Vec::new();
    {
        let mut encoder = image::codecs::gif::GifEncoder::new_with_speed(&mut bytes, 10);
        encoder
            .set_repeat(image::codecs::gif::Repeat::Infinite)
            .unwrap();
        encoder.encode_frames([f1, f2]).unwrap();
    }
    format!(
        "data:image/gif;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    )
}

#[tokio::test]
async fn well_known_exposes_targeted_and_global_premium_limits_and_badges() {
    let tmp = std::env::temp_dir().join(format!("rigel_wk_media_{}", uuid::Uuid::new_v4()));
    let cfg = test_config_with_media_dir(vec!["*".to_string()], tmp.to_string_lossy().into_owned());
    let (base, store) =
        spawn_test_server_with_config(cfg, test_settings(RegistrationMode::Open)).await;
    let client = reqwest::Client::new();

    // 1. Default (`community.premium_everyone = false`): targeted rules, billing disabled
    let res = client
        .get(format!("{base}/.well-known/fluxer"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let json: Value = serde_json::from_slice(&res.bytes().await.unwrap()).unwrap();

    assert_eq!(json["endpoints"]["media"], "http://127.0.0.1:3000/media");
    assert_eq!(json["features"]["presigned_attachment_uploads"], false);
    assert_eq!(json["features"]["proxy_attachments_through_api"], false);
    assert_eq!(json["features"]["premium_enabled"], false);
    assert_eq!(json["features"]["stripe_enabled"], false);
    assert_eq!(json["features"]["account_identity"], "username");
    assert_eq!(json["features"]["tag_style"], "none");
    assert_eq!(json["limits"]["defaultsHash"], "targeted_none_media");
    assert_eq!(
        json["limits"]["traitDefinitions"],
        serde_json::json!(["premium"])
    );

    let default_overrides = &json["limits"]["rules"][0]["overrides"];
    assert_eq!(default_overrides["avatar_max_size"], 10 * 1024 * 1024);
    assert_eq!(default_overrides["emoji_max_size"], 512 * 1024);
    assert_eq!(default_overrides["sticker_max_size"], 512 * 1024);
    assert_eq!(
        default_overrides["max_attachment_file_size"],
        25 * 1024 * 1024
    );
    assert_eq!(default_overrides["feature_animated_avatar"], 0);
    assert_eq!(default_overrides["feature_animated_banner"], 0);
    assert_eq!(default_overrides["feature_per_guild_profiles"], 0);
    assert_eq!(default_overrides["feature_custom_discriminator"], 0);
    assert_eq!(default_overrides["max_message_length"], 2000);
    assert_eq!(default_overrides["max_guilds"], 100);
    assert_eq!(default_overrides["max_guild_emojis"], 500);
    assert_eq!(default_overrides["max_guild_emojis_static"], 250);
    assert_eq!(default_overrides["max_guild_emojis_animated"], 250);
    assert_eq!(default_overrides["max_guild_stickers"], 500);
    assert_eq!(default_overrides["max_guild_stickers_more"], 500);

    let rules = json["limits"]["rules"].as_array().unwrap();
    assert!(rules.iter().any(|r| {
        r["id"] == "premium"
            && r["filters"]["traits"] == serde_json::json!(["premium"])
            && r["overrides"]["max_message_length"] == 4000
            && r["overrides"]["max_guilds"] == 200
            && r["overrides"]["max_attachment_file_size"] == 500 * 1024 * 1024
            && r["overrides"]["feature_animated_avatar"] == 1
            && r["overrides"]["feature_per_guild_profiles"] == 1
    }));
    assert!(rules.iter().any(|r| {
        r["id"] == "more_emoji"
            && r["filters"]["guildFeatures"] == serde_json::json!(["MORE_EMOJI"])
            && r["overrides"]["max_guild_emojis"] == 1000
    }));
    assert!(rules.iter().any(|r| {
        r["id"] == "unlimited_emoji"
            && r["filters"]["guildFeatures"] == serde_json::json!(["UNLIMITED_EMOJI"])
            && r["overrides"]["max_guild_emojis"] == 999_999
    }));
    assert!(rules.iter().any(|r| {
        r["id"] == "unlimited_stickers"
            && r["filters"]["guildFeatures"] == serde_json::json!(["UNLIMITED_STICKERS"])
            && r["overrides"]["max_guild_stickers"] == 999_999
            && r["overrides"]["max_guild_stickers_more"] == 999_999
    }));
    assert!(rules.iter().any(|r| {
        r["id"] == "very_large_guild"
            && r["filters"]["guildFeatures"] == serde_json::json!(["VERY_LARGE_GUILD"])
            && r["overrides"]["max_guild_members"] == 10_000_000
    }));

    // 2. Flip `community.premium_everyone = true`: global defaults, billing still disabled
    let mut updated = test_settings(RegistrationMode::Open);
    updated.community.premium_everyone = true;
    store.replace(2, updated);

    let global_res = client
        .get(format!("{base}/.well-known/fluxer"))
        .send()
        .await
        .unwrap();
    assert_eq!(global_res.status(), StatusCode::OK);
    let global_json: Value = serde_json::from_slice(&global_res.bytes().await.unwrap()).unwrap();
    assert_eq!(global_json["features"]["premium_enabled"], false);
    assert_eq!(global_json["limits"]["defaultsHash"], "everyone_none_media");
    assert_eq!(
        global_json["limits"]["traitDefinitions"],
        serde_json::json!([])
    );
    let global_defaults = &global_json["limits"]["rules"][0]["overrides"];
    assert_eq!(global_defaults["feature_animated_avatar"], 1);
    assert_eq!(global_defaults["feature_animated_banner"], 1);
    assert_eq!(global_defaults["feature_per_guild_profiles"], 1);
    assert_eq!(global_defaults["feature_custom_discriminator"], 0);
    assert_eq!(global_defaults["max_message_length"], 4000);
    assert_eq!(global_defaults["max_guilds"], 200);
    assert_eq!(global_defaults["max_guild_emojis"], 999_999);
    assert_eq!(global_defaults["max_guild_stickers"], 999_999);

    // 2b. Flip `auth.tag_style = random` with targeted perks -> custom discriminator gated by premium
    let mut random_tags = test_settings(RegistrationMode::Open);
    random_tags.auth.tag_style = TagStyle::Random;
    store.replace(3, random_tags);

    let tag_res = client
        .get(format!("{base}/.well-known/fluxer"))
        .send()
        .await
        .unwrap();
    assert_eq!(tag_res.status(), StatusCode::OK);
    let tag_json: Value = serde_json::from_slice(&tag_res.bytes().await.unwrap()).unwrap();
    assert_eq!(tag_json["features"]["tag_style"], "random");
    assert_eq!(tag_json["limits"]["defaultsHash"], "targeted_random_media");
    let tag_rules = tag_json["limits"]["rules"].as_array().unwrap();
    assert_eq!(tag_rules[0]["overrides"]["feature_custom_discriminator"], 0);
    assert_eq!(tag_rules[1]["overrides"]["feature_custom_discriminator"], 1);

    // 2c. Minimalist instance: `media.uploads_enabled = false` zeroes upload limits while keeping media CDN URL
    let mut minimalist = test_settings(RegistrationMode::Open);
    minimalist.community.premium_everyone = true;
    minimalist.media.uploads_enabled = false;
    store.replace(4, minimalist);

    let min_res = client
        .get(format!("{base}/.well-known/fluxer"))
        .send()
        .await
        .unwrap();
    assert_eq!(min_res.status(), StatusCode::OK);
    let min_json: Value = serde_json::from_slice(&min_res.bytes().await.unwrap()).unwrap();
    assert_eq!(
        min_json["endpoints"]["media"],
        "http://127.0.0.1:3000/media"
    );
    assert_eq!(min_json["limits"]["defaultsHash"], "everyone_none_nomedia");
    let min_defaults = &min_json["limits"]["rules"][0]["overrides"];
    assert_eq!(min_defaults["avatar_max_size"], 0);
    assert_eq!(min_defaults["emoji_max_size"], 0);
    assert_eq!(min_defaults["sticker_max_size"], 0);
    assert_eq!(min_defaults["max_attachment_file_size"], 0);
    assert_eq!(min_defaults["feature_animated_avatar"], 0);
    assert_eq!(min_defaults["feature_animated_banner"], 0);
    assert_eq!(min_defaults["feature_per_guild_profiles"], 0);
    assert_eq!(min_defaults["max_guild_emojis"], 0);
    assert_eq!(min_defaults["max_guild_emojis_static"], 0);
    assert_eq!(min_defaults["max_guild_emojis_animated"], 0);
    assert_eq!(min_defaults["max_guild_stickers"], 0);
    assert_eq!(min_defaults["max_guild_stickers_more"], 0);

    // 3. Built-in static badge icons are served from /static/badges/
    for badge_name in [BADGE_ASSET_STAFF, BADGE_ASSET_PREMIUM] {
        let badge_res = client
            .get(format!("{base}/static/badges/{badge_name}.webp"))
            .send()
            .await
            .unwrap();
        assert_eq!(badge_res.status(), StatusCode::OK, "badge={badge_name}");
        assert_eq!(
            badge_res
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok()),
            Some("image/webp")
        );
    }

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn media_routes_serve_transforms_etag_and_reject_traversal() {
    let tmp = std::env::temp_dir().join(format!("rigel_media_smoke_{}", uuid::Uuid::new_v4()));
    let media_dir = tmp.to_string_lossy().into_owned();
    media_service::ensure_media_dirs(&media_dir).unwrap();

    let png_media =
        decode_and_validate_upload("avatar", &png_128_base64(), MediaUploadKind::Avatar)
            .await
            .unwrap();
    let gif_media =
        decode_and_validate_upload("emoji", &animated_gif_base64(), MediaUploadKind::Emoji)
            .await
            .unwrap();
    let role_media =
        decode_and_validate_upload("icon", &png_128_base64(), MediaUploadKind::RoleIcon)
            .await
            .unwrap();

    let user_id = "1489002177550843906";
    let guild_id = "1489002177550843907";
    let emoji_id = "1489002177550843908";
    let role_id = "1489002177550843909";
    let sticker_id = "1489002177550843910";

    media_service::write_media_file(
        &media_dir,
        &MediaStorageTarget::Avatar {
            user_id,
            storage_hash: &png_media.storage_hash,
        },
        Arc::clone(&png_media.bytes),
    )
    .await
    .unwrap();
    media_service::write_media_file(
        &media_dir,
        &MediaStorageTarget::Icon {
            guild_id,
            storage_hash: &gif_media.storage_hash,
        },
        Arc::clone(&gif_media.bytes),
    )
    .await
    .unwrap();
    media_service::write_media_file(
        &media_dir,
        &MediaStorageTarget::Banner {
            owner_id: guild_id,
            storage_hash: &png_media.storage_hash,
        },
        Arc::clone(&png_media.bytes),
    )
    .await
    .unwrap();
    media_service::write_media_file(
        &media_dir,
        &MediaStorageTarget::Splash {
            guild_id,
            storage_hash: &png_media.storage_hash,
        },
        Arc::clone(&png_media.bytes),
    )
    .await
    .unwrap();
    media_service::write_media_file(
        &media_dir,
        &MediaStorageTarget::EmbedSplash {
            guild_id,
            storage_hash: &png_media.storage_hash,
        },
        Arc::clone(&png_media.bytes),
    )
    .await
    .unwrap();
    media_service::write_media_file(
        &media_dir,
        &MediaStorageTarget::RoleIcon {
            role_id,
            storage_hash: &role_media.storage_hash,
        },
        Arc::clone(&role_media.bytes),
    )
    .await
    .unwrap();
    media_service::write_media_file(
        &media_dir,
        &MediaStorageTarget::MemberAvatar {
            guild_id,
            user_id,
            storage_hash: &png_media.storage_hash,
        },
        Arc::clone(&png_media.bytes),
    )
    .await
    .unwrap();
    media_service::write_media_file(
        &media_dir,
        &MediaStorageTarget::MemberBanner {
            guild_id,
            user_id,
            storage_hash: &png_media.storage_hash,
        },
        Arc::clone(&png_media.bytes),
    )
    .await
    .unwrap();
    media_service::write_media_file(
        &media_dir,
        &MediaStorageTarget::Emoji { emoji_id },
        Arc::clone(&gif_media.bytes),
    )
    .await
    .unwrap();
    media_service::write_media_file(
        &media_dir,
        &MediaStorageTarget::Sticker { sticker_id },
        Arc::clone(&gif_media.bytes),
    )
    .await
    .unwrap();

    let cfg = test_config_with_media_dir(vec!["*".to_string()], media_dir);
    let (base, _) = spawn_test_server_with_config(cfg, test_settings(RegistrationMode::Open)).await;
    let client = reqwest::Client::new();

    // 1. Static avatar converted to WebP at requested size + ETag / 304
    let avatar_url = format!(
        "{base}/media/avatars/{user_id}/{}.webp?size=64",
        png_media.asset_hash
    );
    let av_res = client.get(&avatar_url).send().await.unwrap();
    assert_eq!(av_res.status(), StatusCode::OK);
    assert_eq!(
        av_res
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("image/webp")
    );
    assert_eq!(
        av_res
            .headers()
            .get("x-content-type-options")
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );
    assert_eq!(
        av_res
            .headers()
            .get("cross-origin-resource-policy")
            .and_then(|v| v.to_str().ok()),
        Some("cross-origin")
    );
    let etag = av_res
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .unwrap()
        .to_string();
    let av_bytes = av_res.bytes().await.unwrap();
    let decoded_av = image::load_from_memory(&av_bytes).unwrap();
    assert_eq!((decoded_av.width(), decoded_av.height()), (64, 64));

    let cached_res = client
        .get(&avatar_url)
        .header("if-none-match", &etag)
        .send()
        .await
        .unwrap();
    assert_eq!(cached_res.status(), StatusCode::NOT_MODIFIED);

    // 2. Animated guild icon: static when no a_ / animated=false, animated GIF when a_ + animated=true
    let static_icon = client
        .get(format!(
            "{base}/media/icons/{guild_id}/{}.webp?size=128",
            gif_media.storage_hash
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(static_icon.status(), StatusCode::OK);
    assert_eq!(
        static_icon
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("image/webp")
    );

    let anim_icon = client
        .get(format!(
            "{base}/media/icons/{guild_id}/{}.webp?size=128&animated=true",
            gif_media.asset_hash
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(anim_icon.status(), StatusCode::OK);
    assert_eq!(
        anim_icon
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("image/gif")
    );

    // 3. Guild banner with download header
    let banner_res = client
        .get(format!(
            "{base}/media/banners/{guild_id}/{}.webp?download=true",
            png_media.asset_hash
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(banner_res.status(), StatusCode::OK);
    assert_eq!(
        banner_res
            .headers()
            .get("content-disposition")
            .and_then(|v| v.to_str().ok()),
        Some("attachment; filename=\"banner.webp\"")
    );

    // 4. Emoji static by default, animated when animated=true
    let emoji_static = client
        .get(format!("{base}/media/emojis/{emoji_id}.webp"))
        .send()
        .await
        .unwrap();
    assert_eq!(emoji_static.status(), StatusCode::OK);
    assert_eq!(
        emoji_static
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("image/webp")
    );

    let emoji_anim = client
        .get(format!("{base}/media/emojis/{emoji_id}.webp?animated=true"))
        .send()
        .await
        .unwrap();
    assert_eq!(emoji_anim.status(), StatusCode::OK);
    assert_eq!(
        emoji_anim
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("image/gif")
    );

    // 4b. Splashes, role icons, member avatars/banners, and stickers
    let splash_res = client
        .get(format!(
            "{base}/media/splashes/{guild_id}/{}.webp?download=true",
            png_media.asset_hash
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(splash_res.status(), StatusCode::OK);
    assert_eq!(
        splash_res
            .headers()
            .get("content-disposition")
            .and_then(|v| v.to_str().ok()),
        Some("attachment; filename=\"splash.webp\"")
    );

    let embed_splash_res = client
        .get(format!(
            "{base}/media/embed-splashes/{guild_id}/{}.webp?download=true",
            png_media.asset_hash
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(embed_splash_res.status(), StatusCode::OK);
    assert_eq!(
        embed_splash_res
            .headers()
            .get("content-disposition")
            .and_then(|v| v.to_str().ok()),
        Some("attachment; filename=\"embed_splash.webp\"")
    );

    let role_icon_res = client
        .get(format!(
            "{base}/media/role-icons/{role_id}/{}.webp?size=64&animated=true",
            role_media.asset_hash
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(role_icon_res.status(), StatusCode::OK);
    assert_eq!(
        role_icon_res
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("image/webp")
    );

    let member_avatar_res = client
        .get(format!(
            "{base}/media/guilds/{guild_id}/users/{user_id}/avatars/{}.webp?size=64",
            png_media.asset_hash
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(member_avatar_res.status(), StatusCode::OK);
    assert_eq!(
        member_avatar_res
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("image/webp")
    );

    let member_banner_res = client
        .get(format!(
            "{base}/media/guilds/{guild_id}/users/{user_id}/banners/{}.webp",
            png_media.asset_hash
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(member_banner_res.status(), StatusCode::OK);
    assert_eq!(
        member_banner_res
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("image/webp")
    );

    let sticker_static = client
        .get(format!("{base}/media/stickers/{sticker_id}.webp"))
        .send()
        .await
        .unwrap();
    assert_eq!(sticker_static.status(), StatusCode::OK);
    assert_eq!(
        sticker_static
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("image/webp")
    );

    let sticker_anim = client
        .get(format!(
            "{base}/media/stickers/{sticker_id}.webp?animated=true"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(sticker_anim.status(), StatusCode::OK);
    assert_eq!(
        sticker_anim
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("image/gif")
    );

    // 5. Invalid format, missing asset, and path traversal return 404
    for bad_path in [
        format!("/media/avatars/{user_id}/{}.svg", png_media.asset_hash),
        "/media/avatars/not-a-snowflake/0123abcd.webp".to_string(),
        format!("/media/avatars/{user_id}/../secret.webp"),
        "/media/emojis/999999999999999999.webp".to_string(),
        "/media/stickers/999999999999999999.webp".to_string(),
        "/media/role-icons/not-a-snowflake/0123abcd.webp".to_string(),
        format!("/media/guilds/{guild_id}/users/not-a-snowflake/avatars/0123abcd.webp"),
    ] {
        let bad_res = client
            .get(format!("{base}{bad_path}"))
            .send()
            .await
            .unwrap();
        assert_eq!(bad_res.status(), StatusCode::NOT_FOUND, "path={bad_path}");
    }

    // 6. Global 512 KiB HTTP body limit remains enforced on standard routes (e.g. /api/auth/login)
    let huge_login = format!(
        r#"{{"login":"alice","password":"{}"}}"#,
        "x".repeat(600 * 1024)
    );
    let login_res = client
        .post(format!("{base}/api/auth/login"))
        .header("content-type", "application/json")
        .body(huge_login)
        .send()
        .await
        .unwrap();
    assert_eq!(login_res.status(), StatusCode::BAD_REQUEST);

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn media_attachment_routes_stream_range_sanitize_and_transform() {
    let tmp = std::env::temp_dir().join(format!("rigel_att_smoke_{}", uuid::Uuid::new_v4()));
    let media_dir = tmp.to_string_lossy().into_owned();
    media_service::ensure_media_dirs(&media_dir).unwrap();

    let png_data_uri = png_128_base64();
    let png_b64 = png_data_uri.strip_prefix("data:image/png;base64,").unwrap();
    let png_bytes = base64::engine::general_purpose::STANDARD
        .decode(png_b64)
        .unwrap();

    let channel_id = "1489002177550843920";
    let att_img = "1489002177550843921";
    let att_html = "1489002177550843922";
    let att_svg = "1489002177550843923";
    let att_bin = "1489002177550843924";

    for (att_id, bytes) in [
        (att_img, png_bytes.clone()),
        (att_html, b"<script>alert(1)</script>".to_vec()),
        (
            att_svg,
            b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>".to_vec(),
        ),
        (att_bin, b"0123456789abcdef".to_vec()),
    ] {
        media_service::write_media_file(
            &media_dir,
            &MediaStorageTarget::Attachment {
                channel_id,
                attachment_id: att_id,
            },
            Arc::<[u8]>::from(bytes),
        )
        .await
        .unwrap();
    }

    let cfg = test_config_with_media_dir(vec!["*".to_string()], media_dir);
    let (base, _) = spawn_test_server_with_config(cfg, test_settings(RegistrationMode::Open)).await;
    let client = reqwest::Client::new();

    // 1. Safe image streams inline with sandbox CSP and nosniff, supports ETag 304 and image resize
    let img_url = format!("{base}/media/attachments/{channel_id}/{att_img}/hello%20world.png");
    let img_res = client.get(&img_url).send().await.unwrap();
    assert_eq!(img_res.status(), StatusCode::OK);
    assert_eq!(
        img_res
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("image/png")
    );
    assert_eq!(
        img_res
            .headers()
            .get("x-content-type-options")
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );
    let csp = img_res
        .headers()
        .get("content-security-policy")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(csp.contains("sandbox") && csp.contains("default-src 'none'"));
    let disp = img_res
        .headers()
        .get("content-disposition")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(disp.starts_with("inline;"), "disp={disp}");
    let etag = img_res
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .unwrap()
        .to_string();
    assert_eq!(
        img_res.bytes().await.unwrap().as_ref(),
        png_bytes.as_slice()
    );

    let not_mod = client
        .get(&img_url)
        .header("if-none-match", etag)
        .send()
        .await
        .unwrap();
    assert_eq!(not_mod.status(), StatusCode::NOT_MODIFIED);

    let thumb_res = client
        .get(format!("{img_url}?width=64&format=webp"))
        .send()
        .await
        .unwrap();
    assert_eq!(thumb_res.status(), StatusCode::OK);
    assert_eq!(
        thumb_res
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("image/webp")
    );

    // 2. HTTP Range requests (206 Partial Content and 416 Range Not Satisfiable)
    let bin_url = format!("{base}/media/attachments/{channel_id}/{att_bin}/data.bin");
    let range_res = client
        .get(&bin_url)
        .header("range", "bytes=0-5")
        .send()
        .await
        .unwrap();
    assert_eq!(range_res.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        range_res
            .headers()
            .get("content-range")
            .and_then(|v| v.to_str().ok()),
        Some("bytes 0-5/16")
    );
    assert_eq!(range_res.bytes().await.unwrap().as_ref(), b"012345");

    let bad_range_res = client
        .get(&bin_url)
        .header("range", "bytes=100-")
        .send()
        .await
        .unwrap();
    assert_eq!(bad_range_res.status(), StatusCode::RANGE_NOT_SATISFIABLE);

    // 3. Active web content (.html / .svg) forces attachment download + octet-stream + sandbox CSP
    for (att_id, name) in [(att_html, "evil.html"), (att_svg, "icon.svg")] {
        let res = client
            .get(format!(
                "{base}/media/attachments/{channel_id}/{att_id}/{name}"
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK, "name={name}");
        assert_eq!(
            res.headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok()),
            Some("application/octet-stream"),
            "name={name}"
        );
        let disp = res
            .headers()
            .get("content-disposition")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(disp.starts_with("attachment;"), "name={name} disp={disp}");
        assert_eq!(
            res.headers()
                .get("x-content-type-options")
                .and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );
    }

    // 4. Invalid snowflakes, missing attachments, and slash/traversal filenames return 404
    for bad_path in [
        format!("/media/attachments/not-a-snowflake/{att_img}/a.png"),
        format!("/media/attachments/{channel_id}/not-a-snowflake/a.png"),
        format!("/media/attachments/{channel_id}/999999999999999999/missing.png"),
        format!("/media/attachments/{channel_id}/{att_img}/bad%2Fname.png"),
        format!("/media/attachments/{channel_id}/{att_img}/.."),
    ] {
        let bad_res = client
            .get(format!("{base}{bad_path}"))
            .send()
            .await
            .unwrap();
        assert_eq!(bad_res.status(), StatusCode::NOT_FOUND, "path={bad_path}");
    }

    // 5. Unauthenticated multipart POST /messages fails auth cleanly before touching disk
    let boundary = "----rigeltestboundary";
    let multipart_body = format!(
        "--{boundary}\r\n\
        Content-Disposition: form-data; name=\"payload_json\"\r\n\
        Content-Type: application/json\r\n\r\n\
        {{\"content\":\"unauth\"}}\r\n\
        --{boundary}\r\n\
        Content-Disposition: form-data; name=\"files[0]\"; filename=\"hello.txt\"\r\n\
        Content-Type: text/plain\r\n\r\n\
        hello\r\n\
        --{boundary}--\r\n"
    );
    let unauth_res = client
        .post(format!("{base}/api/channels/{channel_id}/messages"))
        .header(
            "content-type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(multipart_body)
        .send()
        .await
        .unwrap();
    assert_eq!(unauth_res.status(), StatusCode::UNAUTHORIZED);

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn well_known_gif_service_and_external_media_proxy_enforce_toggles_hmac_and_ssrf() {
    let client = reqwest::Client::new();

    // 1. Default config (KLIPY_API_KEY unset): gif_enabled = false
    let cfg_no_key = crate::test_config(vec!["*".to_string()]);
    let (base_off, _store_off) =
        spawn_test_server_with_config(cfg_no_key, test_settings(RegistrationMode::Open)).await;
    let res_off: Value = serde_json::from_slice(
        &client
            .get(format!("{base_off}/.well-known/fluxer"))
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(res_off["gif"]["provider"], "klipy");
    assert_eq!(res_off["services"]["gif_enabled"], false);

    // 2. With KLIPY_API_KEY set: gif_enabled follows RuntimeSettings::gif.enabled live
    let mut cfg_with_key = crate::test_config(vec!["*".to_string()]);
    cfg_with_key.klipy_api_key = Some("klipy_test_key".to_string());
    let (base_on, store_on) =
        spawn_test_server_with_config(cfg_with_key.clone(), test_settings(RegistrationMode::Open))
            .await;

    let res_on: Value = serde_json::from_slice(
        &client
            .get(format!("{base_on}/.well-known/fluxer"))
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(res_on["services"]["gif_enabled"], true);

    let mut disabled_settings = store_on.get().as_ref().clone();
    disabled_settings.gif.enabled = false;
    store_on.replace(2, disabled_settings);

    let res_toggled_off: Value = serde_json::from_slice(
        &client
            .get(format!("{base_on}/.well-known/fluxer"))
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(res_toggled_off["services"]["gif_enabled"], false);

    // 3. Signed external proxy rejects tampered HMAC and private/metadata SSRF URLs
    let public_proxied = external_media_service::build_external_media_proxy_url(
        &base_on,
        &cfg_with_key.auth_secret,
        "https://img.klipy.com/sample.gif",
    )
    .unwrap();
    let tampered = format!("{public_proxied}tampered");
    let tampered_res = client.get(&tampered).send().await.unwrap();
    assert_eq!(tampered_res.status(), StatusCode::FORBIDDEN);

    let bad_format_res = client
        .get(format!("{public_proxied}?format=svg"))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_format_res.status(), StatusCode::NOT_FOUND);

    for ssrf_url in [
        "http://127.0.0.1/secret.gif",
        "http://169.254.169.254/latest/meta-data",
        "http://10.0.0.1/internal.png",
    ] {
        let signed_ssrf = external_media_service::build_external_media_proxy_url(
            &base_on,
            &cfg_with_key.auth_secret,
            ssrf_url,
        )
        .unwrap();
        let ssrf_res = client.get(&signed_ssrf).send().await.unwrap();
        assert_eq!(
            ssrf_res.status(),
            StatusCode::FORBIDDEN,
            "ssrf_url={ssrf_url}"
        );
    }
}
