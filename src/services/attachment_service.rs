use std::collections::{HashMap, HashSet};
use std::path::Path;

use axum::http::StatusCode;
use sqlx::{MySql, QueryBuilder, Transaction};
use tokio::io::AsyncReadExt;

use crate::AppState;
use crate::constants::flags::{MessageAttachmentFlags, PermissionFlags};
use crate::constants::limits::{
    MAX_ATTACHMENT_DESCRIPTION_LENGTH, MAX_ATTACHMENT_FILENAME_LENGTH, MAX_ATTACHMENT_TITLE_LENGTH,
    MAX_MESSAGE_ATTACHMENTS,
};
use crate::error::{AppError, ValidationCode};
use crate::extractors::StagedAttachmentFile;
use crate::models::attachment::{
    AttachmentUploadMetaInput, MessageAttachment, MessageAttachmentRow,
};
use crate::services::entitlement_service;
use crate::services::media_service::{self, MediaStorageTarget};
use crate::utils::snowflake::DISCORD_SNOWFLAKE;
use crate::utils::validation::reject_control_chars;

#[derive(Debug, Clone)]
pub struct PreparedAttachment {
    pub id: String,
    pub channel_id: String,
    pub filename: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub content_type: Option<String>,
    pub content_hash: Option<String>,
    pub size: u64,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub flags: u32,
    pub duration: Option<f64>,
    pub waveform: Option<String>,
    pub nsfw: bool,
}

impl PreparedAttachment {
    pub fn into_attachment(self, public_http_url: &str) -> MessageAttachment {
        MessageAttachmentRow {
            id: self.id,
            message_id: String::new(),
            channel_id: self.channel_id,
            filename: self.filename,
            title: self.title,
            description: self.description,
            content_type: self.content_type,
            content_hash: self.content_hash,
            size: self.size,
            width: self.width,
            height: self.height,
            flags: self.flags,
            duration: self.duration,
            waveform: self.waveform,
            nsfw: self.nsfw,
        }
        .into_attachment(public_http_url)
    }
}

pub struct PreparedCreateAttachments {
    pub items: Vec<PreparedAttachment>,
    pub persisted_targets: Vec<(String, String)>,
}

pub enum EditAttachmentsPlan {
    Unchanged,
    Replaced {
        items: Vec<PreparedAttachment>,
        newly_persisted_targets: Vec<(String, String)>,
        removed_targets: Vec<(String, String)>,
    },
}

pub fn sanitize_attachment_filename(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let cleaned: String = base
        .trim()
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '/' | '\\' | '\0'))
        .collect();
    let trimmed = cleaned.trim_matches(|c: char| c.is_whitespace() || c == '.');
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return "attachment".to_string();
    }
    let truncated: String = trimmed
        .chars()
        .take(MAX_ATTACHMENT_FILENAME_LENGTH)
        .collect();
    if truncated.is_empty() || truncated == "." || truncated == ".." {
        "attachment".to_string()
    } else {
        truncated
    }
}

fn validate_optional_text_opt(
    field: &'static str,
    raw: Option<Option<String>>,
    max_len: usize,
    current: Option<String>,
) -> Result<Option<String>, AppError> {
    match raw {
        None => Ok(current),
        Some(None) => Ok(None),
        Some(Some(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            if trimmed.chars().count() > max_len {
                return Err(AppError::validation(
                    field,
                    ValidationCode::StringLengthInvalid,
                    format!("{field} must not exceed {max_len} characters."),
                ));
            }
            reject_control_chars(field, trimmed)?;
            Ok(Some(trimmed.to_string()))
        }
    }
}

fn validate_optional_waveform(
    raw: Option<Option<String>>,
    current: Option<String>,
) -> Result<Option<String>, AppError> {
    const MAX_WAVEFORM_LEN: usize = 4096;
    match raw {
        None => Ok(current),
        Some(None) => Ok(None),
        Some(Some(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            if trimmed.len() > MAX_WAVEFORM_LEN || trimmed.chars().any(char::is_control) {
                return Err(AppError::validation(
                    "attachments.waveform",
                    ValidationCode::InvalidFormat,
                    "Invalid attachment waveform.",
                ));
            }
            Ok(Some(trimmed.to_string()))
        }
    }
}

fn resolve_duration(
    duration: Option<f64>,
    duration_secs: Option<Option<f64>>,
    current: Option<f64>,
) -> Result<Option<f64>, AppError> {
    let resolved = match duration_secs {
        Some(opt) => opt,
        None => duration.or(current),
    };
    if let Some(d) = resolved
        && (!d.is_finite() || !(0.0..=86_400.0).contains(&d))
    {
        return Err(AppError::validation(
            "attachments.duration",
            ValidationCode::ValueMustBeIntegerInRange,
            "Invalid attachment duration.",
        ));
    }
    Ok(resolved)
}

fn is_valid_mime_token(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return false;
    }
    let Some((kind, sub)) = trimmed.split_once('/') else {
        return false;
    };
    !kind.is_empty()
        && !sub.is_empty()
        && !sub.contains('/')
        && kind
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'+'))
        && sub
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'+' | b'.'))
}

fn sanitize_declared_mime(raw: Option<&str>) -> Option<String> {
    let base = raw?.split(';').next()?.trim();
    if is_valid_mime_token(base) {
        Some(base.to_ascii_lowercase())
    } else {
        None
    }
}

fn is_active_web_markup(head: &[u8]) -> bool {
    let prefix = String::from_utf8_lossy(&head[..head.len().min(512)]);
    let lower = prefix
        .trim_start_matches(['\u{feff}', ' ', '\t', '\r', '\n'])
        .to_ascii_lowercase();
    lower.starts_with("<svg")
        || lower.starts_with("<!doctype html")
        || lower.starts_with("<html")
        || lower.starts_with("<script")
        || (lower.starts_with("<?xml") && lower.contains("<svg"))
}

fn sniff_mime_from_header_and_extension(
    head: &[u8],
    filename: &str,
    declared_mime: Option<&str>,
) -> (&'static str, bool, Option<String>) {
    if let Some(img_fmt) = media_service::sniff_image_format_bytes(head) {
        let mime = img_fmt.mime_type();
        return (mime, false, Some(mime.to_string()));
    }
    if head.starts_with(b"%PDF-") {
        return (
            "application/pdf",
            false,
            Some("application/pdf".to_string()),
        );
    }
    if head.starts_with(b"OggS") {
        return ("audio/ogg", false, Some("audio/ogg".to_string()));
    }
    if head.starts_with(b"fLaC") {
        return ("audio/flac", false, Some("audio/flac".to_string()));
    }
    if head.len() >= 12 && &head[..4] == b"RIFF" && &head[8..12] == b"WAVE" {
        return ("audio/wav", false, Some("audio/wav".to_string()));
    }
    if head.starts_with(b"ID3") || (head.len() >= 2 && head[0] == 0xFF && (head[1] & 0xE0) == 0xE0)
    {
        return ("audio/mpeg", false, Some("audio/mpeg".to_string()));
    }
    if head.len() >= 12 && &head[4..8] == b"ftyp" {
        let brand = &head[8..12];
        let mime = if brand == b"qt  " {
            "video/quicktime"
        } else {
            "video/mp4"
        };
        return (mime, false, Some(mime.to_string()));
    }
    if head.starts_with(b"\x1a\x45\xdf\xa3") {
        let mime = if filename.to_ascii_lowercase().ends_with(".weba") {
            "audio/webm"
        } else {
            "video/webm"
        };
        return (mime, false, Some(mime.to_string()));
    }
    if head.starts_with(b"PK\x03\x04") || head.starts_with(b"PK\x05\x06") {
        return (
            "application/zip",
            true,
            sanitize_declared_mime(declared_mime).or_else(|| Some("application/zip".to_string())),
        );
    }
    if head.starts_with(b"\x1f\x8b") {
        return (
            "application/gzip",
            true,
            Some("application/gzip".to_string()),
        );
    }

    let ext = filename
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase());
    let active_ext = matches!(
        ext.as_deref(),
        Some(
            "html"
                | "htm"
                | "xhtml"
                | "svg"
                | "svgz"
                | "js"
                | "mjs"
                | "xml"
                | "xsl"
                | "exe"
                | "dll"
                | "bat"
                | "cmd"
                | "sh"
        )
    );
    if active_ext || is_active_web_markup(head) {
        let display_mime = sanitize_declared_mime(declared_mime)
            .or_else(|| Some("application/octet-stream".to_string()));
        return ("application/octet-stream", true, display_mime);
    }

    let safe_text_ext = matches!(
        ext.as_deref(),
        Some(
            "txt"
                | "md"
                | "markdown"
                | "log"
                | "csv"
                | "json"
                | "yaml"
                | "yml"
                | "toml"
                | "rs"
                | "ts"
                | "py"
        )
    );
    if safe_text_ext && !head.contains(&0) {
        let display_mime = if ext.as_deref() == Some("txt") || ext.as_deref() == Some("log") {
            "text/plain".to_string()
        } else {
            sanitize_declared_mime(declared_mime).unwrap_or_else(|| "text/plain".to_string())
        };
        return ("text/plain; charset=utf-8", false, Some(display_mime));
    }

    let fallback_mime = sanitize_declared_mime(declared_mime).filter(|m| {
        !matches!(
            m.as_str(),
            "text/html"
                | "image/svg+xml"
                | "application/xhtml+xml"
                | "application/javascript"
                | "text/javascript"
                | "application/xml"
                | "text/xml"
        )
    });
    ("application/octet-stream", true, fallback_mime)
}

/// Inspect file header bytes on serve and determine `(content_type, force_attachment_download)`.
pub fn detect_serve_mime_and_disposition(head: &[u8], filename: &str) -> (&'static str, bool) {
    let (serve_mime, force_download, _) =
        sniff_mime_from_header_and_extension(head, filename, None);
    (serve_mime, force_download)
}

pub fn format_content_disposition(inline: bool, raw_filename: &str) -> String {
    let disp_type = if inline { "inline" } else { "attachment" };
    let clean = sanitize_attachment_filename(raw_filename);
    let ascii_fallback: String = clean
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() && !matches!(c, '"' | '\\' | ';') {
                c
            } else if c == ' ' {
                ' '
            } else {
                '_'
            }
        })
        .collect();
    let encoded_utf8 = crate::utils::validation::percent_encode_path_segment(&clean);
    format!("{disp_type}; filename=\"{ascii_fallback}\"; filename*=UTF-8''{encoded_utf8}")
}

async fn read_header_prefix(path: &Path) -> Result<Vec<u8>, AppError> {
    let mut file = tokio::fs::File::open(path)
        .await
        .map_err(|err| AppError::internal(format!("Failed to open staged attachment: {err}")))?;
    let mut buf = vec![0u8; 8192];
    let n = file.read(&mut buf).await.map_err(|err| {
        AppError::internal(format!("Failed to read staged attachment header: {err}"))
    })?;
    buf.truncate(n);
    Ok(buf)
}

async fn finalize_staged_file(
    staged: &mut StagedAttachmentFile,
    media_dir: &str,
    channel_id: &str,
    attachment_id: &str,
) -> Result<(), AppError> {
    let target = MediaStorageTarget::Attachment {
        channel_id,
        attachment_id,
    };
    let dest_path = media_service::storage_path(media_dir, &target)?;
    let parent = dest_path
        .parent()
        .ok_or_else(|| AppError::internal("Invalid attachment storage path"))?;
    tokio::fs::create_dir_all(parent)
        .await
        .map_err(|err| AppError::internal(format!("Failed to create attachment dir: {err}")))?;

    match tokio::fs::rename(&staged.temp_path, &dest_path).await {
        Ok(()) => {
            staged.mark_persisted();
            Ok(())
        }
        Err(_) => {
            let mut src = tokio::fs::File::open(&staged.temp_path)
                .await
                .map_err(|err| {
                    AppError::internal(format!("Failed opening staged upload: {err}"))
                })?;
            let mut dst = tokio::fs::File::create(&dest_path).await.map_err(|err| {
                AppError::internal(format!("Failed creating attachment file: {err}"))
            })?;
            if let Err(err) = tokio::io::copy(&mut src, &mut dst).await {
                let _ = tokio::fs::remove_file(&dest_path).await;
                return Err(AppError::internal(format!(
                    "Failed copying attachment file: {err}"
                )));
            }
            let _ = tokio::fs::remove_file(&staged.temp_path).await;
            staged.mark_persisted();
            Ok(())
        }
    }
}

fn resolve_attachment_flags(
    filename: &str,
    requested_flags: Option<u32>,
    existing_flags: u32,
    is_animated: bool,
) -> u32 {
    let mut base = match requested_flags {
        Some(raw) => {
            MessageAttachmentFlags::from_bits_truncate(raw)
                & MessageAttachmentFlags::CLIENT_SETTABLE_MASK
        }
        None => {
            MessageAttachmentFlags::from_bits_truncate(existing_flags)
                & MessageAttachmentFlags::CLIENT_SETTABLE_MASK
        }
    };
    if filename.starts_with("SPOILER_") {
        base |= MessageAttachmentFlags::IS_SPOILER;
    }
    if is_animated {
        base |= MessageAttachmentFlags::IS_ANIMATED;
    }
    base.bits()
}

async fn process_and_store_new_file(
    media_dir: &str,
    channel_id: &str,
    max_file_bytes: u64,
    mut staged: StagedAttachmentFile,
    meta: Option<AttachmentUploadMetaInput>,
) -> Result<(PreparedAttachment, (String, String)), AppError> {
    if staged.size > max_file_bytes {
        return Err(AppError::file_size_too_large(
            StatusCode::BAD_REQUEST,
            max_file_bytes,
        ));
    }

    let attachment_id = DISCORD_SNOWFLAKE.generate(None).to_string();
    let filename = sanitize_attachment_filename(
        meta.as_ref()
            .and_then(|m| m.filename.as_deref())
            .unwrap_or(&staged.raw_filename),
    );
    let title = validate_optional_text_opt(
        "attachments.title",
        meta.as_ref().and_then(|m| m.title.clone()),
        MAX_ATTACHMENT_TITLE_LENGTH,
        None,
    )?;
    let description = validate_optional_text_opt(
        "attachments.description",
        meta.as_ref().and_then(|m| m.description.clone()),
        MAX_ATTACHMENT_DESCRIPTION_LENGTH,
        None,
    )?;
    let duration = resolve_duration(
        meta.as_ref().and_then(|m| m.duration),
        meta.as_ref().and_then(|m| m.duration_secs),
        None,
    )?;
    let waveform =
        validate_optional_waveform(meta.as_ref().and_then(|m| m.waveform.clone()), None)?;
    let nsfw = meta.as_ref().and_then(|m| m.nsfw).unwrap_or(false);

    let head = read_header_prefix(&staged.temp_path).await?;
    let (_, _, content_type) = sniff_mime_from_header_and_extension(
        &head,
        &filename,
        staged.declared_content_type.as_deref(),
    );

    let (width, height, is_animated) =
        match media_service::inspect_attachment_image_file(staged.temp_path.clone(), staged.size)
            .await
        {
            Some((w, h, anim)) => (Some(w), Some(h), anim),
            None => (None, None, false),
        };
    let flags = resolve_attachment_flags(
        &filename,
        meta.as_ref().and_then(|m| m.flags),
        0,
        is_animated,
    );

    finalize_staged_file(&mut staged, media_dir, channel_id, &attachment_id).await?;
    let target = (channel_id.to_string(), attachment_id.clone());

    Ok((
        PreparedAttachment {
            id: attachment_id,
            channel_id: channel_id.to_string(),
            filename,
            title,
            description,
            content_type,
            content_hash: Some(staged.content_hash.clone()),
            size: staged.size,
            width,
            height,
            flags,
            duration,
            waveform,
            nsfw,
        },
        target,
    ))
}

/// Validates and stores multipart attachment uploads prior to database commit.
pub async fn prepare_create_attachments(
    state: &AppState,
    channel_id: &str,
    user_id: &str,
    perms: PermissionFlags,
    attachments_meta: Option<Vec<AttachmentUploadMetaInput>>,
    mut files: Vec<StagedAttachmentFile>,
) -> Result<PreparedCreateAttachments, AppError> {
    if files.is_empty() {
        if let Some(ref meta) = attachments_meta
            && !meta.is_empty()
        {
            return Err(AppError::validation(
                "attachments",
                ValidationCode::InvalidFormat,
                "Attachment metadata does not match any uploaded file.",
            ));
        }
        return Ok(PreparedCreateAttachments {
            items: Vec::new(),
            persisted_targets: Vec::new(),
        });
    }

    if !perms.contains(PermissionFlags::ATTACH_FILES) {
        return Err(AppError::missing_permissions());
    }
    if files.len() > MAX_MESSAGE_ATTACHMENTS {
        return Err(AppError::max_attachments());
    }

    let settings = state.settings();
    media_service::ensure_uploads_enabled(settings.media.uploads_enabled, "files")?;
    let entitlement = entitlement_service::fetch_user_entitlement(&state.db, &settings, user_id)
        .await?
        .ok_or_else(AppError::unknown_user)?;
    let max_bytes = entitlement.max_attachment_bytes;

    let mut total_incoming = 0u64;
    for staged in &files {
        if staged.size > max_bytes {
            return Err(AppError::file_size_too_large(
                StatusCode::BAD_REQUEST,
                max_bytes,
            ));
        }
        total_incoming = total_incoming.saturating_add(staged.size);
    }
    state
        .storage
        .ensure_quota_for_write(&settings.media, total_incoming)?;

    let mut meta_by_id: HashMap<String, AttachmentUploadMetaInput> = HashMap::new();
    if let Some(meta_list) = attachments_meta {
        if meta_list.len() > MAX_MESSAGE_ATTACHMENTS {
            return Err(AppError::max_attachments());
        }
        for item in meta_list {
            meta_by_id.insert(item.id.clone(), item);
        }
    }

    let media_dir = state.config.media_dir.as_str();
    let mut items = Vec::with_capacity(files.len());
    let mut persisted_targets = Vec::with_capacity(files.len());

    for staged in files.drain(..) {
        let meta = meta_by_id.remove(&staged.upload_id);
        match process_and_store_new_file(media_dir, channel_id, max_bytes, staged, meta).await {
            Ok((prepared, target)) => {
                persisted_targets.push(target);
                items.push(prepared);
            }
            Err(err) => {
                media_service::delete_attachment_files(media_dir, persisted_targets).await;
                return Err(err);
            }
        }
    }

    let persisted_bytes: u64 = items.iter().map(|i| i.size).fold(0u64, u64::saturating_add);
    state
        .storage
        .record_added(persisted_bytes, persisted_targets.len() as u64);

    Ok(PreparedCreateAttachments {
        items,
        persisted_targets,
    })
}

/// Reconciles kept/edited existing attachments and newly uploaded multipart files for `PATCH /messages/{id}`.
#[allow(clippy::too_many_arguments)]
pub async fn prepare_edit_attachments(
    state: &AppState,
    channel_id: &str,
    message_id: &str,
    user_id: &str,
    perms: PermissionFlags,
    attachments_meta: Option<Vec<AttachmentUploadMetaInput>>,
    mut files: Vec<StagedAttachmentFile>,
) -> Result<EditAttachmentsPlan, AppError> {
    if attachments_meta.is_none() && files.is_empty() {
        return Ok(EditAttachmentsPlan::Unchanged);
    }

    if !files.is_empty() && !perms.contains(PermissionFlags::ATTACH_FILES) {
        return Err(AppError::missing_permissions());
    }

    let settings = state.settings();
    if !files.is_empty() {
        media_service::ensure_uploads_enabled(settings.media.uploads_enabled, "files")?;
    }

    let max_bytes = if !files.is_empty() {
        let entitlement =
            entitlement_service::fetch_user_entitlement(&state.db, &settings, user_id)
                .await?
                .ok_or_else(AppError::unknown_user)?;
        let mut total_incoming = 0u64;
        for staged in &files {
            if staged.size > entitlement.max_attachment_bytes {
                return Err(AppError::file_size_too_large(
                    StatusCode::BAD_REQUEST,
                    entitlement.max_attachment_bytes,
                ));
            }
            total_incoming = total_incoming.saturating_add(staged.size);
        }
        state
            .storage
            .ensure_quota_for_write(&settings.media, total_incoming)?;
        entitlement.max_attachment_bytes
    } else {
        0
    };

    let existing_rows = sqlx::query_as::<_, MessageAttachmentRow>(&format!(
        "SELECT {} FROM message_attachments WHERE message_id = ? ORDER BY position ASC",
        MessageAttachmentRow::SELECT_COLS
    ))
    .bind(message_id)
    .fetch_all(&state.db)
    .await?;

    let mut existing_by_id: HashMap<String, MessageAttachmentRow> = existing_rows
        .iter()
        .map(|r| (r.id.clone(), r.clone()))
        .collect();

    let mut files_by_upload_id: HashMap<String, StagedAttachmentFile> = HashMap::new();
    let mut upload_order: Vec<String> = Vec::with_capacity(files.len());
    for staged in files.drain(..) {
        upload_order.push(staged.upload_id.clone());
        files_by_upload_id.insert(staged.upload_id.clone(), staged);
    }

    let media_dir = state.config.media_dir.as_str();
    let mut final_items: Vec<PreparedAttachment> = Vec::new();
    let mut newly_persisted: Vec<(String, String)> = Vec::new();
    let mut kept_ids: HashSet<String> = HashSet::new();

    if let Some(meta_list) = attachments_meta {
        if meta_list.len() > MAX_MESSAGE_ATTACHMENTS {
            return Err(AppError::max_attachments());
        }
        for meta in meta_list {
            if let Some(staged) = files_by_upload_id.remove(&meta.id) {
                match process_and_store_new_file(
                    media_dir,
                    channel_id,
                    max_bytes,
                    staged,
                    Some(meta),
                )
                .await
                {
                    Ok((prepared, target)) => {
                        newly_persisted.push(target);
                        final_items.push(prepared);
                    }
                    Err(err) => {
                        media_service::delete_attachment_files(media_dir, newly_persisted).await;
                        return Err(err);
                    }
                }
            } else if let Some(existing) = existing_by_id.remove(&meta.id) {
                kept_ids.insert(existing.id.clone());
                let prepared = match (|| -> Result<PreparedAttachment, AppError> {
                    let filename = match meta.filename.as_deref() {
                        Some(f) => sanitize_attachment_filename(f),
                        None => existing.filename,
                    };
                    let title = validate_optional_text_opt(
                        "attachments.title",
                        meta.title,
                        MAX_ATTACHMENT_TITLE_LENGTH,
                        existing.title,
                    )?;
                    let description = validate_optional_text_opt(
                        "attachments.description",
                        meta.description,
                        MAX_ATTACHMENT_DESCRIPTION_LENGTH,
                        existing.description,
                    )?;
                    let duration =
                        resolve_duration(meta.duration, meta.duration_secs, existing.duration)?;
                    let waveform = validate_optional_waveform(meta.waveform, existing.waveform)?;
                    let nsfw = meta.nsfw.unwrap_or(existing.nsfw);
                    let is_animated =
                        (existing.flags & MessageAttachmentFlags::IS_ANIMATED.bits()) != 0;
                    let flags = resolve_attachment_flags(
                        &filename,
                        meta.flags,
                        existing.flags,
                        is_animated,
                    );

                    Ok(PreparedAttachment {
                        id: existing.id,
                        channel_id: existing.channel_id,
                        filename,
                        title,
                        description,
                        content_type: existing.content_type,
                        content_hash: existing.content_hash,
                        size: existing.size,
                        width: existing.width,
                        height: existing.height,
                        flags,
                        duration,
                        waveform,
                        nsfw,
                    })
                })() {
                    Ok(item) => item,
                    Err(err) => {
                        media_service::delete_attachment_files(media_dir, newly_persisted).await;
                        return Err(err);
                    }
                };
                final_items.push(prepared);
            } else {
                media_service::delete_attachment_files(media_dir, newly_persisted).await;
                return Err(AppError::unknown_attachment());
            }
        }
    } else {
        for existing in &existing_rows {
            kept_ids.insert(existing.id.clone());
            final_items.push(PreparedAttachment {
                id: existing.id.clone(),
                channel_id: existing.channel_id.clone(),
                filename: existing.filename.clone(),
                title: existing.title.clone(),
                description: existing.description.clone(),
                content_type: existing.content_type.clone(),
                content_hash: existing.content_hash.clone(),
                size: existing.size,
                width: existing.width,
                height: existing.height,
                flags: existing.flags,
                duration: existing.duration,
                waveform: existing.waveform.clone(),
                nsfw: existing.nsfw,
            });
        }
    }

    for upload_id in upload_order {
        if let Some(staged) = files_by_upload_id.remove(&upload_id) {
            if final_items.len() >= MAX_MESSAGE_ATTACHMENTS {
                media_service::delete_attachment_files(media_dir, newly_persisted).await;
                return Err(AppError::max_attachments());
            }
            match process_and_store_new_file(media_dir, channel_id, max_bytes, staged, None).await {
                Ok((prepared, target)) => {
                    newly_persisted.push(target);
                    final_items.push(prepared);
                }
                Err(err) => {
                    media_service::delete_attachment_files(media_dir, newly_persisted).await;
                    return Err(err);
                }
            }
        }
    }

    if final_items.len() > MAX_MESSAGE_ATTACHMENTS {
        media_service::delete_attachment_files(media_dir, newly_persisted).await;
        return Err(AppError::max_attachments());
    }

    let removed_targets: Vec<(String, String)> = existing_rows
        .into_iter()
        .filter(|r| !kept_ids.contains(&r.id))
        .map(|r| (r.channel_id, r.id))
        .collect();

    let added_bytes: u64 = final_items
        .iter()
        .filter(|i| !kept_ids.contains(&i.id))
        .map(|i| i.size)
        .fold(0u64, u64::saturating_add);
    state
        .storage
        .record_added(added_bytes, newly_persisted.len() as u64);

    Ok(EditAttachmentsPlan::Replaced {
        items: final_items,
        newly_persisted_targets: newly_persisted,
        removed_targets,
    })
}

pub async fn insert_attachments_tx(
    tx: &mut Transaction<'_, MySql>,
    message_id: &str,
    items: &[PreparedAttachment],
    created_at: u64,
) -> Result<(), AppError> {
    if items.is_empty() {
        return Ok(());
    }
    let mut qb = QueryBuilder::<MySql>::new(
        r#"
        INSERT INTO message_attachments (
            id, message_id, channel_id, position, filename, title, description,
            content_type, content_hash, size, width, height, flags, duration, waveform, nsfw, created_at
        )
        "#,
    );
    qb.push_values(items.iter().enumerate(), |mut b, (pos, item)| {
        b.push_bind(&item.id)
            .push_bind(message_id)
            .push_bind(&item.channel_id)
            .push_bind(pos as u8)
            .push_bind(&item.filename)
            .push_bind(&item.title)
            .push_bind(&item.description)
            .push_bind(&item.content_type)
            .push_bind(&item.content_hash)
            .push_bind(item.size)
            .push_bind(item.width)
            .push_bind(item.height)
            .push_bind(item.flags)
            .push_bind(item.duration)
            .push_bind(&item.waveform)
            .push_bind(item.nsfw)
            .push_bind(created_at);
    });
    qb.build().execute(&mut **tx).await?;
    Ok(())
}

pub async fn fetch_attachments_for_messages_batch(
    state: &AppState,
    msg_ids: &[String],
) -> Result<HashMap<String, Vec<MessageAttachment>>, AppError> {
    if msg_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let public_url = state.config.public_http_url.as_str();
    let mut map: HashMap<String, Vec<MessageAttachment>> = HashMap::new();
    for chunk in msg_ids.chunks(500) {
        let mut qb = QueryBuilder::<MySql>::new(format!(
            "SELECT {} FROM message_attachments WHERE message_id IN (",
            MessageAttachmentRow::SELECT_COLS
        ));
        let mut sep = qb.separated(", ");
        for mid in chunk {
            sep.push_bind(mid);
        }
        qb.push(") ORDER BY message_id ASC, position ASC");
        let rows: Vec<MessageAttachmentRow> = qb.build_query_as().fetch_all(&state.db).await?;
        for r in rows {
            let mid = r.message_id.clone();
            map.entry(mid)
                .or_default()
                .push(r.into_attachment(public_url));
        }
    }
    Ok(map)
}

pub async fn fetch_attachment_targets_for_messages(
    tx: &mut Transaction<'_, MySql>,
    msg_ids: &[String],
) -> Result<Vec<(String, String)>, AppError> {
    if msg_ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut targets = Vec::new();
    for chunk in msg_ids.chunks(500) {
        let mut qb = QueryBuilder::<MySql>::new(
            "SELECT channel_id, id FROM message_attachments WHERE message_id IN (",
        );
        let mut sep = qb.separated(", ");
        for mid in chunk {
            sep.push_bind(mid);
        }
        qb.push(")");
        let rows: Vec<(String, String)> = qb.build_query_as().fetch_all(&mut **tx).await?;
        targets.extend(rows);
    }
    Ok(targets)
}

pub async fn fetch_guild_channel_and_thread_ids(
    db: &sqlx::MySqlPool,
    guild_id: &str,
) -> Vec<String> {
    sqlx::query_scalar("SELECT id FROM channels WHERE guild_id = ?")
        .bind(guild_id)
        .fetch_all(db)
        .await
        .unwrap_or_default()
}

pub async fn fetch_channel_and_thread_ids_tx(
    tx: &mut Transaction<'_, MySql>,
    guild_id: &str,
    channel_id: &str,
    include_threads: bool,
) -> Result<Vec<String>, AppError> {
    let mut ids = vec![channel_id.to_string()];
    if include_threads {
        let thread_ids: Vec<String> = sqlx::query_scalar(
            "SELECT id FROM channels WHERE guild_id = ? AND parent_id = ? AND type IN (10, 11, 12)",
        )
        .bind(guild_id)
        .bind(channel_id)
        .fetch_all(&mut **tx)
        .await?;
        ids.extend(thread_ids);
    }
    Ok(ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_attachment_filenames_and_detects_spoilers() {
        assert_eq!(sanitize_attachment_filename("../../etc/passwd"), "passwd");
        assert_eq!(
            sanitize_attachment_filename("C:\\fakepath\\cat.png"),
            "cat.png"
        );
        assert_eq!(sanitize_attachment_filename("..."), "attachment");
        assert_eq!(
            sanitize_attachment_filename("hello\x00world\n.txt"),
            "helloworld.txt"
        );
        assert_eq!(
            sanitize_attachment_filename(&"a".repeat(300))
                .chars()
                .count(),
            MAX_ATTACHMENT_FILENAME_LENGTH
        );

        let flags = resolve_attachment_flags("SPOILER_secret.png", None, 0, true);
        assert_ne!(flags & MessageAttachmentFlags::IS_SPOILER.bits(), 0);
        assert_ne!(flags & MessageAttachmentFlags::IS_ANIMATED.bits(), 0);
    }

    #[test]
    fn classifies_safe_inline_media_vs_forced_attachment_downloads() {
        assert_eq!(
            detect_serve_mime_and_disposition(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR", "image.png"),
            ("image/png", false)
        );
        assert_eq!(
            detect_serve_mime_and_disposition(b"%PDF-1.7\n", "doc.pdf"),
            ("application/pdf", false)
        );
        assert_eq!(
            detect_serve_mime_and_disposition(b"<html><script>alert(1)</script></html>", "x.html"),
            ("application/octet-stream", true)
        );
        assert_eq!(
            detect_serve_mime_and_disposition(
                b"<svg xmlns='http://www.w3.org/2000/svg'/>",
                "x.svg"
            ),
            ("application/octet-stream", true)
        );
        assert_eq!(
            detect_serve_mime_and_disposition(b"\x89PNG\r\n\x1a\n", "fake.html"),
            ("image/png", false)
        );
    }
}
