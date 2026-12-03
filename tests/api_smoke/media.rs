use std::sync::Arc;

use base64::Engine as _;
use reqwest::StatusCode;
use rigel_server::services::media_service::{
    self, MediaStorageTarget, MediaUploadKind, decode_and_validate_upload,
};
use rigel_server::settings::RegistrationMode;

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

    let user_id = "1489002177550843906";
    let guild_id = "1489002177550843907";
    let emoji_id = "1489002177550843908";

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
        &MediaStorageTarget::Emoji { emoji_id },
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

    // 5. Invalid format, missing asset, and path traversal return 404
    for bad_path in [
        format!("/media/avatars/{user_id}/{}.svg", png_media.asset_hash),
        "/media/avatars/not-a-snowflake/0123abcd.webp".to_string(),
        format!("/media/avatars/{user_id}/../secret.webp"),
        "/media/emojis/999999999999999999.webp".to_string(),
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
