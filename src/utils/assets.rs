use std::fs;
use std::io::{Cursor, Read};
use std::path::Path;
use std::time::Duration;

use flate2::read::GzDecoder;
use tar::Archive;
use tracing::{info, warn};

const TWEMOJI_ARCHIVE_URL: &str =
    "https://github.com/jdecked/twemoji/archive/refs/tags/v15.1.0.tar.gz";
const EMOJI_DIR: &str = "static/emoji";
const READY_MARKER: &str = "static/emoji/.ready";
const MAX_TWEMOJI_ARCHIVE_BYTES: usize = 50 * 1024 * 1024;
const MAX_SVG_FILES: usize = 5_000;
const MAX_SINGLE_SVG_BYTES: usize = 256 * 1024;
const MAX_TOTAL_SVG_BYTES: usize = 64 * 1024 * 1024;

const BADGE_DIR: &str = "static/badges";
const STAFF_BADGE_BYTES: &[u8] = include_bytes!("../../static/badges/staff.webp");
const PREMIUM_BADGE_BYTES: &[u8] = include_bytes!("../../static/badges/premium.webp");
const BUILTIN_BADGES: &[(&str, &[u8])] = &[
    ("staff.webp", STAFF_BADGE_BYTES),
    ("premium.webp", PREMIUM_BADGE_BYTES),
];

/// Materialize built-in Fluxer static badge icons under `static/badges/` if missing.
pub fn ensure_builtin_badges() {
    let dir = Path::new(BADGE_DIR);
    if let Err(err) = fs::create_dir_all(dir) {
        warn!(error = %err, "Failed to create static/badges directory");
        return;
    }
    for &(filename, bytes) in BUILTIN_BADGES {
        let target = dir.join(filename);
        if !target.exists()
            && let Err(err) = fs::write(&target, bytes)
        {
            warn!(error = %err, file = %target.display(), "Failed to write built-in badge asset");
        }
    }
}

pub fn spawn_emoji_sync() {
    if Path::new(READY_MARKER).exists() {
        return;
    }

    tokio::spawn(async {
        if let Err(err) = download_twemoji().await {
            warn!(error = %err, "Failed to auto-download Twemoji SVGs");
        }
    });
}

fn is_allowed_twemoji_url(url: &reqwest::Url) -> bool {
    if url.scheme() != "https" {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let lower = host.to_ascii_lowercase();
    matches!(lower.as_str(), "github.com" | "codeload.github.com")
        || lower.ends_with(".githubusercontent.com")
}

async fn download_twemoji() -> Result<(), String> {
    info!("Twemoji assets missing, downloading SVGs into {EMOJI_DIR}...");

    let redirect_policy = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 5 {
            return attempt.error("Too many redirects");
        }
        if !is_allowed_twemoji_url(attempt.url()) {
            return attempt.error("Blocked redirect to untrusted host or non-HTTPS URL");
        }
        attempt.follow()
    });

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .redirect(redirect_policy)
        .build()
        .map_err(|e| e.to_string())?;
    let mut resp = client
        .get(TWEMOJI_ARCHIVE_URL)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .error_for_status()
        .map_err(|e| e.to_string())?;

    if let Some(len) = resp.content_length()
        && len as usize > MAX_TWEMOJI_ARCHIVE_BYTES
    {
        return Err("Twemoji archive exceeds maximum allowed size.".to_string());
    }

    let mut bytes = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        if bytes.len().saturating_add(chunk.len()) > MAX_TWEMOJI_ARCHIVE_BYTES {
            return Err("Twemoji archive exceeded maximum download size.".to_string());
        }
        bytes.extend_from_slice(&chunk);
    }

    let count = tokio::task::spawn_blocking(move || extract_svgs(&bytes))
        .await
        .map_err(|e| e.to_string())??;

    info!(count, "Twemoji SVGs extracted successfully");
    Ok(())
}

fn is_safe_svg_filename(name: &str) -> bool {
    if name.len() < 5 || name.len() > 64 || !name.ends_with(".svg") {
        return false;
    }
    let stem = &name[..name.len() - 4];
    !stem.is_empty()
        && stem
            .bytes()
            .all(|b| b.is_ascii_hexdigit() || b == b'-' || b == b'_')
}

fn extract_svgs(tar_gz: &[u8]) -> Result<usize, String> {
    let dest_dir = Path::new(EMOJI_DIR);
    fs::create_dir_all(dest_dir).map_err(|e| e.to_string())?;

    let gz = GzDecoder::new(Cursor::new(tar_gz));
    let mut archive = Archive::new(gz);
    let entries = archive.entries().map_err(|e| e.to_string())?;

    let mut count = 0usize;
    let mut total_bytes = 0usize;

    for entry_res in entries {
        let entry = entry_res.map_err(|e| e.to_string())?;
        if !entry.header().entry_type().is_file() {
            continue;
        }

        let target = {
            let path = entry.path().map_err(|e| e.to_string())?;
            let is_svg = path.extension().and_then(|e| e.to_str()) == Some("svg")
                && path
                    .parent()
                    .and_then(|p| p.file_name())
                    .and_then(|n| n.to_str())
                    == Some("svg")
                && path
                    .parent()
                    .and_then(|p| p.parent())
                    .and_then(|p| p.file_name())
                    .and_then(|n| n.to_str())
                    == Some("assets");

            if !is_svg {
                continue;
            }

            let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !is_safe_svg_filename(file_name) {
                continue;
            }
            dest_dir.join(file_name)
        };

        if count >= MAX_SVG_FILES {
            return Err("Twemoji archive exceeded maximum SVG file count.".to_string());
        }

        let mut svg_bytes = Vec::new();
        entry
            .take((MAX_SINGLE_SVG_BYTES + 1) as u64)
            .read_to_end(&mut svg_bytes)
            .map_err(|e| e.to_string())?;
        if svg_bytes.len() > MAX_SINGLE_SVG_BYTES {
            return Err("Twemoji SVG entry exceeded maximum single-file size.".to_string());
        }
        total_bytes = total_bytes.saturating_add(svg_bytes.len());
        if total_bytes > MAX_TOTAL_SVG_BYTES {
            return Err("Twemoji extraction exceeded maximum total unpacked size.".to_string());
        }

        fs::write(&target, &svg_bytes).map_err(|e| e.to_string())?;
        count += 1;
    }

    fs::write(READY_MARKER, b"ok").map_err(|e| e.to_string())?;
    Ok(count)
}
