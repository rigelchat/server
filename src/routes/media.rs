use std::io::SeekFrom;

use axum::{
    Router,
    body::Body,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::get,
};
use futures_util::stream;
use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

use crate::AppState;
use crate::constants::limits::MAX_ASSET_BODY_DUAL_BYTES;
use crate::error::AppError;
use crate::services::media_service::{
    self, MediaAssetKind, MediaImageFormat, MediaStorageTarget, MediaTransformOptions,
    is_valid_storage_hash, strip_animation_prefix,
};
use crate::services::{attachment_service, external_media_service};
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
        .route(
            "/attachments/{channel_id}/{attachment_id}/{filename}",
            get(get_attachment),
        )
        .route("/external/{sig}/{*path}", get(get_external_media))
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

    pub(crate) fn reject_invalid_explicit_format(&self) -> Result<(), AppError> {
        if let Some(raw) = self.format.as_deref().or(self.fmt.as_deref())
            && MediaImageFormat::from_name(raw).is_none()
        {
            return Err(AppError::not_found());
        }
        Ok(())
    }

    pub(crate) fn parse_quality(&self) -> Option<u8> {
        let raw = self.quality.as_deref()?.trim();
        match raw.to_ascii_lowercase().as_str() {
            "low" => Some(70),
            "high" => Some(90),
            "lossless" => Some(100),
            other => other.parse::<u8>().ok().map(|q| q.clamp(10, 100)),
        }
    }

    pub(crate) fn parse_bool(raw: Option<&str>) -> Option<bool> {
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

fn validate_attachment_url_filename(raw: &str) -> Result<&str, AppError> {
    if raw.is_empty()
        || raw == "."
        || raw == ".."
        || raw.contains('/')
        || raw.contains('\\')
        || raw.contains("..")
        || raw.chars().any(char::is_control)
    {
        return Err(AppError::not_found());
    }
    Ok(raw)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParsedByteRange {
    Bounds { start: u64, end_inclusive: u64 },
    Unsatisfiable,
}

fn parse_http_range_header(raw: &str, total_len: u64) -> Option<ParsedByteRange> {
    let spec = raw.trim().strip_prefix("bytes=")?;
    if spec.contains(',') || total_len == 0 {
        return if total_len == 0 && spec.contains('-') {
            Some(ParsedByteRange::Unsatisfiable)
        } else {
            None
        };
    }
    let (start_s, end_s) = spec.split_once('-')?;
    if start_s.is_empty() {
        let suffix: u64 = end_s.parse().ok()?;
        if suffix == 0 {
            return Some(ParsedByteRange::Unsatisfiable);
        }
        let take = suffix.min(total_len);
        return Some(ParsedByteRange::Bounds {
            start: total_len - take,
            end_inclusive: total_len - 1,
        });
    }
    let start: u64 = start_s.parse().ok()?;
    if start >= total_len {
        return Some(ParsedByteRange::Unsatisfiable);
    }
    let end_inclusive = if end_s.is_empty() {
        total_len - 1
    } else {
        let end: u64 = end_s.parse().ok()?;
        if end < start {
            return Some(ParsedByteRange::Unsatisfiable);
        }
        end.min(total_len - 1)
    };
    Some(ParsedByteRange::Bounds {
        start,
        end_inclusive,
    })
}

async fn get_attachment(
    State(state): State<AppState>,
    Path((channel_id, attachment_id, filename)): Path<(String, String, String)>,
    Query(query): Query<MediaQuery>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    validate_snowflake("channel_id", &channel_id).map_err(|_| AppError::not_found())?;
    validate_snowflake("attachment_id", &attachment_id).map_err(|_| AppError::not_found())?;
    let valid_filename = validate_attachment_url_filename(&filename)?;
    query.reject_invalid_explicit_format()?;

    let target = MediaStorageTarget::Attachment {
        channel_id: &channel_id,
        attachment_id: &attachment_id,
    };
    let path = media_service::storage_path(&state.config.media_dir, &target)?;
    let meta = tokio::fs::metadata(&path).await.map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            AppError::not_found()
        } else {
            AppError::internal(format!("Failed to stat attachment file: {err}"))
        }
    })?;
    if !meta.is_file() {
        return Err(AppError::not_found());
    }
    let total_len = meta.len();

    let mut file = tokio::fs::File::open(&path).await.map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            AppError::not_found()
        } else {
            AppError::internal(format!("Failed to open attachment file: {err}"))
        }
    })?;
    let mut head = [0u8; 8192];
    let head_len = file
        .read(&mut head)
        .await
        .map_err(|err| AppError::internal(format!("Failed to read attachment header: {err}")))?;

    let wants_transform = query.size.is_some()
        || query.width.is_some()
        || query.height.is_some()
        || query.format.is_some()
        || query.fmt.is_some();
    if wants_transform
        && total_len <= MAX_ASSET_BODY_DUAL_BYTES as u64
        && media_service::sniff_image_format_bytes(&head[..head_len]).is_some()
    {
        let animated = MediaQuery::parse_bool(query.animated.as_deref()).unwrap_or(false);
        return serve_asset(
            &state,
            MediaAssetKind::Attachment,
            &target,
            None,
            animated,
            &query,
            &headers,
        )
        .await;
    }

    let (mime, force_download) =
        attachment_service::detect_serve_mime_and_disposition(&head[..head_len], valid_filename);
    let download_requested =
        force_download || MediaQuery::parse_bool(query.download.as_deref()) == Some(true);
    let etag = format!("\"{attachment_id}-{total_len}\"");

    if headers.get(header::RANGE).is_none() && matches_if_none_match(&headers, &etag) {
        let mut resp = StatusCode::NOT_MODIFIED.into_response();
        let h = resp.headers_mut();
        if let Ok(val) = HeaderValue::from_str(&etag) {
            h.insert(header::ETAG, val);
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

    let range_parsed = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| parse_http_range_header(raw, total_len));

    let (status, start_offset, byte_len) = match range_parsed {
        Some(ParsedByteRange::Unsatisfiable) => {
            let mut resp = StatusCode::RANGE_NOT_SATISFIABLE.into_response();
            if let Ok(val) = HeaderValue::from_str(&format!("bytes */{total_len}")) {
                resp.headers_mut().insert(header::CONTENT_RANGE, val);
            }
            return Ok(resp);
        }
        Some(ParsedByteRange::Bounds {
            start,
            end_inclusive,
        }) => (
            StatusCode::PARTIAL_CONTENT,
            start,
            end_inclusive - start + 1,
        ),
        None => (StatusCode::OK, 0, total_len),
    };

    file.seek(SeekFrom::Start(start_offset))
        .await
        .map_err(|err| AppError::internal(format!("Failed to seek attachment file: {err}")))?;

    const CHUNK_SIZE: usize = 64 * 1024;
    let body_stream = stream::unfold((file, byte_len), |(mut f, remaining)| async move {
        if remaining == 0 {
            return None;
        }
        let to_read = CHUNK_SIZE.min(remaining as usize);
        let mut buf = vec![0u8; to_read];
        match f.read(&mut buf).await {
            Ok(0) => None,
            Ok(n) => {
                buf.truncate(n);
                let next_rem = remaining.saturating_sub(n as u64);
                Some((
                    Ok::<_, std::io::Error>(axum::body::Bytes::from(buf)),
                    (f, next_rem),
                ))
            }
            Err(err) => Some((Err(err), (f, 0))),
        }
    });

    let mut resp = Response::new(Body::from_stream(body_stream));
    *resp.status_mut() = status;
    let h = resp.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("sandbox; default-src 'none'"),
    );
    h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=31536000, immutable"),
    );
    h.insert(
        header::HeaderName::from_static("cross-origin-resource-policy"),
        HeaderValue::from_static("cross-origin"),
    );
    if let Ok(val) = HeaderValue::from_str(&byte_len.to_string()) {
        h.insert(header::CONTENT_LENGTH, val);
    }
    if let Ok(val) = HeaderValue::from_str(&etag) {
        h.insert(header::ETAG, val);
    }
    if status == StatusCode::PARTIAL_CONTENT {
        let end_inclusive = start_offset + byte_len - 1;
        if let Ok(val) =
            HeaderValue::from_str(&format!("bytes {start_offset}-{end_inclusive}/{total_len}"))
        {
            h.insert(header::CONTENT_RANGE, val);
        }
    }
    let disp = attachment_service::format_content_disposition(!download_requested, valid_filename);
    if let Ok(val) = HeaderValue::from_str(&disp) {
        h.insert(header::CONTENT_DISPOSITION, val);
    }

    Ok(resp)
}

async fn get_external_media(
    State(state): State<AppState>,
    method: Method,
    uri: Uri,
    Path((sig, path)): Path<(String, String)>,
    Query(query): Query<MediaQuery>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let raw_proxy_path = uri
        .path()
        .strip_prefix("/external/")
        .or_else(|| uri.path().split_once("/external/").map(|(_, tail)| tail))
        .and_then(|tail| tail.split_once('/').map(|(_, rest)| rest))
        .unwrap_or(&path);

    external_media_service::serve_external_media(
        &state,
        method,
        &sig,
        raw_proxy_path,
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

pub(crate) fn matches_if_none_match(headers: &HeaderMap, current_etag: &str) -> bool {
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

        assert_eq!(
            validate_attachment_url_filename("photo.png").unwrap(),
            "photo.png"
        );
        assert!(validate_attachment_url_filename("..").is_err());
        assert!(validate_attachment_url_filename("a/b").is_err());

        assert_eq!(
            parse_http_range_header("bytes=0-9", 100),
            Some(ParsedByteRange::Bounds {
                start: 0,
                end_inclusive: 9
            })
        );
        assert_eq!(
            parse_http_range_header("bytes=-10", 100),
            Some(ParsedByteRange::Bounds {
                start: 90,
                end_inclusive: 99
            })
        );
        assert_eq!(
            parse_http_range_header("bytes=50-", 100),
            Some(ParsedByteRange::Bounds {
                start: 50,
                end_inclusive: 99
            })
        );
        assert_eq!(
            parse_http_range_header("bytes=200-300", 100),
            Some(ParsedByteRange::Unsatisfiable)
        );
    }
}
