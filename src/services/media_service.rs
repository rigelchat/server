use std::collections::HashSet;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine as _;
use image::codecs::gif::{GifDecoder, GifEncoder, Repeat};
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::codecs::webp::{WebPDecoder, WebPEncoder};
use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{
    AnimationDecoder, DynamicImage, Frame, ImageDecoder, ImageFormat, ImageReader, Limits,
};
use md5::{Digest, Md5};
use tokio::sync::Semaphore;

use crate::constants::limits::{
    AVATAR_MAX_BYTES, EMOJI_MAX_BYTES, MAX_ANIMATED_GIF_RESIZE_FRAMES,
    MAX_IMAGE_DECODE_ALLOC_BYTES, MAX_IMAGE_UPLOAD_DIMENSION, MEDIA_BANNER_MAX_DIMENSION,
    MEDIA_EMOJI_MAX_DIMENSION, MEDIA_ICON_MAX_DIMENSION, MEDIA_MAX_LADDER_SIZE,
    MEDIA_MIN_LADDER_SIZE, MEDIA_STICKER_MAX_DIMENSION, STICKER_MAX_BYTES,
};
use crate::error::{AppError, ValidationCode};
use crate::utils::snowflake::validate_snowflake;

const MAX_DATA_URI_PREFIX_BYTES: usize = 128;
const MAX_PNG_HEADER_CHUNKS: usize = 4_096;
const MAX_GIF_RESIZE_SOURCE_PIXELS: u64 = 1024 * 1024;
const GIF_RESIZE_FRAME_CAP: usize = 128;

// Keep concurrent image decoding/resizing bounded so uploads and transforms cannot exhaust workers.
static MEDIA_CPU_SEMAPHORE: Semaphore = Semaphore::const_new(4);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RemovedDiskStats {
    pub files: u64,
    pub bytes: u64,
}

/// Iterative regular-file counter `(files, bytes)` ignoring symlinks so deep directory trees never overflow the stack.
pub fn walk_dir_stats(root: &Path) -> (u64, u64) {
    if !root.exists() {
        return (0, 0);
    }
    let mut stack = vec![root.to_path_buf()];
    let mut files = 0u64;
    let mut bytes = 0u64;
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.is_file() {
                files = files.saturating_add(1);
                bytes = bytes.saturating_add(meta.len());
            } else if meta.is_dir() {
                stack.push(path);
            }
        }
    }
    (files, bytes)
}

fn remove_file_counted(path: &Path) -> RemovedDiskStats {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return RemovedDiskStats::default();
    };
    let len = if meta.is_file() { meta.len() } else { 0 };
    if std::fs::remove_file(path).is_ok() && meta.is_file() {
        RemovedDiskStats {
            files: 1,
            bytes: len,
        }
    } else {
        RemovedDiskStats::default()
    }
}

fn remove_dir_all_counted(dir: &Path) -> RemovedDiskStats {
    if !dir.exists() {
        return RemovedDiskStats::default();
    }
    let (files, bytes) = walk_dir_stats(dir);
    if std::fs::remove_dir_all(dir).is_ok() {
        RemovedDiskStats { files, bytes }
    } else {
        RemovedDiskStats::default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaUploadKind {
    Avatar,
    UserBanner,
    GuildIcon,
    GuildBanner,
    GuildSplash,
    GuildEmbedSplash,
    RoleIcon,
    MemberAvatar,
    MemberBanner,
    Emoji,
    Sticker,
}

impl MediaUploadKind {
    pub const fn max_bytes(self) -> usize {
        match self {
            Self::Emoji => EMOJI_MAX_BYTES,
            Self::Sticker => STICKER_MAX_BYTES,
            Self::Avatar
            | Self::UserBanner
            | Self::GuildIcon
            | Self::GuildBanner
            | Self::GuildSplash
            | Self::GuildEmbedSplash
            | Self::RoleIcon
            | Self::MemberAvatar
            | Self::MemberBanner => AVATAR_MAX_BYTES,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaAssetKind {
    Avatar,
    Icon,
    RoleIcon,
    Banner,
    Splash,
    EmbedSplash,
    Emoji,
    Sticker,
    Attachment,
}

impl MediaAssetKind {
    pub const fn max_dimension(self) -> u32 {
        match self {
            Self::Avatar | Self::Icon | Self::RoleIcon => MEDIA_ICON_MAX_DIMENSION,
            Self::Banner | Self::Splash | Self::EmbedSplash => MEDIA_BANNER_MAX_DIMENSION,
            Self::Emoji => MEDIA_EMOJI_MAX_DIMENSION,
            Self::Sticker => MEDIA_STICKER_MAX_DIMENSION,
            Self::Attachment => MEDIA_MAX_LADDER_SIZE,
        }
    }

    pub const fn download_prefix(self) -> &'static str {
        match self {
            Self::Avatar => "avatar",
            Self::Icon => "icon",
            Self::RoleIcon => "role_icon",
            Self::Banner => "banner",
            Self::Splash => "splash",
            Self::EmbedSplash => "embed_splash",
            Self::Emoji => "emoji",
            Self::Sticker => "sticker",
            Self::Attachment => "attachment",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaImageFormat {
    Png,
    Jpeg,
    Gif,
    Webp,
}

impl MediaImageFormat {
    pub fn from_name(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "png" => Some(Self::Png),
            "jpg" | "jpeg" => Some(Self::Jpeg),
            "gif" => Some(Self::Gif),
            "webp" => Some(Self::Webp),
            _ => None,
        }
    }

    pub const fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Gif => "gif",
            Self::Webp => "webp",
        }
    }

    pub const fn mime_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Gif => "image/gif",
            Self::Webp => "image/webp",
        }
    }
}

#[derive(Debug, Clone)]
pub struct DecodedMedia {
    pub bytes: Arc<[u8]>,
    pub format: MediaImageFormat,
    pub animated: bool,
    pub width: u32,
    pub height: u32,
    pub asset_hash: String,
    pub storage_hash: String,
    pub dominant_color: u32,
}

#[derive(Debug)]
pub enum MediaPatch {
    Unchanged,
    Clear,
    Upload(DecodedMedia),
}

/// Reject image uploads with a consistent validation error when disabled in runtime settings.
pub fn ensure_uploads_enabled(uploads_enabled: bool, field: &'static str) -> Result<(), AppError> {
    if !uploads_enabled {
        return Err(AppError::validation(
            field,
            ValidationCode::MediaUploadsDisabled,
            "Media uploads are disabled on this instance.",
        ));
    }
    Ok(())
}

/// Reject optional `PATCH` string fields containing upload payloads when media uploads are disabled.
pub fn ensure_patch_upload_allowed(
    uploads_enabled: bool,
    field: &'static str,
    input: &Option<Option<String>>,
) -> Result<(), AppError> {
    if !uploads_enabled && matches!(input, Some(Some(raw)) if !raw.trim().is_empty()) {
        return ensure_uploads_enabled(false, field);
    }
    Ok(())
}

impl MediaPatch {
    pub async fn parse(
        field: &'static str,
        input: &Option<Option<String>>,
        kind: MediaUploadKind,
    ) -> Result<Self, AppError> {
        match input {
            None => Ok(Self::Unchanged),
            Some(None) => Ok(Self::Clear),
            Some(Some(raw)) if raw.trim().is_empty() => Ok(Self::Clear),
            Some(Some(raw)) => Ok(Self::Upload(
                decode_and_validate_upload(field, raw, kind).await?,
            )),
        }
    }

    pub async fn parse_optional(
        field: &'static str,
        input: Option<&str>,
        kind: MediaUploadKind,
    ) -> Result<Option<DecodedMedia>, AppError> {
        match input.map(str::trim).filter(|s| !s.is_empty()) {
            None => Ok(None),
            Some(raw) => Ok(Some(decode_and_validate_upload(field, raw, kind).await?)),
        }
    }

    pub fn new_hash(&self) -> Option<&str> {
        match self {
            Self::Unchanged | Self::Clear => None,
            Self::Upload(d) => Some(d.asset_hash.as_str()),
        }
    }
}

#[derive(Debug, Clone)]
pub enum MediaStorageTarget<'a> {
    Avatar {
        user_id: &'a str,
        storage_hash: &'a str,
    },
    Banner {
        owner_id: &'a str,
        storage_hash: &'a str,
    },
    Icon {
        guild_id: &'a str,
        storage_hash: &'a str,
    },
    Splash {
        guild_id: &'a str,
        storage_hash: &'a str,
    },
    EmbedSplash {
        guild_id: &'a str,
        storage_hash: &'a str,
    },
    RoleIcon {
        role_id: &'a str,
        storage_hash: &'a str,
    },
    MemberAvatar {
        guild_id: &'a str,
        user_id: &'a str,
        storage_hash: &'a str,
    },
    MemberBanner {
        guild_id: &'a str,
        user_id: &'a str,
        storage_hash: &'a str,
    },
    Emoji {
        emoji_id: &'a str,
    },
    Sticker {
        sticker_id: &'a str,
    },
    Attachment {
        channel_id: &'a str,
        attachment_id: &'a str,
    },
}

#[derive(Debug, Clone)]
pub struct MediaTransformOptions {
    pub size: Option<u32>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub format: Option<MediaImageFormat>,
    pub quality: Option<u8>,
    pub animated: bool,
}

#[derive(Debug, Clone)]
pub struct ServedMedia {
    pub bytes: Vec<u8>,
    pub mime: &'static str,
    pub extension: &'static str,
    pub etag: String,
}

pub fn ensure_media_dirs(media_dir: &str) -> std::io::Result<()> {
    let root = Path::new(media_dir);
    for sub in [
        "avatars",
        "banners",
        "icons",
        "splashes",
        "embed-splashes",
        "role-icons",
        "guilds",
        "emojis",
        "stickers",
        "attachments",
        "tmp",
    ] {
        std::fs::create_dir_all(root.join(sub))?;
    }
    let tmp_dir = root.join("tmp");
    verify_dir_writable(&tmp_dir)?;
    cleanup_stale_tmp_dir(&tmp_dir);
    Ok(())
}

fn verify_dir_writable(dir: &Path) -> std::io::Result<()> {
    let probe = dir.join(format!(".write-probe-{}", uuid::Uuid::new_v4().simple()));
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)?;
    drop(file);
    let _ = std::fs::remove_file(&probe);
    Ok(())
}

fn cleanup_stale_tmp_dir(tmp_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(tmp_dir) else {
        return;
    };
    let stale_age = std::time::Duration::from_secs(3600);
    for entry in entries.flatten() {
        if let Ok(meta) = entry.metadata()
            && meta.is_file()
            && let Ok(modified) = meta.modified()
            && modified.elapsed().is_ok_and(|elapsed| elapsed > stale_age)
        {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

pub fn strip_animation_prefix(hash: &str) -> &str {
    hash.strip_prefix("a_").unwrap_or(hash)
}

pub fn is_valid_storage_hash(raw: &str) -> bool {
    raw.len() == 8
        && raw
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

pub fn is_valid_asset_hash(raw: &str) -> bool {
    is_valid_storage_hash(strip_animation_prefix(raw))
}

pub async fn decode_and_validate_upload(
    field: &'static str,
    raw: &str,
    kind: MediaUploadKind,
) -> Result<DecodedMedia, AppError> {
    let owned = raw.to_string();
    let _permit = MEDIA_CPU_SEMAPHORE
        .acquire()
        .await
        .map_err(|_| AppError::internal("Media processing semaphore closed"))?;

    tokio::task::spawn_blocking(move || decode_and_validate_upload_sync(field, &owned, kind))
        .await
        .map_err(|err| AppError::internal(format!("Media validation task panicked: {err}")))?
}

fn decode_and_validate_upload_sync(
    field: &str,
    raw: &str,
    kind: MediaUploadKind,
) -> Result<DecodedMedia, AppError> {
    let max_bytes = kind.max_bytes();
    let bytes = decode_base64_image(field, raw, max_bytes)?;
    let format = sniff_supported_format(field, &bytes)?;

    let (first_frame, animated, width, height) = match format {
        MediaImageFormat::Png | MediaImageFormat::Jpeg => {
            let img = decode_static_image(field, &bytes, format)?;
            let (w, h) = (img.width(), img.height());
            (img, false, w, h)
        }
        MediaImageFormat::Gif => decode_gif_first_frame(field, &bytes)?,
        MediaImageFormat::Webp => decode_webp_first_frame(field, &bytes)?,
    };

    if kind == MediaUploadKind::RoleIcon && animated {
        return Err(AppError::validation(
            field,
            ValidationCode::InvalidImageFormat,
            "Role icons cannot be animated.",
        ));
    }

    let digest: [u8; 16] = Md5::digest(&bytes).into();
    let storage_hash = format!(
        "{:02x}{:02x}{:02x}{:02x}",
        digest[0], digest[1], digest[2], digest[3]
    );
    let asset_hash = if animated {
        format!("a_{storage_hash}")
    } else {
        storage_hash.clone()
    };
    let dominant_color = extract_dominant_color(&first_frame);

    Ok(DecodedMedia {
        bytes: Arc::from(bytes),
        format,
        animated,
        width,
        height,
        asset_hash,
        storage_hash,
        dominant_color,
    })
}

fn decode_base64_image(field: &str, raw: &str, max_bytes: usize) -> Result<Vec<u8>, AppError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::validation(
            field,
            ValidationCode::InvalidBase64Format,
            "Image data cannot be empty.",
        ));
    }

    let b64_payload = if trimmed.len() >= 5 && trimmed[..5].eq_ignore_ascii_case("data:") {
        let search_len = trimmed.len().min(MAX_DATA_URI_PREFIX_BYTES);
        let Some(comma_idx) = trimmed[..search_len].find(',') else {
            return Err(AppError::validation(
                field,
                ValidationCode::InvalidBase64Format,
                "Invalid image data URI format.",
            ));
        };
        let header = &trimmed[5..comma_idx];
        let header_lower = header.to_ascii_lowercase();
        let Some(mime) = header_lower.strip_suffix(";base64") else {
            return Err(AppError::validation(
                field,
                ValidationCode::InvalidBase64Format,
                "Data URI must specify base64 encoding.",
            ));
        };
        let mime = mime.trim();
        if !matches!(
            mime,
            "" | "image/png" | "image/jpeg" | "image/jpg" | "image/gif" | "image/webp"
        ) {
            return Err(AppError::validation(
                field,
                ValidationCode::InvalidImageFormat,
                "Unsupported image format. Only PNG, JPEG, GIF, and WebP are supported.",
            ));
        }
        trimmed[comma_idx + 1..].trim()
    } else {
        trimmed
    };

    if b64_payload.is_empty() {
        return Err(AppError::validation(
            field,
            ValidationCode::InvalidBase64Format,
            "Base64 image payload is empty.",
        ));
    }

    let max_b64_len = max_bytes.div_ceil(3).saturating_mul(4).saturating_add(4);
    if b64_payload.len() > max_b64_len {
        return Err(AppError::validation(
            field,
            ValidationCode::ImageSizeExceedsLimit,
            format!("Image exceeds the maximum size of {} bytes.", max_bytes),
        ));
    }

    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64_payload)
        .map_err(|_| {
            AppError::validation(
                field,
                ValidationCode::InvalidBase64Format,
                "Invalid base64 encoding in image payload.",
            )
        })?;

    if bytes.is_empty() {
        return Err(AppError::validation(
            field,
            ValidationCode::InvalidImageFormat,
            "Decoded image is empty.",
        ));
    }
    if bytes.len() > max_bytes {
        return Err(AppError::validation(
            field,
            ValidationCode::ImageSizeExceedsLimit,
            format!("Image exceeds the maximum size of {} bytes.", max_bytes),
        ));
    }

    Ok(bytes)
}

/// Sniff raster image format from leading header bytes without rejecting non-image payloads.
/// Fast magic-prefix check identifying raster image containers for attachment MIME/dimension probing.
/// Unlike strict avatar/emoji upload validation, accepts short header prefixes and APNG files cleanly.
pub fn sniff_image_format_bytes(bytes: &[u8]) -> Option<MediaImageFormat> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some(MediaImageFormat::Png);
    }
    if bytes.starts_with(b"\xff\xd8\xff") {
        return Some(MediaImageFormat::Jpeg);
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some(MediaImageFormat::Gif);
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some(MediaImageFormat::Webp);
    }
    None
}

/// Inspect raster image header `(width, height, animated)` from a file path with bounded memory.
pub async fn inspect_attachment_image_file(
    path: PathBuf,
    file_size: u64,
) -> Option<(u32, u32, bool)> {
    const MAX_HEADER_DIM: u32 = 16_384;
    const MAX_ANIMATION_PROBE_BYTES: u64 = 32 * 1024 * 1024;
    let _permit = MEDIA_CPU_SEMAPHORE.acquire().await.ok()?;
    tokio::task::spawn_blocking(move || {
        use std::io::Read as _;

        let mut head = [0u8; 4096];
        let mut f = std::fs::File::open(&path).ok()?;
        let n = f.read(&mut head).ok()?;
        let format = sniff_image_format_bytes(&head[..n])?;

        let img_fmt = match format {
            MediaImageFormat::Png => ImageFormat::Png,
            MediaImageFormat::Jpeg => ImageFormat::Jpeg,
            MediaImageFormat::Gif => ImageFormat::Gif,
            MediaImageFormat::Webp => ImageFormat::WebP,
        };

        let mut reader = ImageReader::open(&path).ok()?;
        reader.set_format(img_fmt);
        let mut limits = Limits::default();
        limits.max_image_width = Some(MAX_HEADER_DIM);
        limits.max_image_height = Some(MAX_HEADER_DIM);
        limits.max_alloc = Some(MAX_IMAGE_DECODE_ALLOC_BYTES);
        reader.limits(limits);

        let (raw_w, raw_h) = reader.into_dimensions().ok()?;
        if raw_w == 0 || raw_h == 0 {
            return None;
        }

        // Normalize swapped dimensions for EXIF-rotated JPEGs/WebPs when cheaply available.
        let (width, height) = if matches!(format, MediaImageFormat::Jpeg | MediaImageFormat::Webp)
            && let Ok(mut dec) = ImageReader::open(&path).and_then(|mut r| {
                r.set_format(img_fmt);
                r.into_decoder().map_err(std::io::Error::other)
            }) {
            match dec.orientation().unwrap_or(Orientation::NoTransforms) {
                Orientation::Rotate90
                | Orientation::Rotate270
                | Orientation::Rotate90FlipH
                | Orientation::Rotate270FlipH => (raw_h, raw_w),
                _ => (raw_w, raw_h),
            }
        } else {
            (raw_w, raw_h)
        };

        let animated = match format {
            MediaImageFormat::Png | MediaImageFormat::Jpeg => false,
            MediaImageFormat::Gif if file_size <= MAX_ANIMATION_PROBE_BYTES => {
                std::fs::File::open(&path)
                    .ok()
                    .map(std::io::BufReader::new)
                    .and_then(|br| GifDecoder::new(br).ok())
                    .map(|dec| {
                        let mut frames = dec.into_frames();
                        let _ = frames.next();
                        matches!(frames.next(), Some(Ok(_)))
                    })
                    .unwrap_or(false)
            }
            MediaImageFormat::Webp if file_size <= MAX_ANIMATION_PROBE_BYTES => {
                std::fs::File::open(&path)
                    .ok()
                    .map(std::io::BufReader::new)
                    .and_then(|br| WebPDecoder::new(br).ok())
                    .map(|dec| dec.has_animation())
                    .unwrap_or(false)
            }
            _ => false,
        };

        Some((width, height, animated))
    })
    .await
    .ok()
    .flatten()
}

fn sniff_supported_format(field: &str, bytes: &[u8]) -> Result<MediaImageFormat, AppError> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return match png_has_animation_chunk(bytes) {
            Some(false) => Ok(MediaImageFormat::Png),
            Some(true) => Err(AppError::validation(
                field,
                ValidationCode::InvalidImageFormat,
                "Animated PNG (APNG) is not supported. Use PNG, JPEG, GIF, or WebP.",
            )),
            None => Err(AppError::validation(
                field,
                ValidationCode::InvalidImageFormat,
                "Malformed PNG header.",
            )),
        };
    }

    if bytes.starts_with(b"\xff\xd8\xff") {
        return Ok(MediaImageFormat::Jpeg);
    }

    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Ok(MediaImageFormat::Gif);
    }

    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Ok(MediaImageFormat::Webp);
    }

    Err(AppError::validation(
        field,
        ValidationCode::InvalidImageFormat,
        "Unsupported image format. Only PNG, JPEG, GIF, and WebP are supported.",
    ))
}

fn png_has_animation_chunk(bytes: &[u8]) -> Option<bool> {
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return None;
    }
    let mut offset = 8usize;
    let mut seen_ihdr = false;
    let mut chunk_count = 0usize;
    while offset.checked_add(12)? <= bytes.len() && chunk_count < MAX_PNG_HEADER_CHUNKS {
        chunk_count += 1;
        let len = u32::from_be_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ]) as usize;
        let chunk_type = &bytes[offset + 4..offset + 8];
        let data_end = offset.checked_add(8)?.checked_add(len)?;
        let next_offset = data_end.checked_add(4)?;
        if next_offset > bytes.len() {
            return None;
        }
        if !seen_ihdr {
            if chunk_type != b"IHDR" || len < 13 {
                return None;
            }
            seen_ihdr = true;
        } else {
            if chunk_type == b"acTL" {
                return Some(true);
            }
            if chunk_type == b"IDAT" || chunk_type == b"IEND" {
                return Some(false);
            }
        }
        offset = next_offset;
    }
    None
}

fn strict_decode_limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_UPLOAD_DIMENSION);
    limits.max_image_height = Some(MAX_IMAGE_UPLOAD_DIMENSION);
    limits.max_alloc = Some(MAX_IMAGE_DECODE_ALLOC_BYTES);
    limits
}

fn check_dimensions(field: &str, width: u32, height: u32) -> Result<(), AppError> {
    if width == 0
        || height == 0
        || width > MAX_IMAGE_UPLOAD_DIMENSION
        || height > MAX_IMAGE_UPLOAD_DIMENSION
    {
        return Err(AppError::validation(
            field,
            ValidationCode::ImageDimensionsOutOfRange,
            format!(
                "Image dimensions must be between 1x1 and {}x{} pixels.",
                MAX_IMAGE_UPLOAD_DIMENSION, MAX_IMAGE_UPLOAD_DIMENSION
            ),
        ));
    }
    let rgba_bytes = u64::from(width)
        .saturating_mul(u64::from(height))
        .saturating_mul(4);
    if rgba_bytes > MAX_IMAGE_DECODE_ALLOC_BYTES {
        return Err(AppError::validation(
            field,
            ValidationCode::ImageDimensionsOutOfRange,
            "Image pixel dimensions exceed safety limits.",
        ));
    }
    Ok(())
}

fn decode_static_image(
    field: &str,
    bytes: &[u8],
    format: MediaImageFormat,
) -> Result<DynamicImage, AppError> {
    let img_fmt = match format {
        MediaImageFormat::Png => ImageFormat::Png,
        MediaImageFormat::Jpeg => ImageFormat::Jpeg,
        MediaImageFormat::Gif => ImageFormat::Gif,
        MediaImageFormat::Webp => ImageFormat::WebP,
    };

    let mut dim_reader = ImageReader::with_format(Cursor::new(bytes), img_fmt);
    dim_reader.limits(strict_decode_limits());
    let (width, height) = dim_reader.into_dimensions().map_err(|_| {
        AppError::validation(
            field,
            ValidationCode::InvalidImageFormat,
            "Corrupt or unreadable image header.",
        )
    })?;
    check_dimensions(field, width, height)?;

    let mut decoder = ImageReader::with_format(Cursor::new(bytes), img_fmt)
        .into_decoder()
        .map_err(|_| {
            AppError::validation(
                field,
                ValidationCode::InvalidImageFormat,
                "Failed to initialize image decoder.",
            )
        })?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(decoder).map_err(|_| {
        AppError::validation(
            field,
            ValidationCode::InvalidImageFormat,
            "Corrupt or invalid image data.",
        )
    })?;
    img.apply_orientation(orientation);
    Ok(img)
}

fn decode_gif_first_frame(
    field: &str,
    bytes: &[u8],
) -> Result<(DynamicImage, bool, u32, u32), AppError> {
    let mut decoder = GifDecoder::new(Cursor::new(bytes)).map_err(|_| {
        AppError::validation(
            field,
            ValidationCode::InvalidImageFormat,
            "Invalid GIF image header.",
        )
    })?;
    let (width, height) = decoder.dimensions();
    check_dimensions(field, width, height)?;
    decoder.set_limits(strict_decode_limits()).map_err(|_| {
        AppError::validation(
            field,
            ValidationCode::ImageDimensionsOutOfRange,
            "GIF image exceeds safety limits.",
        )
    })?;

    let mut frames = decoder.into_frames();
    let first = match frames.next() {
        Some(Ok(frame)) => frame,
        _ => {
            return Err(AppError::validation(
                field,
                ValidationCode::InvalidImageFormat,
                "GIF contains no readable frames.",
            ));
        }
    };
    let animated = match frames.next() {
        Some(Ok(_)) => true,
        Some(Err(_)) => {
            return Err(AppError::validation(
                field,
                ValidationCode::InvalidImageFormat,
                "GIF contains a corrupt animation frame.",
            ));
        }
        None => false,
    };

    Ok((
        DynamicImage::ImageRgba8(first.into_buffer()),
        animated,
        width,
        height,
    ))
}

fn decode_webp_first_frame(
    field: &str,
    bytes: &[u8],
) -> Result<(DynamicImage, bool, u32, u32), AppError> {
    let mut decoder = WebPDecoder::new(Cursor::new(bytes)).map_err(|_| {
        AppError::validation(
            field,
            ValidationCode::InvalidImageFormat,
            "Invalid WebP image header.",
        )
    })?;
    let (width, height) = decoder.dimensions();
    check_dimensions(field, width, height)?;
    let animated = decoder.has_animation();
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);

    let mut img = if animated {
        let mut frames = decoder.into_frames();
        let first = match frames.next() {
            Some(Ok(frame)) => frame,
            _ => {
                return Err(AppError::validation(
                    field,
                    ValidationCode::InvalidImageFormat,
                    "Animated WebP contains no readable frames.",
                ));
            }
        };
        DynamicImage::ImageRgba8(first.into_buffer())
    } else {
        DynamicImage::from_decoder(decoder).map_err(|_| {
            AppError::validation(
                field,
                ValidationCode::InvalidImageFormat,
                "Corrupt or invalid WebP image data.",
            )
        })?
    };
    img.apply_orientation(orientation);
    Ok((img, animated, width, height))
}

fn extract_dominant_color(img: &DynamicImage) -> u32 {
    let thumb = img.thumbnail(16, 16).to_rgba8();
    let mut r_sum: u64 = 0;
    let mut g_sum: u64 = 0;
    let mut b_sum: u64 = 0;
    let mut weight_sum: u64 = 0;

    for px in thumb.pixels() {
        let [r, g, b, a] = px.0;
        if a < 64 {
            continue;
        }
        let max_c = r.max(g).max(b) as u64;
        let min_c = r.min(g).min(b) as u64;
        let saturation_boost = 1 + (max_c.saturating_sub(min_c)) / 32;
        let w = (u64::from(a) / 64).saturating_mul(saturation_boost);
        r_sum += u64::from(r) * w;
        g_sum += u64::from(g) * w;
        b_sum += u64::from(b) * w;
        weight_sum += w;
    }

    if weight_sum == 0 {
        return 0x5865F2;
    }

    let r = ((r_sum / weight_sum).min(255)) as u32;
    let g = ((g_sum / weight_sum).min(255)) as u32;
    let b = ((b_sum / weight_sum).min(255)) as u32;
    (r << 16) | (g << 8) | b
}

fn hashed_owner_path(
    root: &Path,
    subdir: &str,
    field: &'static str,
    owner_id: &str,
    storage_hash: &str,
) -> Result<PathBuf, AppError> {
    validate_snowflake(field, owner_id)?;
    if !is_valid_storage_hash(storage_hash) {
        return Err(AppError::not_found());
    }
    Ok(root.join(subdir).join(owner_id).join(storage_hash))
}

pub fn storage_path(media_dir: &str, target: &MediaStorageTarget<'_>) -> Result<PathBuf, AppError> {
    let root = Path::new(media_dir);
    match target {
        MediaStorageTarget::Avatar {
            user_id,
            storage_hash,
        } => hashed_owner_path(root, "avatars", "user_id", user_id, storage_hash),
        MediaStorageTarget::Banner {
            owner_id,
            storage_hash,
        } => hashed_owner_path(root, "banners", "owner_id", owner_id, storage_hash),
        MediaStorageTarget::Icon {
            guild_id,
            storage_hash,
        } => hashed_owner_path(root, "icons", "guild_id", guild_id, storage_hash),
        MediaStorageTarget::Splash {
            guild_id,
            storage_hash,
        } => hashed_owner_path(root, "splashes", "guild_id", guild_id, storage_hash),
        MediaStorageTarget::EmbedSplash {
            guild_id,
            storage_hash,
        } => hashed_owner_path(root, "embed-splashes", "guild_id", guild_id, storage_hash),
        MediaStorageTarget::RoleIcon {
            role_id,
            storage_hash,
        } => hashed_owner_path(root, "role-icons", "role_id", role_id, storage_hash),
        MediaStorageTarget::MemberAvatar {
            guild_id,
            user_id,
            storage_hash,
        } => {
            validate_snowflake("guild_id", guild_id)?;
            validate_snowflake("user_id", user_id)?;
            if !is_valid_storage_hash(storage_hash) {
                return Err(AppError::not_found());
            }
            Ok(root
                .join("guilds")
                .join(guild_id)
                .join("users")
                .join(user_id)
                .join("avatars")
                .join(storage_hash))
        }
        MediaStorageTarget::MemberBanner {
            guild_id,
            user_id,
            storage_hash,
        } => {
            validate_snowflake("guild_id", guild_id)?;
            validate_snowflake("user_id", user_id)?;
            if !is_valid_storage_hash(storage_hash) {
                return Err(AppError::not_found());
            }
            Ok(root
                .join("guilds")
                .join(guild_id)
                .join("users")
                .join(user_id)
                .join("banners")
                .join(storage_hash))
        }
        MediaStorageTarget::Emoji { emoji_id } => {
            validate_snowflake("emoji_id", emoji_id)?;
            Ok(root.join("emojis").join(emoji_id))
        }
        MediaStorageTarget::Sticker { sticker_id } => {
            validate_snowflake("sticker_id", sticker_id)?;
            Ok(root.join("stickers").join(sticker_id))
        }
        MediaStorageTarget::Attachment {
            channel_id,
            attachment_id,
        } => {
            validate_snowflake("channel_id", channel_id)?;
            validate_snowflake("attachment_id", attachment_id)?;
            Ok(root
                .join("attachments")
                .join(channel_id)
                .join(attachment_id))
        }
    }
}

/// Atomically writes `bytes` for `target`. Returns `Ok(true)` if a new file was written, or
/// `Ok(false)` if an identical content-addressed file already existed on disk.
pub async fn write_media_file(
    media_dir: &str,
    target: &MediaStorageTarget<'_>,
    bytes: Arc<[u8]>,
) -> Result<bool, AppError> {
    let path = storage_path(media_dir, target)?;
    let _permit = MEDIA_CPU_SEMAPHORE
        .acquire()
        .await
        .map_err(|_| AppError::internal("Media semaphore closed"))?;

    tokio::task::spawn_blocking(move || write_file_atomic(&path, &bytes))
        .await
        .map_err(|err| AppError::internal(format!("Media write task panicked: {err}")))?
}

fn write_file_atomic(path: &Path, bytes: &[u8]) -> Result<bool, AppError> {
    if path.exists() {
        return Ok(false);
    }
    let parent = path
        .parent()
        .ok_or_else(|| AppError::internal("Invalid media path without parent directory"))?;
    std::fs::create_dir_all(parent)
        .map_err(|err| AppError::internal(format!("Failed to create media dir: {err}")))?;

    let tmp_name = format!(
        ".{}.{}.tmp",
        path.file_name().and_then(|s| s.to_str()).unwrap_or("asset"),
        uuid::Uuid::new_v4()
    );
    let tmp_path = parent.join(tmp_name);

    if let Err(err) = std::fs::write(&tmp_path, bytes) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(AppError::internal(format!(
            "Failed to write temporary media file: {err}"
        )));
    }
    if let Err(err) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(AppError::internal(format!(
            "Failed to finalize media file: {err}"
        )));
    }
    Ok(true)
}

pub async fn remove_file_best_effort(
    media_dir: &str,
    target: &MediaStorageTarget<'_>,
) -> RemovedDiskStats {
    let Ok(path) = storage_path(media_dir, target) else {
        return RemovedDiskStats::default();
    };
    tokio::task::spawn_blocking(move || remove_file_counted(&path))
        .await
        .unwrap_or_default()
}

pub async fn delete_asset_file_if_replaced(
    media_dir: &str,
    old_target: Option<MediaStorageTarget<'_>>,
    old_hash: Option<&str>,
    new_hash: Option<&str>,
) -> RemovedDiskStats {
    let Some(old_h) = old_hash else {
        return RemovedDiskStats::default();
    };
    if let Some(new_h) = new_hash
        && strip_animation_prefix(old_h) == strip_animation_prefix(new_h)
    {
        return RemovedDiskStats::default();
    }
    if let Some(target) = old_target {
        remove_file_best_effort(media_dir, &target).await
    } else {
        RemovedDiskStats::default()
    }
}

async fn clone_media_file_inner(
    src_path: PathBuf,
    dst_path: PathBuf,
    not_found_err: fn() -> AppError,
    source_label: &'static str,
) -> Result<(bool, Vec<u8>), AppError> {
    let _permit = MEDIA_CPU_SEMAPHORE
        .acquire()
        .await
        .map_err(|_| AppError::internal("Media semaphore closed"))?;

    tokio::task::spawn_blocking(move || {
        let bytes = std::fs::read(&src_path).map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                not_found_err()
            } else {
                AppError::internal(format!("Failed to read source {source_label} file: {err}"))
            }
        })?;
        let animated = match sniff_supported_format("source_id", &bytes)? {
            MediaImageFormat::Gif => decode_gif_first_frame("source_id", &bytes)?.1,
            MediaImageFormat::Webp => decode_webp_first_frame("source_id", &bytes)?.1,
            MediaImageFormat::Png | MediaImageFormat::Jpeg => false,
        };
        write_file_atomic(&dst_path, &bytes)?;
        Ok((animated, bytes))
    })
    .await
    .map_err(|err| AppError::internal(format!("Media clone task panicked: {err}")))?
}

pub async fn clone_emoji_file(
    media_dir: &str,
    src_emoji_id: &str,
    dst_emoji_id: &str,
) -> Result<(bool, Vec<u8>), AppError> {
    let src_path = storage_path(
        media_dir,
        &MediaStorageTarget::Emoji {
            emoji_id: src_emoji_id,
        },
    )?;
    let dst_path = storage_path(
        media_dir,
        &MediaStorageTarget::Emoji {
            emoji_id: dst_emoji_id,
        },
    )?;
    clone_media_file_inner(src_path, dst_path, AppError::unknown_emoji, "emoji").await
}

pub async fn clone_sticker_file(
    media_dir: &str,
    src_sticker_id: &str,
    dst_sticker_id: &str,
) -> Result<(bool, Vec<u8>), AppError> {
    let src_path = storage_path(
        media_dir,
        &MediaStorageTarget::Sticker {
            sticker_id: src_sticker_id,
        },
    )?;
    let dst_path = storage_path(
        media_dir,
        &MediaStorageTarget::Sticker {
            sticker_id: dst_sticker_id,
        },
    )?;
    clone_media_file_inner(src_path, dst_path, AppError::unknown_sticker, "sticker").await
}

pub async fn clone_role_icon_file(
    media_dir: &str,
    src_role_id: &str,
    dst_role_id: &str,
    storage_hash: &str,
) -> Result<bool, AppError> {
    let src_path = storage_path(
        media_dir,
        &MediaStorageTarget::RoleIcon {
            role_id: src_role_id,
            storage_hash,
        },
    )?;
    let dst_path = storage_path(
        media_dir,
        &MediaStorageTarget::RoleIcon {
            role_id: dst_role_id,
            storage_hash,
        },
    )?;
    let _ = clone_media_file_inner(src_path, dst_path, AppError::not_found, "role icon").await?;
    Ok(true)
}

pub async fn delete_user_media_dir(
    media_dir: &str,
    user_id: &str,
    guild_ids: Vec<String>,
) -> RemovedDiskStats {
    if validate_snowflake("user_id", user_id).is_err() {
        return RemovedDiskStats::default();
    }
    let root = PathBuf::from(media_dir);
    let avatar_dir = root.join("avatars").join(user_id);
    let banner_dir = root.join("banners").join(user_id);
    let valid_guild_ids: Vec<String> = guild_ids
        .into_iter()
        .filter(|gid| validate_snowflake("guild_id", gid).is_ok())
        .collect();
    let uid = user_id.to_string();
    tokio::task::spawn_blocking(move || {
        let mut total = RemovedDiskStats::default();
        for dir in [avatar_dir, banner_dir] {
            let s = remove_dir_all_counted(&dir);
            total.files = total.files.saturating_add(s.files);
            total.bytes = total.bytes.saturating_add(s.bytes);
        }
        for gid in valid_guild_ids {
            let member_dir = root.join("guilds").join(gid).join("users").join(&uid);
            let s = remove_dir_all_counted(&member_dir);
            total.files = total.files.saturating_add(s.files);
            total.bytes = total.bytes.saturating_add(s.bytes);
        }
        total
    })
    .await
    .unwrap_or_default()
}

pub async fn delete_member_media_dir(
    media_dir: &str,
    guild_id: &str,
    user_id: &str,
) -> RemovedDiskStats {
    if validate_snowflake("guild_id", guild_id).is_err()
        || validate_snowflake("user_id", user_id).is_err()
    {
        return RemovedDiskStats::default();
    }
    let member_dir = Path::new(media_dir)
        .join("guilds")
        .join(guild_id)
        .join("users")
        .join(user_id);
    tokio::task::spawn_blocking(move || remove_dir_all_counted(&member_dir))
        .await
        .unwrap_or_default()
}

pub async fn delete_role_icon_dir(media_dir: &str, role_id: &str) -> RemovedDiskStats {
    if validate_snowflake("role_id", role_id).is_err() {
        return RemovedDiskStats::default();
    }
    let dir = Path::new(media_dir).join("role-icons").join(role_id);
    tokio::task::spawn_blocking(move || remove_dir_all_counted(&dir))
        .await
        .unwrap_or_default()
}

pub async fn delete_guild_media_assets(
    media_dir: &str,
    guild_id: &str,
    emoji_ids: Vec<String>,
    sticker_ids: Vec<String>,
    role_ids: Vec<String>,
    channel_ids: Vec<String>,
) -> RemovedDiskStats {
    if validate_snowflake("guild_id", guild_id).is_err() {
        return RemovedDiskStats::default();
    }
    let root = Path::new(media_dir);
    let icon_dir = root.join("icons").join(guild_id);
    let banner_dir = root.join("banners").join(guild_id);
    let splash_dir = root.join("splashes").join(guild_id);
    let embed_splash_dir = root.join("embed-splashes").join(guild_id);
    let guild_members_dir = root.join("guilds").join(guild_id);
    let emoji_root = root.join("emojis");
    let sticker_root = root.join("stickers");
    let role_icon_root = root.join("role-icons");
    let attachments_root = root.join("attachments");
    let valid_emoji_ids: HashSet<String> = emoji_ids
        .into_iter()
        .filter(|id| validate_snowflake("emoji_id", id).is_ok())
        .collect();
    let valid_sticker_ids: HashSet<String> = sticker_ids
        .into_iter()
        .filter(|id| validate_snowflake("sticker_id", id).is_ok())
        .collect();
    let valid_role_ids: HashSet<String> = role_ids
        .into_iter()
        .filter(|id| validate_snowflake("role_id", id).is_ok())
        .collect();
    let valid_channel_ids: HashSet<String> = channel_ids
        .into_iter()
        .filter(|id| validate_snowflake("channel_id", id).is_ok())
        .collect();

    tokio::task::spawn_blocking(move || {
        let mut total = RemovedDiskStats::default();
        for dir in [
            icon_dir,
            banner_dir,
            splash_dir,
            embed_splash_dir,
            guild_members_dir,
        ] {
            let s = remove_dir_all_counted(&dir);
            total.files = total.files.saturating_add(s.files);
            total.bytes = total.bytes.saturating_add(s.bytes);
        }
        for emoji_id in valid_emoji_ids {
            let s = remove_file_counted(&emoji_root.join(emoji_id));
            total.files = total.files.saturating_add(s.files);
            total.bytes = total.bytes.saturating_add(s.bytes);
        }
        for sticker_id in valid_sticker_ids {
            let s = remove_file_counted(&sticker_root.join(sticker_id));
            total.files = total.files.saturating_add(s.files);
            total.bytes = total.bytes.saturating_add(s.bytes);
        }
        for role_id in valid_role_ids {
            let s = remove_dir_all_counted(&role_icon_root.join(role_id));
            total.files = total.files.saturating_add(s.files);
            total.bytes = total.bytes.saturating_add(s.bytes);
        }
        for channel_id in valid_channel_ids {
            let s = remove_dir_all_counted(&attachments_root.join(channel_id));
            total.files = total.files.saturating_add(s.files);
            total.bytes = total.bytes.saturating_add(s.bytes);
        }
        total
    })
    .await
    .unwrap_or_default()
}

pub async fn delete_attachment_files(
    media_dir: &str,
    targets: Vec<(String, String)>,
) -> RemovedDiskStats {
    let valid_paths: Vec<PathBuf> = targets
        .into_iter()
        .filter_map(|(channel_id, attachment_id)| {
            storage_path(
                media_dir,
                &MediaStorageTarget::Attachment {
                    channel_id: &channel_id,
                    attachment_id: &attachment_id,
                },
            )
            .ok()
        })
        .collect();
    if valid_paths.is_empty() {
        return RemovedDiskStats::default();
    }
    tokio::task::spawn_blocking(move || {
        let mut total = RemovedDiskStats::default();
        for path in valid_paths {
            let s = remove_file_counted(&path);
            total.files = total.files.saturating_add(s.files);
            total.bytes = total.bytes.saturating_add(s.bytes);
        }
        total
    })
    .await
    .unwrap_or_default()
}

pub async fn delete_channel_attachments_dirs(
    media_dir: &str,
    channel_ids: Vec<String>,
) -> RemovedDiskStats {
    let valid_dirs: Vec<PathBuf> = channel_ids
        .into_iter()
        .filter(|cid| validate_snowflake("channel_id", cid).is_ok())
        .map(|cid| Path::new(media_dir).join("attachments").join(cid))
        .collect();
    if valid_dirs.is_empty() {
        return RemovedDiskStats::default();
    }
    tokio::task::spawn_blocking(move || {
        let mut total = RemovedDiskStats::default();
        for dir in valid_dirs {
            let s = remove_dir_all_counted(&dir);
            total.files = total.files.saturating_add(s.files);
            total.bytes = total.bytes.saturating_add(s.bytes);
        }
        total
    })
    .await
    .unwrap_or_default()
}

pub async fn delete_emoji_file(media_dir: &str, emoji_id: &str) -> RemovedDiskStats {
    remove_file_best_effort(media_dir, &MediaStorageTarget::Emoji { emoji_id }).await
}

pub async fn delete_sticker_file(media_dir: &str, sticker_id: &str) -> RemovedDiskStats {
    remove_file_best_effort(media_dir, &MediaStorageTarget::Sticker { sticker_id }).await
}

pub async fn serve_media(
    media_dir: &str,
    kind: MediaAssetKind,
    target: &MediaStorageTarget<'_>,
    opts: MediaTransformOptions,
) -> Result<ServedMedia, AppError> {
    let path = storage_path(media_dir, target)?;
    let _permit = MEDIA_CPU_SEMAPHORE
        .acquire()
        .await
        .map_err(|_| AppError::internal("Media semaphore closed"))?;

    tokio::task::spawn_blocking(move || serve_media_sync(&path, kind, opts))
        .await
        .map_err(|err| AppError::internal(format!("Media transform task panicked: {err}")))?
}

/// Transforms already-buffered image bytes (PNG/JPEG/GIF/WebP) using the bounded media CPU semaphore.
pub async fn transform_media_bytes(
    bytes: Vec<u8>,
    kind: MediaAssetKind,
    opts: MediaTransformOptions,
) -> Result<ServedMedia, AppError> {
    let _permit = MEDIA_CPU_SEMAPHORE
        .acquire()
        .await
        .map_err(|_| AppError::internal("Media semaphore closed"))?;

    tokio::task::spawn_blocking(move || serve_media_bytes_sync(bytes, kind, opts))
        .await
        .map_err(|err| AppError::internal(format!("Media transform task panicked: {err}")))?
}

/// Probes buffered image bytes for `(format, width, height, animated)` under bounded decode limits.
pub async fn probe_image_bytes(bytes: Vec<u8>) -> Option<(MediaImageFormat, u32, u32, bool)> {
    const MAX_HEADER_DIM: u32 = 16_384;
    const MAX_ANIMATION_PROBE_BYTES: usize = 16 * 1024 * 1024;
    if bytes.is_empty() || bytes.len() > MAX_ANIMATION_PROBE_BYTES {
        return None;
    }
    let _permit = MEDIA_CPU_SEMAPHORE.acquire().await.ok()?;
    tokio::task::spawn_blocking(move || {
        let format = sniff_image_format_bytes(&bytes)?;
        let img_fmt = match format {
            MediaImageFormat::Png => ImageFormat::Png,
            MediaImageFormat::Jpeg => ImageFormat::Jpeg,
            MediaImageFormat::Gif => ImageFormat::Gif,
            MediaImageFormat::Webp => ImageFormat::WebP,
        };

        let mut reader = ImageReader::new(Cursor::new(&bytes));
        reader.set_format(img_fmt);
        let mut limits = Limits::default();
        limits.max_image_width = Some(MAX_HEADER_DIM);
        limits.max_image_height = Some(MAX_HEADER_DIM);
        limits.max_alloc = Some(MAX_IMAGE_DECODE_ALLOC_BYTES);
        reader.limits(limits);

        let (raw_w, raw_h) = reader.into_dimensions().ok()?;
        if raw_w == 0 || raw_h == 0 {
            return None;
        }

        let (width, height) = if matches!(format, MediaImageFormat::Jpeg | MediaImageFormat::Webp)
            && let Ok(mut dec) = {
                let mut r = ImageReader::new(Cursor::new(&bytes));
                r.set_format(img_fmt);
                r.into_decoder()
            } {
            match dec.orientation().unwrap_or(Orientation::NoTransforms) {
                Orientation::Rotate90
                | Orientation::Rotate270
                | Orientation::Rotate90FlipH
                | Orientation::Rotate270FlipH => (raw_h, raw_w),
                _ => (raw_w, raw_h),
            }
        } else {
            (raw_w, raw_h)
        };

        let animated = match format {
            MediaImageFormat::Png | MediaImageFormat::Jpeg => false,
            MediaImageFormat::Gif => GifDecoder::new(Cursor::new(&bytes))
                .ok()
                .map(|dec| {
                    let mut frames = dec.into_frames();
                    let _ = frames.next();
                    matches!(frames.next(), Some(Ok(_)))
                })
                .unwrap_or(false),
            MediaImageFormat::Webp => WebPDecoder::new(Cursor::new(&bytes))
                .ok()
                .map(|dec| dec.has_animation())
                .unwrap_or(false),
        };

        Some((format, width, height, animated))
    })
    .await
    .ok()
    .flatten()
}

fn clamp_dim(kind: MediaAssetKind, raw: u32) -> u32 {
    raw.clamp(MEDIA_MIN_LADDER_SIZE, kind.max_dimension())
}

fn resolve_target_bounds(
    kind: MediaAssetKind,
    src_w: u32,
    src_h: u32,
    opts: &MediaTransformOptions,
) -> Option<(u32, u32)> {
    let (req_w, req_h) = match (opts.size, opts.width, opts.height) {
        (Some(s), _, _) => {
            let clamped = clamp_dim(kind, s);
            (clamped, clamped)
        }
        (None, Some(w), Some(h)) => (clamp_dim(kind, w), clamp_dim(kind, h)),
        (None, Some(w), None) => {
            let cw = clamp_dim(kind, w);
            (cw, kind.max_dimension())
        }
        (None, None, Some(h)) => {
            let ch = clamp_dim(kind, h);
            (kind.max_dimension(), ch)
        }
        (None, None, None) => return None,
    };

    if src_w <= req_w && src_h <= req_h {
        None
    } else {
        Some((req_w, req_h))
    }
}

fn serve_media_sync(
    path: &Path,
    kind: MediaAssetKind,
    opts: MediaTransformOptions,
) -> Result<ServedMedia, AppError> {
    let bytes = std::fs::read(path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            AppError::not_found()
        } else {
            AppError::internal(format!("Failed to read media file: {err}"))
        }
    })?;
    serve_media_bytes_sync(bytes, kind, opts)
}

fn serve_media_bytes_sync(
    bytes: Vec<u8>,
    kind: MediaAssetKind,
    opts: MediaTransformOptions,
) -> Result<ServedMedia, AppError> {
    let src_format = sniff_supported_format("media", &bytes).map_err(|_| AppError::not_found())?;

    let (first_frame, src_animated, src_w, src_h) = match src_format {
        MediaImageFormat::Png | MediaImageFormat::Jpeg => {
            let img = decode_static_image("media", &bytes, src_format)?;
            let (w, h) = (img.width(), img.height());
            (img, false, w, h)
        }
        MediaImageFormat::Gif => decode_gif_first_frame("media", &bytes)?,
        MediaImageFormat::Webp => decode_webp_first_frame("media", &bytes)?,
    };

    let target_bounds = resolve_target_bounds(kind, src_w, src_h, &opts);
    let out_format = opts.format.unwrap_or(src_format);

    if src_animated && opts.animated {
        if src_format == MediaImageFormat::Webp {
            return Ok(ServedMedia {
                etag: compute_etag(&bytes),
                bytes,
                mime: MediaImageFormat::Webp.mime_type(),
                extension: MediaImageFormat::Webp.extension(),
            });
        }
        if src_format == MediaImageFormat::Gif {
            if let Some((max_w, max_h)) = target_bounds
                && u64::from(src_w).saturating_mul(u64::from(src_h)) <= MAX_GIF_RESIZE_SOURCE_PIXELS
                && let Some(resized_gif) = try_resize_animated_gif(&bytes, max_w, max_h)
            {
                return Ok(ServedMedia {
                    etag: compute_etag(&resized_gif),
                    bytes: resized_gif,
                    mime: MediaImageFormat::Gif.mime_type(),
                    extension: MediaImageFormat::Gif.extension(),
                });
            }
            return Ok(ServedMedia {
                etag: compute_etag(&bytes),
                bytes,
                mime: MediaImageFormat::Gif.mime_type(),
                extension: MediaImageFormat::Gif.extension(),
            });
        }
    }

    if !src_animated && out_format == src_format && target_bounds.is_none() {
        return Ok(ServedMedia {
            etag: compute_etag(&bytes),
            bytes,
            mime: out_format.mime_type(),
            extension: out_format.extension(),
        });
    }

    let final_img = match target_bounds {
        Some((max_w, max_h)) => first_frame.resize(max_w, max_h, FilterType::Lanczos3),
        None => first_frame,
    };

    let out_bytes = encode_static_image(&final_img, out_format, opts.quality.unwrap_or(85))?;
    Ok(ServedMedia {
        etag: compute_etag(&out_bytes),
        bytes: out_bytes,
        mime: out_format.mime_type(),
        extension: out_format.extension(),
    })
}

fn try_resize_animated_gif(bytes: &[u8], max_w: u32, max_h: u32) -> Option<Vec<u8>> {
    let mut decoder = GifDecoder::new(Cursor::new(bytes)).ok()?;
    decoder.set_limits(strict_decode_limits()).ok()?;
    let mut frames = Vec::new();
    for frame_res in decoder.into_frames() {
        if frames.len() >= GIF_RESIZE_FRAME_CAP.min(MAX_ANIMATED_GIF_RESIZE_FRAMES) {
            return None;
        }
        let frame = frame_res.ok()?;
        let delay = frame.delay();
        let left = frame.left();
        let top = frame.top();
        let _ = (left, top);
        let resized = DynamicImage::ImageRgba8(frame.into_buffer())
            .resize(max_w, max_h, FilterType::Triangle)
            .to_rgba8();
        frames.push(Frame::from_parts(resized, 0, 0, delay));
    }
    if frames.is_empty() {
        return None;
    }

    let mut out = Vec::new();
    {
        let mut encoder = GifEncoder::new_with_speed(&mut out, 10);
        encoder.set_repeat(Repeat::Infinite).ok()?;
        encoder.encode_frames(frames).ok()?;
    }
    Some(out)
}

fn encode_static_image(
    img: &DynamicImage,
    format: MediaImageFormat,
    quality: u8,
) -> Result<Vec<u8>, AppError> {
    let mut out = Vec::new();
    match format {
        MediaImageFormat::Webp => {
            let rgba = img.to_rgba8();
            WebPEncoder::new_lossless(&mut out)
                .encode(
                    rgba.as_raw(),
                    rgba.width(),
                    rgba.height(),
                    image::ExtendedColorType::Rgba8,
                )
                .map_err(|err| AppError::internal(format!("Failed to encode WebP: {err}")))?;
        }
        MediaImageFormat::Png => {
            img.write_with_encoder(PngEncoder::new(&mut out))
                .map_err(|err| AppError::internal(format!("Failed to encode PNG: {err}")))?;
        }
        MediaImageFormat::Jpeg => {
            let rgb = img.to_rgb8();
            let q = quality.clamp(10, 100);
            JpegEncoder::new_with_quality(&mut out, q)
                .encode(
                    rgb.as_raw(),
                    rgb.width(),
                    rgb.height(),
                    image::ExtendedColorType::Rgb8,
                )
                .map_err(|err| AppError::internal(format!("Failed to encode JPEG: {err}")))?;
        }
        MediaImageFormat::Gif => {
            let rgba = img.to_rgba8();
            GifEncoder::new_with_speed(&mut out, 10)
                .encode_frame(Frame::new(rgba))
                .map_err(|err| AppError::internal(format!("Failed to encode GIF: {err}")))?;
        }
    }
    Ok(out)
}

fn compute_etag(bytes: &[u8]) -> String {
    let digest: [u8; 16] = Md5::digest(bytes).into();
    let mut hex = String::with_capacity(34);
    hex.push('"');
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{b:02x}");
    }
    hex.push('"');
    hex
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_png_bytes(width: u32, height: u32) -> Vec<u8> {
        let img = DynamicImage::new_rgba8(width, height);
        let mut out = Vec::new();
        img.write_with_encoder(PngEncoder::new(&mut out)).unwrap();
        out
    }

    fn tiny_animated_gif_bytes() -> Vec<u8> {
        let f1 = Frame::new(image::RgbaImage::from_pixel(
            4,
            4,
            image::Rgba([255, 0, 0, 255]),
        ));
        let f2 = Frame::new(image::RgbaImage::from_pixel(
            4,
            4,
            image::Rgba([0, 255, 0, 255]),
        ));
        let mut out = Vec::new();
        {
            let mut enc = GifEncoder::new_with_speed(&mut out, 10);
            enc.set_repeat(Repeat::Infinite).unwrap();
            enc.encode_frames([f1, f2]).unwrap();
        }
        out
    }

    #[test]
    fn decodes_valid_png_and_computes_hash() {
        let png = tiny_png_bytes(16, 16);
        let data_uri = format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&png)
        );
        let decoded =
            decode_and_validate_upload_sync("avatar", &data_uri, MediaUploadKind::Avatar).unwrap();
        assert_eq!(decoded.format, MediaImageFormat::Png);
        assert!(!decoded.animated);
        assert_eq!(decoded.width, 16);
        assert_eq!(decoded.height, 16);
        assert_eq!(decoded.asset_hash.len(), 8);
        assert_eq!(decoded.asset_hash, decoded.storage_hash);
        assert!(is_valid_asset_hash(&decoded.asset_hash));
        assert!(!decoded.bytes.is_empty());
    }

    #[test]
    fn detects_animated_gif_with_a_prefix() {
        let gif = tiny_animated_gif_bytes();
        let b64 = base64::engine::general_purpose::STANDARD.encode(&gif);
        let decoded =
            decode_and_validate_upload_sync("emoji", &b64, MediaUploadKind::Emoji).unwrap();
        assert_eq!(decoded.format, MediaImageFormat::Gif);
        assert!(decoded.animated);
        assert!(decoded.asset_hash.starts_with("a_"));
        assert_eq!(decoded.asset_hash.len(), 10);
        assert_eq!(decoded.storage_hash.len(), 8);
        assert!(is_valid_asset_hash(&decoded.asset_hash));
        assert!(decoded.dominant_color <= 0x00FF_FFFF);
    }

    #[test]
    fn rejects_svg_apng_and_oversized_dimensions() {
        let svg_b64 = format!(
            "data:image/svg+xml;base64,{}",
            base64::engine::general_purpose::STANDARD
                .encode(b"<svg xmlns='http://www.w3.org/2000/svg'/>")
        );
        assert!(
            decode_and_validate_upload_sync("avatar", &svg_b64, MediaUploadKind::Avatar).is_err()
        );

        let mut apng = tiny_png_bytes(4, 4);
        // Inject minimal valid acTL chunk right after IHDR (byte offset 33 = 8 sig + 25 IHDR).
        let mut actl = Vec::new();
        actl.extend_from_slice(&8u32.to_be_bytes());
        actl.extend_from_slice(b"acTL");
        actl.extend_from_slice(&2u32.to_be_bytes());
        actl.extend_from_slice(&0u32.to_be_bytes());
        actl.extend_from_slice(&0u32.to_be_bytes()); // CRC dummy (chunk parser validates structure before decode)
        apng.splice(33..33, actl);
        assert!(png_has_animation_chunk(&apng) == Some(true));
        let apng_b64 = base64::engine::general_purpose::STANDARD.encode(&apng);
        assert!(
            decode_and_validate_upload_sync("emoji", &apng_b64, MediaUploadKind::Emoji).is_err()
        );

        // Fake PNG claiming 20000x20000 dimensions in IHDR.
        let mut bomb = tiny_png_bytes(4, 4);
        bomb[16..20].copy_from_slice(&20_000u32.to_be_bytes());
        bomb[20..24].copy_from_slice(&20_000u32.to_be_bytes());
        let bomb_b64 = base64::engine::general_purpose::STANDARD.encode(&bomb);
        assert!(
            decode_and_validate_upload_sync("avatar", &bomb_b64, MediaUploadKind::Avatar).is_err()
        );
    }

    #[test]
    fn serve_media_flattens_animated_gif_when_animated_false() {
        let gif = tiny_animated_gif_bytes();
        let tmp = std::env::temp_dir().join(format!("rigel_media_test_{}", uuid::Uuid::new_v4()));
        let file_path = tmp.join("avatars/12345678901234567/deadbeef");
        write_file_atomic(&file_path, &gif).unwrap();

        let served_static = serve_media_sync(
            &file_path,
            MediaAssetKind::Avatar,
            MediaTransformOptions {
                size: Some(64),
                width: None,
                height: None,
                format: Some(MediaImageFormat::Webp),
                quality: None,
                animated: false,
            },
        )
        .unwrap();
        assert_eq!(served_static.mime, "image/webp");
        let dec = WebPDecoder::new(Cursor::new(&served_static.bytes)).unwrap();
        assert!(!dec.has_animation());

        let served_anim = serve_media_sync(
            &file_path,
            MediaAssetKind::Avatar,
            MediaTransformOptions {
                size: Some(64),
                width: None,
                height: None,
                format: Some(MediaImageFormat::Webp),
                quality: None,
                animated: true,
            },
        )
        .unwrap();
        assert_eq!(served_anim.mime, "image/gif");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn disabled_uploads_reject_new_payloads_while_allowing_clear() {
        assert!(ensure_uploads_enabled(true, "image").is_ok());
        assert!(ensure_uploads_enabled(false, "image").is_err());

        let upload = Some(Some("data:image/png;base64,AAA".to_string()));
        assert!(ensure_patch_upload_allowed(true, "avatar", &upload).is_ok());
        assert!(ensure_patch_upload_allowed(false, "avatar", &upload).is_err());

        assert!(ensure_patch_upload_allowed(false, "avatar", &None).is_ok());
        assert!(ensure_patch_upload_allowed(false, "avatar", &Some(None)).is_ok());
        assert!(
            ensure_patch_upload_allowed(false, "avatar", &Some(Some("  ".to_string()))).is_ok()
        );
    }

    #[test]
    fn validates_and_stores_role_icons_stickers_splashes_and_member_media() {
        let gif_b64 = base64::engine::general_purpose::STANDARD.encode(tiny_animated_gif_bytes());
        assert!(
            decode_and_validate_upload_sync("icon", &gif_b64, MediaUploadKind::RoleIcon).is_err()
        );

        let mut png_128 = Vec::new();
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            128,
            128,
            image::Rgba([20, 120, 220, 255]),
        ))
        .write_to(&mut Cursor::new(&mut png_128), image::ImageFormat::Png)
        .unwrap();
        let png_128_b64 = base64::engine::general_purpose::STANDARD.encode(&png_128);

        let role_decoded =
            decode_and_validate_upload_sync("icon", &png_128_b64, MediaUploadKind::RoleIcon)
                .unwrap();
        assert!(!role_decoded.animated);

        let sticker_decoded =
            decode_and_validate_upload_sync("image", &gif_b64, MediaUploadKind::Sticker).unwrap();
        assert!(sticker_decoded.animated);
        assert!(sticker_decoded.width <= MEDIA_STICKER_MAX_DIMENSION);
        assert!(sticker_decoded.height <= MEDIA_STICKER_MAX_DIMENSION);

        let member_av =
            decode_and_validate_upload_sync("avatar", &gif_b64, MediaUploadKind::MemberAvatar)
                .unwrap();
        assert!(member_av.animated);

        let mut banner_480 = Vec::new();
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            480,
            270,
            image::Rgba([10, 40, 90, 255]),
        ))
        .write_to(&mut Cursor::new(&mut banner_480), image::ImageFormat::Png)
        .unwrap();
        let banner_b64 = base64::engine::general_purpose::STANDARD.encode(&banner_480);

        let splash =
            decode_and_validate_upload_sync("splash", &banner_b64, MediaUploadKind::GuildSplash)
                .unwrap();
        assert_eq!((splash.width, splash.height), (480, 270));
        let embed_splash = decode_and_validate_upload_sync(
            "embed_splash",
            &banner_b64,
            MediaUploadKind::GuildEmbedSplash,
        )
        .unwrap();
        assert_eq!((embed_splash.width, embed_splash.height), (480, 270));

        let tmp = std::env::temp_dir().join(format!("rigel_new_media_{}", uuid::Uuid::new_v4()));
        let media_dir = tmp.to_string_lossy().into_owned();
        ensure_media_dirs(&media_dir).unwrap();
        assert_eq!(std::fs::read_dir(tmp.join("tmp")).unwrap().count(), 0);

        let p_sticker = storage_path(
            &media_dir,
            &MediaStorageTarget::Sticker {
                sticker_id: "1489002177550843911",
            },
        )
        .unwrap();
        let p_member_av = storage_path(
            &media_dir,
            &MediaStorageTarget::MemberAvatar {
                guild_id: "1489002177550843907",
                user_id: "1489002177550843906",
                storage_hash: "0123abcd",
            },
        )
        .unwrap();
        assert!(p_sticker.ends_with("stickers/1489002177550843911"));
        assert!(
            p_member_av
                .ends_with("guilds/1489002177550843907/users/1489002177550843906/avatars/0123abcd")
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
