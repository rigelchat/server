use std::collections::HashSet;
use std::path::PathBuf;

use axum::{
    Json,
    body::to_bytes,
    extract::{
        FromRef, FromRequest, FromRequestParts, Multipart, Request, rejection::JsonRejection,
    },
    http::{
        StatusCode,
        header::{AUTHORIZATION, CONTENT_LENGTH, CONTENT_TYPE},
        request::Parts,
    },
};
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use uuid::Uuid;

use crate::{
    constants::limits::{
        MAX_ATTACHMENT_PAYLOAD_JSON_BYTES, MAX_HTTP_BODY_BYTES, MAX_MESSAGE_ATTACHMENTS,
    },
    error::{AppError, ValidationCode},
    state::AppState,
    utils::token::{self, TokenClaims},
};

pub struct AppJson<T>(pub T);

impl<S, T> FromRequest<S> for AppJson<T>
where
    Json<T>: FromRequest<S, Rejection = JsonRejection>,
    S: Send + Sync,
{
    type Rejection = AppError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        match Json::<T>::from_request(req, state).await {
            Ok(Json(value)) => Ok(Self(value)),
            Err(rejection) => Err(AppError::validation(
                "root",
                ValidationCode::InvalidFormat,
                rejection.to_string(),
            )),
        }
    }
}

pub struct AuthUser {
    pub user_id: String,
    pub session_id: String,
    pub is_bot: bool,
}

impl<S> FromRequestParts<S> for AuthUser
where
    AppState: FromRef<S>,
    S: Send + Sync,
{
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let state = AppState::from_ref(state);

        let raw_header = parts
            .headers
            .get(AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .ok_or_else(AppError::missing_auth)?;

        let has_bot_scheme = raw_header.trim_start().starts_with("Bot ");
        let token = token::strip_auth_prefix(raw_header);

        let TokenClaims {
            user_id,
            session_id,
        } = token::verify(token, &state.config.auth_secret).map_err(|err| {
            tracing::debug!(reason = %err, "Token verification failed");
            AppError::invalid_token("Invalid or expired authorization token")
        })?;

        let Some(is_bot) =
            crate::services::auth_service::is_session_active(&state, &session_id, &user_id).await?
        else {
            return Err(AppError::invalid_token(
                "Invalid or expired authorization token",
            ));
        };

        if has_bot_scheme != is_bot {
            return Err(AppError::invalid_token(
                "Invalid or expired authorization token",
            ));
        }

        Ok(Self {
            user_id,
            session_id,
            is_bot,
        })
    }
}

pub struct OptionalAuthUser(pub Option<AuthUser>);

impl<S> FromRequestParts<S> for OptionalAuthUser
where
    AppState: FromRef<S>,
    S: Send + Sync,
{
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        if !parts.headers.contains_key(AUTHORIZATION) {
            return Ok(Self(None));
        }
        Ok(Self(Some(
            AuthUser::from_request_parts(parts, state).await?,
        )))
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct FluxerFeatures {
    pub channel_threads: bool,
    pub view_channel_members_permission: bool,
}

impl FluxerFeatures {
    pub const fn has_channel_threads(self, is_bot: bool) -> bool {
        is_bot || self.channel_threads
    }
}

impl<S> FromRequestParts<S> for FluxerFeatures
where
    S: Send + Sync,
{
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let mut features = Self::default();
        if let Some(raw) = parts
            .headers
            .get("x-fluxer-features")
            .and_then(|v| v.to_str().ok())
        {
            for token in raw.split(',').map(str::trim) {
                match token {
                    "channel_threads" => features.channel_threads = true,
                    "view_channel_members_permission" => {
                        features.view_channel_members_permission = true;
                    }
                    _ => {}
                }
            }
        }
        Ok(features)
    }
}

/// Optional `X-Audit-Log-Reason` header extracted and normalized per Fluxer spec.
#[derive(Debug, Clone, Default)]
pub struct AuditReason(pub Option<String>);

#[allow(dead_code)]
impl AuditReason {
    pub fn as_deref(&self) -> Option<&str> {
        self.0.as_deref()
    }
}

impl<S> FromRequestParts<S> for AuditReason
where
    S: Send + Sync,
{
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let reason = parts
            .headers
            .get("x-audit-log-reason")
            .and_then(|v| v.to_str().ok())
            .and_then(crate::utils::validation::parse_audit_log_reason);
        Ok(Self(reason))
    }
}

const MAX_UNKNOWN_MULTIPART_FIELD_BYTES: usize = 64 * 1024;
const MULTIPART_AGGREGATE_OVERHEAD_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Debug)]
pub struct StagedAttachmentFile {
    pub upload_id: String,
    pub temp_path: PathBuf,
    pub raw_filename: String,
    pub declared_content_type: Option<String>,
    pub size: u64,
    pub content_hash: String,
    persisted: bool,
}

impl StagedAttachmentFile {
    /// Marks this staged file as moved to permanent storage so `Drop` will not delete it.
    pub fn mark_persisted(&mut self) {
        self.persisted = true;
    }
}

impl Drop for StagedAttachmentFile {
    fn drop(&mut self) {
        if !self.persisted {
            let _ = std::fs::remove_file(&self.temp_path);
        }
    }
}

/// Request body extractor supporting both `application/json` (capped at `MAX_HTTP_BODY_BYTES`)
/// and `multipart/form-data` (`payload_json` + streamed `files[n]` attachments).
pub struct MultipartPayload<T> {
    pub payload: T,
    pub files: Vec<StagedAttachmentFile>,
}

fn parse_multipart_upload_key(field_name: &str) -> Option<String> {
    if let Some(inner) = field_name
        .strip_prefix("files[")
        .and_then(|s| s.strip_suffix(']'))
    {
        if !inner.is_empty() && inner.bytes().all(|b| b.is_ascii_digit()) {
            return Some(inner.to_string());
        }
        return None;
    }
    None
}

async fn drain_bounded_field_bytes(
    field: &mut axum::extract::multipart::Field<'_>,
    limit: usize,
    err_path: &'static str,
) -> Result<Vec<u8>, AppError> {
    let mut buf = Vec::new();
    while let Some(chunk) = field
        .chunk()
        .await
        .map_err(|_| AppError::invalid_form_body())?
    {
        if buf.len().saturating_add(chunk.len()) > limit {
            return Err(AppError::validation(
                err_path,
                ValidationCode::InvalidFormat,
                format!("Multipart field exceeds maximum size of {limit} bytes."),
            ));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

impl<S, T> FromRequest<S> for MultipartPayload<T>
where
    T: DeserializeOwned,
    AppState: FromRef<S>,
    S: Send + Sync,
{
    type Rejection = AppError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let content_type = req
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_ascii_lowercase();

        if !content_type.starts_with("multipart/form-data") {
            let body_bytes = to_bytes(req.into_body(), MAX_HTTP_BODY_BYTES)
                .await
                .map_err(|err| {
                    AppError::validation("root", ValidationCode::InvalidFormat, err.to_string())
                })?;
            let payload = serde_json::from_slice::<T>(&body_bytes).map_err(|err| {
                AppError::validation("root", ValidationCode::InvalidFormat, err.to_string())
            })?;
            return Ok(Self {
                payload,
                files: Vec::new(),
            });
        }

        let app_state = AppState::from_ref(state);
        let settings = app_state.settings();
        let max_file_bytes = settings.media.attachment_premium_max_size_bytes();
        let max_total_bytes = max_file_bytes
            .saturating_mul(MAX_MESSAGE_ATTACHMENTS as u64)
            .saturating_add(MULTIPART_AGGREGATE_OVERHEAD_BYTES);
        if let Some(len) = req
            .headers()
            .get(CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<u64>().ok())
            && len > max_total_bytes
        {
            return Err(AppError::file_size_too_large(
                StatusCode::PAYLOAD_TOO_LARGE,
                max_total_bytes,
            ));
        }

        let uploads_enabled = settings.media.uploads_enabled;
        let tmp_dir = PathBuf::from(&app_state.config.media_dir).join("tmp");

        let mut multipart = Multipart::from_request(req, state)
            .await
            .map_err(|_| AppError::invalid_form_body())?;

        let mut payload_bytes: Option<Vec<u8>> = None;
        let mut files: Vec<StagedAttachmentFile> = Vec::new();
        let mut seen_upload_ids: HashSet<String> = HashSet::new();
        let mut next_auto_idx: usize = 0;
        let mut cumulative_staged_bytes: u64 = 0;

        while let Some(mut field) = multipart
            .next_field()
            .await
            .map_err(|_| AppError::invalid_form_body())?
        {
            let field_name = field.name().unwrap_or_default().to_string();
            let has_file_name = field.file_name().is_some();

            if field_name == "payload_json" && !has_file_name {
                if payload_bytes.is_some() {
                    return Err(AppError::validation(
                        "payload_json",
                        ValidationCode::InvalidFormat,
                        "Duplicate payload_json field.",
                    ));
                }
                payload_bytes = Some(
                    drain_bounded_field_bytes(
                        &mut field,
                        MAX_ATTACHMENT_PAYLOAD_JSON_BYTES,
                        "payload_json",
                    )
                    .await?,
                );
                continue;
            }

            let explicit_key = parse_multipart_upload_key(&field_name);
            let is_file_field = explicit_key.is_some()
                || field_name == "file"
                || field_name == "files"
                || has_file_name;

            if !is_file_field {
                let _ = drain_bounded_field_bytes(
                    &mut field,
                    MAX_UNKNOWN_MULTIPART_FIELD_BYTES,
                    "root",
                )
                .await?;
                continue;
            }

            crate::services::media_service::ensure_uploads_enabled(uploads_enabled, "files")?;
            app_state.storage.ensure_quota_for_write(
                &settings.media,
                cumulative_staged_bytes.saturating_add(1),
            )?;
            if files.len() >= MAX_MESSAGE_ATTACHMENTS {
                return Err(AppError::max_attachments());
            }

            let upload_id = match explicit_key {
                Some(k) => k,
                None => {
                    while seen_upload_ids.contains(&next_auto_idx.to_string()) {
                        next_auto_idx += 1;
                    }
                    let id = next_auto_idx.to_string();
                    next_auto_idx += 1;
                    id
                }
            };
            if !seen_upload_ids.insert(upload_id.clone()) {
                return Err(AppError::validation(
                    "files",
                    ValidationCode::InvalidFormat,
                    format!("Duplicate attachment upload slot '{upload_id}'."),
                ));
            }

            let raw_filename = field.file_name().unwrap_or("attachment").to_string();
            let declared_content_type = field.content_type().map(str::to_string);

            tokio::fs::create_dir_all(&tmp_dir).await.map_err(|err| {
                AppError::internal(format!("Failed to prepare upload tmp dir: {err}"))
            })?;
            let temp_path = tmp_dir.join(Uuid::new_v4().to_string());
            let file = tokio::fs::File::create(&temp_path).await.map_err(|err| {
                AppError::internal(format!("Failed to create staged attachment: {err}"))
            })?;
            let mut writer = tokio::io::BufWriter::with_capacity(64 * 1024, file);

            let mut staged = StagedAttachmentFile {
                upload_id,
                temp_path: temp_path.clone(),
                raw_filename,
                declared_content_type,
                size: 0,
                content_hash: String::new(),
                persisted: false,
            };

            let mut hasher = Sha256::new();
            let mut total_size: u64 = 0;

            while let Some(chunk) = field
                .chunk()
                .await
                .map_err(|_| AppError::invalid_form_body())?
            {
                total_size = total_size.saturating_add(chunk.len() as u64);
                cumulative_staged_bytes =
                    cumulative_staged_bytes.saturating_add(chunk.len() as u64);
                if total_size > max_file_bytes {
                    drop(writer);
                    return Err(AppError::file_size_too_large(
                        StatusCode::BAD_REQUEST,
                        max_file_bytes,
                    ));
                }
                if let Err(err) = app_state
                    .storage
                    .ensure_quota_for_write(&settings.media, cumulative_staged_bytes)
                {
                    drop(writer);
                    return Err(err);
                }
                hasher.update(&chunk);
                writer.write_all(&chunk).await.map_err(|err| {
                    AppError::internal(format!("Failed writing upload chunk: {err}"))
                })?;
            }

            writer.flush().await.map_err(|err| {
                AppError::internal(format!("Failed flushing staged upload: {err}"))
            })?;

            staged.size = total_size;
            staged.content_hash = hasher
                .finalize()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            files.push(staged);
        }

        let payload = match payload_bytes {
            Some(bytes) => serde_json::from_slice::<T>(&bytes).map_err(|err| {
                AppError::validation(
                    "payload_json",
                    ValidationCode::InvalidFormat,
                    err.to_string(),
                )
            })?,
            None => serde_json::from_value::<T>(serde_json::Value::Object(Default::default()))
                .map_err(|err| {
                    AppError::validation(
                        "payload_json",
                        ValidationCode::InvalidFormat,
                        err.to_string(),
                    )
                })?,
        };

        Ok(Self { payload, files })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_multipart_attachment_field_keys() {
        assert_eq!(
            parse_multipart_upload_key("files[0]"),
            Some("0".to_string())
        );
        assert_eq!(
            parse_multipart_upload_key("files[12]"),
            Some("12".to_string())
        );
        assert_eq!(parse_multipart_upload_key("files[]"), None);
        assert_eq!(parse_multipart_upload_key("files[abc]"), None);
        assert_eq!(parse_multipart_upload_key("payload_json"), None);
    }
}
