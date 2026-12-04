use axum::{
    Router,
    body::Body,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use serde::Deserialize;

use crate::AppState;
use crate::error::AppError;
use crate::services::media_service::{
    self, MediaAssetKind, MediaImageFormat, MediaStorageTarget, MediaTransformOptions,
    is_valid_storage_hash, strip_animation_prefix,
};
use crate::utils::snowflake::validate_snowflake;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/avatars/{user_id}/{asset}", get(get_avatar))
        .route("/icons/{guild_id}/{asset}", get(get_icon))
        .route("/banners/{owner_id}/{asset}", get(get_banner))
        .route("/splashes/{guild_id}/{asset}", get(get_splash))
        .route("/embed-splashes/{guild_id}/{asset}", get(get_embed_splash))
        .route("/role-icons/{role_id}/{asset}", get(get_role_icon))
        .route(
            "/guilds/{guild_id}/users/{user_id}/avatars/{asset}",
            get(get_member_avatar),
        )
        .route(
            "/guilds/{guild_id}/users/{user_id}/banners/{asset}",
            get(get_member_banner),
        )
        .route("/emojis/{asset}", get(get_emoji))
        .route("/stickers/{asset}", get(get_sticker))
}

#[derive(Debug, Default, Deserialize)]
pub struct MediaQuery {
    pub size: Option<u32>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub format: Option<String>,
    pub fmt: Option<String>,
    pub quality: Option<String>,
    pub animated: Option<String>,
    pub download: Option<String>,
}

impl MediaQuery {
    fn parse_format(&self, path_ext: Option<MediaImageFormat>) -> Option<MediaImageFormat> {
        let query_fmt = self.format.as_deref().or(self.fmt.as_deref());
        match query_fmt {
            Some(raw) => MediaImageFormat::from_name(raw),
            None => path_ext,
        }
    }

    fn reject_invalid_explicit_format(&self) -> Result<(), AppError> {
        if let Some(raw) = self.format.as_deref().or(self.fmt.as_deref())
            && MediaImageFormat::from_name(raw).is_none()
        {
            return Err(AppError::not_found());
        }
        Ok(())
    }

    fn parse_quality(&self) -> Option<u8> {
        let raw = self.quality.as_deref()?.trim();
        match raw.to_ascii_lowercase().as_str() {
            "low" => Some(70),
            "high" => Some(90),
            "lossless" => Some(100),
            other => other.parse::<u8>().ok().map(|q| q.clamp(10, 100)),
        }
    }

    fn parse_bool(raw: Option<&str>) -> Option<bool> {
        let val = raw?.trim().to_ascii_lowercase();
        match val.as_str() {
            "1" | "true" | "yes" => Some(true),
            "0" | "false" | "no" => Some(false),
            _ => None,
        }
    }
}

fn parse_hashed_asset(raw: &str) -> Result<(&str, bool, Option<MediaImageFormat>), AppError> {
    if raw.contains('/') || raw.contains('\\') || raw.contains("..") {
        return Err(AppError::not_found());
    }
    let (stem, ext) = match raw.split_once('.') {
        Some((s, e)) => {
            if e.contains('.') {
                return Err(AppError::not_found());
            }
            let fmt = MediaImageFormat::from_name(e).ok_or_else(AppError::not_found)?;
            (s, Some(fmt))
        }
        None => (raw, None),
    };
    let had_animated_prefix = stem.starts_with("a_");
    let storage_hash = strip_animation_prefix(stem);
    if !is_valid_storage_hash(storage_hash) {
        return Err(AppError::not_found());
    }
    Ok((storage_hash, had_animated_prefix, ext))
}

fn parse_snowflake_asset<'a>(
    field: &'static str,
    raw: &'a str,
) -> Result<(&'a str, Option<MediaImageFormat>), AppError> {
    if raw.contains('/') || raw.contains('\\') || raw.contains("..") {
        return Err(AppError::not_found());
    }
    let (stem, ext) = match raw.split_once('.') {
        Some((s, e)) => {
            if e.contains('.') {
                return Err(AppError::not_found());
            }
            let fmt = MediaImageFormat::from_name(e).ok_or_else(AppError::not_found)?;
            (s, Some(fmt))
        }
        None => (raw, None),
    };
    validate_snowflake(field, stem).map_err(|_| AppError::not_found())?;
    Ok((stem, ext))
}

async fn get_avatar(
    State(state): State<AppState>,
    Path((user_id, asset)): Path<(String, String)>,
    Query(query): Query<MediaQuery>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    validate_snowflake("user_id", &user_id).map_err(|_| AppError::not_found())?;
    let (storage_hash, had_prefix, path_ext) = parse_hashed_asset(&asset)?;
    query.reject_invalid_explicit_format()?;

    let target = MediaStorageTarget::Avatar {
        user_id: &user_id,
        storage_hash,
    };
    let animated = MediaQuery::parse_bool(query.animated.as_deref()).unwrap_or(had_prefix);
    serve_asset(
        &state,
        MediaAssetKind::Avatar,
        &target,
        path_ext,
        animated,
        &query,
        &headers,
    )
    .await
}

async fn get_icon(
    State(state): State<AppState>,
    Path((guild_id, asset)): Path<(String, String)>,
    Query(query): Query<MediaQuery>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    validate_snowflake("guild_id", &guild_id).map_err(|_| AppError::not_found())?;
    let (storage_hash, had_prefix, path_ext) = parse_hashed_asset(&asset)?;
    query.reject_invalid_explicit_format()?;

    let target = MediaStorageTarget::Icon {
        guild_id: &guild_id,
        storage_hash,
    };
    let animated = MediaQuery::parse_bool(query.animated.as_deref()).unwrap_or(had_prefix);
    serve_asset(
        &state,
        MediaAssetKind::Icon,
        &target,
        path_ext,
        animated,
        &query,
        &headers,
    )
    .await
}

async fn get_banner(
    State(state): State<AppState>,
    Path((owner_id, asset)): Path<(String, String)>,
    Query(query): Query<MediaQuery>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    validate_snowflake("owner_id", &owner_id).map_err(|_| AppError::not_found())?;
    let (storage_hash, had_prefix, path_ext) = parse_hashed_asset(&asset)?;
    query.reject_invalid_explicit_format()?;

    let target = MediaStorageTarget::Banner {
        owner_id: &owner_id,
        storage_hash,
    };
    let animated = MediaQuery::parse_bool(query.animated.as_deref()).unwrap_or(had_prefix);
    serve_asset(
        &state,
        MediaAssetKind::Banner,
        &target,
        path_ext,
        animated,
        &query,
        &headers,
    )
    .await
}

async fn get_splash(
    State(state): State<AppState>,
    Path((guild_id, asset)): Path<(String, String)>,
    Query(query): Query<MediaQuery>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    validate_snowflake("guild_id", &guild_id).map_err(|_| AppError::not_found())?;
    let (storage_hash, had_prefix, path_ext) = parse_hashed_asset(&asset)?;
    query.reject_invalid_explicit_format()?;

    let target = MediaStorageTarget::Splash {
        guild_id: &guild_id,
        storage_hash,
    };
    let animated = MediaQuery::parse_bool(query.animated.as_deref()).unwrap_or(had_prefix);
    serve_asset(
        &state,
        MediaAssetKind::Splash,
        &target,
        path_ext,
        animated,
        &query,
        &headers,
    )
    .await
}

async fn get_embed_splash(
    State(state): State<AppState>,
    Path((guild_id, asset)): Path<(String, String)>,
    Query(query): Query<MediaQuery>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    validate_snowflake("guild_id", &guild_id).map_err(|_| AppError::not_found())?;
    let (storage_hash, had_prefix, path_ext) = parse_hashed_asset(&asset)?;
    query.reject_invalid_explicit_format()?;

    let target = MediaStorageTarget::EmbedSplash {
        guild_id: &guild_id,
        storage_hash,
    };
    let animated = MediaQuery::parse_bool(query.animated.as_deref()).unwrap_or(had_prefix);
    serve_asset(
        &state,
        MediaAssetKind::EmbedSplash,
        &target,
        path_ext,
        animated,
        &query,
        &headers,
    )
    .await
}

async fn get_role_icon(
    State(state): State<AppState>,
    Path((role_id, asset)): Path<(String, String)>,
    Query(query): Query<MediaQuery>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    validate_snowflake("role_id", &role_id).map_err(|_| AppError::not_found())?;
    let (storage_hash, _had_prefix, path_ext) = parse_hashed_asset(&asset)?;
    query.reject_invalid_explicit_format()?;

    let target = MediaStorageTarget::RoleIcon {
        role_id: &role_id,
        storage_hash,
    };
    // Role icons are never animated per Fluxer media spec.
    serve_asset(
        &state,
        MediaAssetKind::RoleIcon,
        &target,
        path_ext,
        false,
        &query,
        &headers,
    )
    .await
}

async fn get_member_avatar(
    State(state): State<AppState>,
    Path((guild_id, user_id, asset)): Path<(String, String, String)>,
    Query(query): Query<MediaQuery>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    validate_snowflake("guild_id", &guild_id).map_err(|_| AppError::not_found())?;
    validate_snowflake("user_id", &user_id).map_err(|_| AppError::not_found())?;
    let (storage_hash, had_prefix, path_ext) = parse_hashed_asset(&asset)?;
    query.reject_invalid_explicit_format()?;

    let target = MediaStorageTarget::MemberAvatar {
        guild_id: &guild_id,
        user_id: &user_id,
        storage_hash,
    };
    let animated = MediaQuery::parse_bool(query.animated.as_deref()).unwrap_or(had_prefix);
    serve_asset(
        &state,
        MediaAssetKind::Avatar,
        &target,
        path_ext,
        animated,
        &query,
        &headers,
    )
    .await
}

async fn get_member_banner(
    State(state): State<AppState>,
    Path((guild_id, user_id, asset)): Path<(String, String, String)>,
    Query(query): Query<MediaQuery>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    validate_snowflake("guild_id", &guild_id).map_err(|_| AppError::not_found())?;
    validate_snowflake("user_id", &user_id).map_err(|_| AppError::not_found())?;
    let (storage_hash, had_prefix, path_ext) = parse_hashed_asset(&asset)?;
    query.reject_invalid_explicit_format()?;

    let target = MediaStorageTarget::MemberBanner {
        guild_id: &guild_id,
        user_id: &user_id,
        storage_hash,
    };
    let animated = MediaQuery::parse_bool(query.animated.as_deref()).unwrap_or(had_prefix);
    serve_asset(
        &state,
        MediaAssetKind::Banner,
        &target,
        path_ext,
        animated,
        &query,
        &headers,
    )
    .await
}

async fn get_emoji(
    State(state): State<AppState>,
    Path(asset): Path<String>,
    Query(query): Query<MediaQuery>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let (emoji_id, path_ext) = parse_snowflake_asset("emoji_id", &asset)?;
    query.reject_invalid_explicit_format()?;

    let target = MediaStorageTarget::Emoji { emoji_id };
    // Match Fluxer media-proxy behavior: emojis default to static unless ?animated=true is requested.
    let animated = MediaQuery::parse_bool(query.animated.as_deref()).unwrap_or(false);
    serve_asset(
        &state,
        MediaAssetKind::Emoji,
        &target,
        path_ext,
        animated,
        &query,
        &headers,
    )
    .await
}

async fn get_sticker(
    State(state): State<AppState>,
    Path(asset): Path<String>,
    Query(query): Query<MediaQuery>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let (sticker_id, path_ext) = parse_snowflake_asset("sticker_id", &asset)?;
    query.reject_invalid_explicit_format()?;

    let target = MediaStorageTarget::Sticker { sticker_id };
    let animated = MediaQuery::parse_bool(query.animated.as_deref()).unwrap_or(false);
    serve_asset(
        &state,
        MediaAssetKind::Sticker,
        &target,
        path_ext,
        animated,
        &query,
        &headers,
    )
    .await
}

async fn serve_asset(
    state: &AppState,
    kind: MediaAssetKind,
    target: &MediaStorageTarget<'_>,
    path_ext: Option<MediaImageFormat>,
    animated: bool,
    query: &MediaQuery,
    headers: &HeaderMap,
) -> Result<Response, AppError> {
    let opts = MediaTransformOptions {
        size: query.size,
        width: query.width,
        height: query.height,
        format: query.parse_format(path_ext),
        quality: query.parse_quality(),
        animated,
    };

    let served = media_service::serve_media(&state.config.media_dir, kind, target, opts).await?;

    if matches_if_none_match(headers, &served.etag) {
        let mut resp = StatusCode::NOT_MODIFIED.into_response();
        let h = resp.headers_mut();
        if let Ok(etag_val) = HeaderValue::from_str(&served.etag) {
            h.insert(header::ETAG, etag_val);
        }
        h.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=31536000, immutable"),
        );
        h.insert(
            header::HeaderName::from_static("cross-origin-resource-policy"),
            HeaderValue::from_static("cross-origin"),
        );
        return Ok(resp);
    }

    let mut resp = Response::new(Body::from(served.bytes));
    *resp.status_mut() = StatusCode::OK;
    let h = resp.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(served.mime));
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=31536000, immutable"),
    );
    if let Ok(etag_val) = HeaderValue::from_str(&served.etag) {
        h.insert(header::ETAG, etag_val);
    }
    h.insert(
        header::HeaderName::from_static("cross-origin-resource-policy"),
        HeaderValue::from_static("cross-origin"),
    );
    if MediaQuery::parse_bool(query.download.as_deref()) == Some(true) {
        let disp = format!(
            "attachment; filename=\"{}.{}\"",
            kind.download_prefix(),
            served.extension
        );
        if let Ok(disp_val) = HeaderValue::from_str(&disp) {
            h.insert(header::CONTENT_DISPOSITION, disp_val);
        }
    }
    Ok(resp)
}

fn matches_if_none_match(headers: &HeaderMap, current_etag: &str) -> bool {
    let Some(raw) = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let clean_target = current_etag.trim();
    raw.split(',').any(|candidate| {
        let c = candidate.trim();
        let c = c.strip_prefix("W/").unwrap_or(c);
        c == "*" || c == clean_target
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_and_rejects_traversal_paths() {
        assert_eq!(
            parse_hashed_asset("a_0123abcd.webp").unwrap(),
            ("0123abcd", true, Some(MediaImageFormat::Webp))
        );
        assert_eq!(
            parse_hashed_asset("0123abcd.png").unwrap(),
            ("0123abcd", false, Some(MediaImageFormat::Png))
        );
        assert_eq!(
            parse_hashed_asset("deadbeef").unwrap(),
            ("deadbeef", false, None)
        );
        assert!(parse_hashed_asset("../etc/passwd").is_err());
        assert!(parse_hashed_asset("0123abcd.svg").is_err());
        assert!(parse_hashed_asset("a_0123abcd.webp.png").is_err());
        assert!(parse_hashed_asset("short").is_err());
        assert!(parse_hashed_asset("DEADBEEF.webp").is_err());

        assert_eq!(
            parse_snowflake_asset("emoji_id", "123456789012345678.webp").unwrap(),
            ("123456789012345678", Some(MediaImageFormat::Webp))
        );
        assert_eq!(
            parse_snowflake_asset("sticker_id", "123456789012345678.gif").unwrap(),
            ("123456789012345678", Some(MediaImageFormat::Gif))
        );
        assert!(parse_snowflake_asset("emoji_id", "..").is_err());
        assert!(parse_snowflake_asset("sticker_id", "abc.gif").is_err());
        assert!(parse_snowflake_asset("emoji_id", "12345.svg").is_err());
    }
}
