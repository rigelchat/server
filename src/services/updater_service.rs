use std::cmp::Ordering;
use std::fmt::Write as _;
use std::fs;
use std::io::{Cursor, Read};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use flate2::read::GzDecoder;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tar::Archive;
use tokio::sync::watch;
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::settings::SettingsStore;

const GITHUB_REPO: &str = "rigelchat/server";
const BIN_NAME: &str = "rigel-server";
const MAX_UPDATE_ARCHIVE_BYTES: u64 = 100 * 1024 * 1024;
const MAX_CHECKSUM_BYTES: usize = 4096;
const MAX_API_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const GITHUB_RELEASES_PER_PAGE: usize = 100;

#[derive(Debug, Clone)]
pub struct ReleaseAssetInfo {
    pub name: String,
    pub download_url: String,
    pub size: u64,
}

#[derive(Debug, Clone)]
pub struct ReleaseInfo {
    pub tag_name: String,
    pub html_url: String,
    pub published_at: Option<String>,
    pub prerelease: bool,
    pub body: String,
    pub archive_asset: Option<ReleaseAssetInfo>,
    pub checksum_asset: Option<ReleaseAssetInfo>,
}

#[derive(Debug, Clone)]
pub struct UpdateCheckResult {
    pub current_version: String,
    pub target_triple: Option<&'static str>,
    pub release: ReleaseInfo,
    pub update_available: bool,
}

#[derive(Debug, Clone, Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
    size: u64,
}

#[derive(Debug, Clone, Deserialize)]
struct GithubRelease {
    tag_name: String,
    html_url: String,
    published_at: Option<String>,
    draft: bool,
    prerelease: bool,
    body: Option<String>,
    assets: Vec<GithubAsset>,
}

pub const fn current_target_triple() -> Option<&'static str> {
    #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "musl"))]
    {
        return Some("x86_64-unknown-linux-musl");
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
    {
        return Some("x86_64-unknown-linux-gnu");
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64", target_env = "gnu"))]
    {
        return Some("aarch64-unknown-linux-gnu");
    }
    #[cfg(all(target_os = "linux", target_arch = "arm", target_env = "musl"))]
    {
        return Some("arm-unknown-linux-musleabihf");
    }
    #[cfg(all(target_os = "linux", target_arch = "arm", target_env = "gnu"))]
    {
        return Some("armv7-unknown-linux-gnueabihf");
    }
    #[cfg(all(target_os = "linux", target_arch = "riscv64", target_env = "gnu"))]
    {
        return Some("riscv64gc-unknown-linux-gnu");
    }
    #[cfg(all(target_os = "android", target_arch = "aarch64"))]
    {
        return Some("aarch64-linux-android");
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        return Some("aarch64-apple-darwin");
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        return Some("x86_64-apple-darwin");
    }
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        return Some("x86_64-pc-windows-msvc");
    }
    #[cfg(all(target_os = "windows", target_arch = "x86"))]
    {
        return Some("i686-pc-windows-msvc");
    }
    #[allow(unreachable_code)]
    None
}

pub fn expected_asset_names(target: &str) -> (String, String) {
    let ext = if target.contains("windows") {
        "zip"
    } else {
        "tar.gz"
    };
    (
        format!("{BIN_NAME}-{target}.{ext}"),
        format!("{BIN_NAME}-{target}.sha256"),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SemVer {
    major: u64,
    minor: u64,
    patch: u64,
    pre: Option<String>,
}

fn parse_semver(raw: &str) -> Option<SemVer> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    let without_build = trimmed.split('+').next()?;
    let (core, pre) = match without_build.split_once('-') {
        Some((c, p)) => (c, (!p.is_empty()).then(|| p.to_string())),
        None => (without_build, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(SemVer {
        major,
        minor,
        patch,
        pre,
    })
}

fn compare_pre(a: &str, b: &str) -> Ordering {
    let mut ia = a.split('.');
    let mut ib = b.split('.');
    loop {
        match (ia.next(), ib.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(sa), Some(sb)) => {
                let ord = match (sa.parse::<u64>(), sb.parse::<u64>()) {
                    (Ok(na), Ok(nb)) => na.cmp(&nb),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => sa.cmp(sb),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

fn compare_semver(va: &SemVer, vb: &SemVer) -> Ordering {
    let core = (va.major, va.minor, va.patch).cmp(&(vb.major, vb.minor, vb.patch));
    if core != Ordering::Equal {
        return core;
    }
    match (&va.pre, &vb.pre) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(pa), Some(pb)) => compare_pre(pa, pb),
    }
}

pub fn compare_versions(a: &str, b: &str) -> Option<Ordering> {
    let va = parse_semver(a)?;
    let vb = parse_semver(b)?;
    Some(compare_semver(&va, &vb))
}

fn is_allowed_github_host(host: &str) -> bool {
    let lower = host.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "api.github.com"
            | "github.com"
            | "codeload.github.com"
            | "objects.githubusercontent.com"
            | "release-assets.githubusercontent.com"
    ) || lower.ends_with(".githubusercontent.com")
}

fn is_allowed_github_url(url: &reqwest::Url) -> bool {
    url.scheme() == "https" && url.host_str().is_some_and(is_allowed_github_host)
}

fn is_allowed_github_url_str(raw: &str) -> bool {
    reqwest::Url::parse(raw)
        .ok()
        .is_some_and(|u| is_allowed_github_url(&u))
}

fn build_http_client(timeout_secs: u64) -> Result<reqwest::Client, String> {
    let redirect_policy = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 5 {
            return attempt.error("Too many redirects");
        }
        if !is_allowed_github_url(attempt.url()) {
            return attempt.error("Blocked redirect to untrusted host or non-HTTPS URL");
        }
        attempt.follow()
    });

    reqwest::Client::builder()
        .timeout(Duration::from_secs(timeout_secs))
        .redirect(redirect_policy)
        .user_agent(format!("{BIN_NAME}/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| format!("Failed to build HTTP client: {e}"))
}

async fn read_bounded_body(
    mut resp: reqwest::Response,
    max_bytes: usize,
    label: &str,
) -> Result<Vec<u8>, String> {
    if let Some(len) = resp.content_length()
        && len as usize > max_bytes
    {
        return Err(format!("{label} exceeds maximum allowed size."));
    }
    let mut out = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("Failed to read {label} body: {e}"))?
    {
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err(format!("{label} exceeds maximum allowed size."));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

pub async fn check_for_updates(include_prerelease: bool) -> Result<UpdateCheckResult, String> {
    let client = build_http_client(15)?;
    let release = fetch_github_release(&client, include_prerelease).await?;

    let target = current_target_triple();
    let (archive_asset, checksum_asset) = match target {
        Some(triple) => {
            let (archive_name, sha_name) = expected_asset_names(triple);
            let archive = release
                .assets
                .iter()
                .find(|a| a.name == archive_name)
                .map(|a| ReleaseAssetInfo {
                    name: a.name.clone(),
                    download_url: a.browser_download_url.clone(),
                    size: a.size,
                });
            let checksum =
                release
                    .assets
                    .iter()
                    .find(|a| a.name == sha_name)
                    .map(|a| ReleaseAssetInfo {
                        name: a.name.clone(),
                        download_url: a.browser_download_url.clone(),
                        size: a.size,
                    });
            (archive, checksum)
        }
        None => (None, None),
    };

    let current_version = env!("CARGO_PKG_VERSION").to_string();
    let update_available =
        compare_versions(&current_version, &release.tag_name) == Some(Ordering::Less);

    Ok(UpdateCheckResult {
        current_version,
        target_triple: target,
        release: ReleaseInfo {
            tag_name: release.tag_name,
            html_url: release.html_url,
            published_at: release.published_at,
            prerelease: release.prerelease,
            body: release.body.unwrap_or_default(),
            archive_asset,
            checksum_asset,
        },
        update_available,
    })
}

fn is_prerelease_release(release: &GithubRelease) -> bool {
    release.prerelease || parse_semver(&release.tag_name).is_some_and(|v| v.pre.is_some())
}

fn compare_github_releases(a: &GithubRelease, b: &GithubRelease) -> Ordering {
    // GitHub's /releases list is not strictly SemVer-ordered (e.g. alpha.9 can precede alpha.10),
    // so rank valid SemVer tags explicitly and fall back to published_at for ties or non-SemVer tags.
    let ver_ord = match (parse_semver(&a.tag_name), parse_semver(&b.tag_name)) {
        (Some(va), Some(vb)) => compare_semver(&va, &vb),
        (Some(_), None) => Ordering::Greater,
        (None, Some(_)) => Ordering::Less,
        (None, None) => Ordering::Equal,
    };
    if ver_ord != Ordering::Equal {
        return ver_ord;
    }
    a.published_at.cmp(&b.published_at)
}

fn select_latest_release(
    releases: Vec<GithubRelease>,
    include_prerelease: bool,
) -> Result<GithubRelease, String> {
    let mut saw_prerelease = false;
    let mut best: Option<GithubRelease> = None;

    for release in releases {
        if release.draft {
            continue;
        }
        if !include_prerelease && is_prerelease_release(&release) {
            saw_prerelease = true;
            continue;
        }
        let is_newer = match &best {
            None => true,
            Some(current) => compare_github_releases(&release, current) == Ordering::Greater,
        };
        if is_newer {
            best = Some(release);
        }
    }

    best.ok_or_else(|| {
        if !include_prerelease && saw_prerelease {
            "No stable GitHub releases found (pre-releases exist; pass --prerelease or toggle Pre-releases to include them).".to_string()
        } else {
            "No published GitHub releases found.".to_string()
        }
    })
}

async fn fetch_github_release(
    client: &reqwest::Client,
    include_prerelease: bool,
) -> Result<GithubRelease, String> {
    let list_url = format!(
        "https://api.github.com/repos/{GITHUB_REPO}/releases?per_page={GITHUB_RELEASES_PER_PAGE}"
    );
    let resp = client
        .get(&list_url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| format!("Failed to reach GitHub Releases API: {e}"))?
        .error_for_status()
        .map_err(|e| format!("GitHub Releases API error: {e}"))?;

    let bytes = read_bounded_body(resp, MAX_API_RESPONSE_BYTES, "GitHub releases response").await?;
    let releases: Vec<GithubRelease> = serde_json::from_slice(&bytes)
        .map_err(|e| format!("Failed to parse GitHub releases JSON: {e}"))?;
    let fetched_count = releases.len();

    match select_latest_release(releases, include_prerelease) {
        Ok(best) => Ok(best),
        Err(err) if !include_prerelease && fetched_count == GITHUB_RELEASES_PER_PAGE => {
            // If >100 pre-releases exist above the newest stable release, consult /releases/latest.
            let latest_url = format!("https://api.github.com/repos/{GITHUB_REPO}/releases/latest");
            let resp = client
                .get(&latest_url)
                .header("Accept", "application/vnd.github+json")
                .send()
                .await
                .map_err(|e| format!("Failed to reach GitHub Releases API: {e}"))?;

            if resp.status().is_success() {
                let bytes =
                    read_bounded_body(resp, MAX_API_RESPONSE_BYTES, "GitHub release response")
                        .await?;
                let release = serde_json::from_slice::<GithubRelease>(&bytes)
                    .map_err(|e| format!("Failed to parse GitHub release JSON: {e}"))?;
                if !release.draft && !is_prerelease_release(&release) {
                    return Ok(release);
                }
            } else if resp.status() != reqwest::StatusCode::NOT_FOUND {
                return Err(format!("GitHub API returned status {}", resp.status()));
            }
            Err(err)
        }
        Err(err) => Err(err),
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        let _ = write!(out, "{b:02x}");
    }
    out
}

pub fn parse_sha256_file(raw: &str) -> Result<String, String> {
    let token = raw
        .split_whitespace()
        .next()
        .ok_or_else(|| "Checksum file is empty.".to_string())?
        .trim()
        .to_ascii_lowercase();
    if token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Checksum file does not contain a valid SHA-256 hex digest.".to_string());
    }
    Ok(token)
}

pub fn extract_binary_from_tar_gz(archive_bytes: &[u8]) -> Result<Vec<u8>, String> {
    let gz = GzDecoder::new(Cursor::new(archive_bytes));
    let mut archive = Archive::new(gz);
    let entries = archive
        .entries()
        .map_err(|e| format!("Failed to read tar.gz entries: {e}"))?;

    for entry_res in entries {
        let entry = entry_res.map_err(|e| format!("Corrupt tar entry: {e}"))?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry
            .path()
            .map_err(|e| format!("Invalid tar entry path: {e}"))?;
        if path.file_name().and_then(|n| n.to_str()) != Some(BIN_NAME) {
            continue;
        }
        let mut out = Vec::new();
        entry
            .take(MAX_UPDATE_ARCHIVE_BYTES + 1)
            .read_to_end(&mut out)
            .map_err(|e| format!("Failed to extract binary: {e}"))?;
        if out.len() as u64 > MAX_UPDATE_ARCHIVE_BYTES {
            return Err("Extracted binary exceeds maximum allowed size.".to_string());
        }
        if out.is_empty() {
            return Err("Extracted binary is empty.".to_string());
        }
        return Ok(out);
    }

    Err(format!(
        "Archive does not contain a '{BIN_NAME}' executable."
    ))
}

pub async fn apply_update(release: &ReleaseInfo) -> Result<PathBuf, String> {
    let archive = release.archive_asset.as_ref().ok_or_else(|| {
        format!(
            "No pre-built binary found for this platform. Download manually from {}",
            release.html_url
        )
    })?;
    if !archive.name.ends_with(".tar.gz") {
        return Err(format!(
            "Automatic in-place update is supported for .tar.gz archives only. Download {} from {}",
            archive.name, release.html_url
        ));
    }
    let checksum = release.checksum_asset.as_ref().ok_or_else(|| {
        "Release is missing its .sha256 checksum asset; refusing unverified update.".to_string()
    })?;

    if !is_allowed_github_url_str(&archive.download_url)
        || !is_allowed_github_url_str(&checksum.download_url)
    {
        return Err(
            "Refusing to download update from untrusted host or non-HTTPS URL.".to_string(),
        );
    }
    if archive.size > MAX_UPDATE_ARCHIVE_BYTES {
        return Err("Update archive exceeds maximum allowed size.".to_string());
    }

    let current_exe = std::env::current_exe()
        .map_err(|e| format!("Failed to resolve current executable path: {e}"))?;
    let exe_dir = current_exe
        .parent()
        .ok_or_else(|| "Current executable has no parent directory.".to_string())?
        .to_path_buf();

    let client = build_http_client(120)?;

    let sha_resp = client
        .get(&checksum.download_url)
        .send()
        .await
        .map_err(|e| format!("Failed to download checksum: {e}"))?
        .error_for_status()
        .map_err(|e| format!("Checksum download error: {e}"))?;
    let sha_bytes = read_bounded_body(sha_resp, MAX_CHECKSUM_BYTES, "Checksum file").await?;
    let sha_text = std::str::from_utf8(&sha_bytes)
        .map_err(|_| "Checksum file is not valid UTF-8.".to_string())?;
    let expected_sha = parse_sha256_file(sha_text)?;

    let archive_resp = client
        .get(&archive.download_url)
        .send()
        .await
        .map_err(|e| format!("Failed to download release archive: {e}"))?
        .error_for_status()
        .map_err(|e| format!("Archive download error: {e}"))?;
    let archive_bytes = read_bounded_body(
        archive_resp,
        MAX_UPDATE_ARCHIVE_BYTES as usize,
        "Release archive",
    )
    .await?;

    let target_exe = current_exe.clone();
    tokio::task::spawn_blocking(move || -> Result<PathBuf, String> {
        let actual_sha = sha256_hex(&archive_bytes);
        if actual_sha != expected_sha {
            return Err(format!(
                "SHA-256 verification failed (expected {expected_sha}, got {actual_sha})."
            ));
        }

        let bin_bytes = extract_binary_from_tar_gz(&archive_bytes)?;
        let tmp_path = exe_dir.join(format!(".{BIN_NAME}.update.{}", Uuid::new_v4().simple()));

        if let Err(err) = fs::write(&tmp_path, &bin_bytes) {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!("Failed to write temporary binary: {err}"));
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Err(err) = fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o755)) {
                let _ = fs::remove_file(&tmp_path);
                return Err(format!("Failed to set executable permissions: {err}"));
            }
        }

        if let Err(err) = fs::rename(&tmp_path, &target_exe) {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!(
                "Failed to replace executable {}: {err}",
                target_exe.display()
            ));
        }

        Ok(target_exe)
    })
    .await
    .map_err(|e| format!("Update extraction task failed: {e}"))?
}

pub fn spawn_auto_updater(store: SettingsStore, restart_tx: watch::Sender<bool>) {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(60));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        ticker.tick().await;

        let mut last_check: Option<Instant> = None;

        loop {
            ticker.tick().await;
            let cfg = store.get().updates.clone();
            if !cfg.auto_check && !cfg.auto_update {
                continue;
            }

            let interval = Duration::from_secs(cfg.check_interval_hours.max(1) * 3600);
            if let Some(prev) = last_check
                && prev.elapsed() < interval
            {
                continue;
            }
            last_check = Some(Instant::now());

            match check_for_updates(cfg.include_prerelease).await {
                Ok(res) if !res.update_available => {
                    debug!(
                        current = %res.current_version,
                        latest = %res.release.tag_name,
                        "Auto-update check: already up to date"
                    );
                }
                Ok(res) => {
                    info!(
                        current = %res.current_version,
                        latest = %res.release.tag_name,
                        auto_update = cfg.auto_update,
                        "New rigel-server release available"
                    );
                    if cfg.auto_update {
                        let supports_inplace = res
                            .release
                            .archive_asset
                            .as_ref()
                            .is_some_and(|a| a.name.ends_with(".tar.gz"));
                        if !supports_inplace {
                            warn!(
                                version = %res.release.tag_name,
                                "Auto-update skipped: no .tar.gz binary asset for this platform"
                            );
                            continue;
                        }
                        match apply_update(&res.release).await {
                            Ok(exe_path) => {
                                info!(
                                    path = %exe_path.display(),
                                    version = %res.release.tag_name,
                                    "Auto-update installed successfully; restarting server"
                                );
                                let _ = restart_tx.send(true);
                                break;
                            }
                            Err(err) => {
                                warn!(error = %err, "Automatic update installation failed");
                            }
                        }
                    }
                }
                Err(err) => {
                    warn!(error = %err, "Automatic update check failed");
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_semver_and_prerelease_tags() {
        assert_eq!(compare_versions("0.1.0", "v0.1.0"), Some(Ordering::Equal));
        assert_eq!(compare_versions("0.1.0", "v0.2.0"), Some(Ordering::Less));
        assert_eq!(compare_versions("1.0.0", "v0.9.9"), Some(Ordering::Greater));
        assert_eq!(
            compare_versions("0.2.0-rc.1", "v0.2.0"),
            Some(Ordering::Less)
        );
        assert_eq!(
            compare_versions("0.2.0-rc.2", "v0.2.0-rc.10"),
            Some(Ordering::Less)
        );
        assert_eq!(
            compare_versions("0.1.0-alpha.9", "v0.1.0-alpha.10"),
            Some(Ordering::Less)
        );
        assert_eq!(
            compare_versions("0.1.0-alpha.10+1.ga8e90fa", "v0.1.0-alpha.10"),
            Some(Ordering::Equal)
        );
        assert_eq!(
            compare_versions("0.1.0-alpha.10+1.ga8e90fa", "v0.1.0-alpha.11"),
            Some(Ordering::Less)
        );
        assert_eq!(compare_versions("invalid", "0.1.0"), None);
    }

    fn make_release(
        tag_name: &str,
        draft: bool,
        prerelease: bool,
        published_at: Option<&str>,
    ) -> GithubRelease {
        GithubRelease {
            tag_name: tag_name.to_string(),
            html_url: format!("https://github.com/{GITHUB_REPO}/releases/tag/{tag_name}"),
            published_at: published_at.map(str::to_string),
            draft,
            prerelease,
            body: None,
            assets: Vec::new(),
        }
    }

    #[test]
    fn selects_highest_semver_release_regardless_of_api_order() {
        // Reproduce GitHub API returning v0.1.0-alpha.9 before v0.1.0-alpha.10.
        let releases = vec![
            make_release("v0.1.0-alpha.9", false, true, Some("2026-12-04T10:31:11Z")),
            make_release("v0.1.0-alpha.10", false, true, Some("2026-12-04T12:04:45Z")),
            make_release("v0.1.0-alpha.8", false, true, Some("2026-12-03T22:08:41Z")),
        ];

        let selected = select_latest_release(releases, true).unwrap();
        assert_eq!(selected.tag_name, "v0.1.0-alpha.10");
    }

    #[test]
    fn filters_drafts_and_prereleases_appropriately() {
        let releases = vec![
            make_release("v0.2.0", true, false, Some("2026-12-05T00:00:00Z")),
            make_release("v0.2.0-alpha.1", false, true, Some("2026-12-04T15:00:00Z")),
            make_release("v0.1.0", false, false, Some("2026-12-04T14:00:00Z")),
            make_release("v0.1.0-alpha.10", false, true, Some("2026-12-04T12:00:00Z")),
        ];

        let stable = select_latest_release(releases.clone(), false).unwrap();
        assert_eq!(stable.tag_name, "v0.1.0");

        let pre = select_latest_release(releases, true).unwrap();
        assert_eq!(pre.tag_name, "v0.2.0-alpha.1");

        // Only pre-releases available when stable-only is requested.
        let only_pre = vec![make_release(
            "v0.1.0-alpha.10",
            false,
            false, // Even if GitHub flag was unset, SemVer pre-release tag is skipped.
            Some("2026-12-04T12:00:00Z"),
        )];
        let err = select_latest_release(only_pre, false).unwrap_err();
        assert!(err.contains("pre-releases exist"));
    }

    #[test]
    fn parses_sha256_and_hashes_bytes() {
        let digest = sha256_hex(b"rigel");
        assert_eq!(digest.len(), 64);
        assert_eq!(
            parse_sha256_file(&format!("{digest}  rigel-server.tar.gz\n")).unwrap(),
            digest
        );
        assert!(parse_sha256_file("not-a-hash").is_err());
    }

    #[test]
    fn extracts_binary_from_tar_gz_archive() {
        use flate2::{Compression, write::GzEncoder};
        use tar::{Builder, Header};

        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        {
            let mut tar_builder = Builder::new(&mut gz);
            let payload = b"#!/bin/sh\necho ok\n";
            let mut header = Header::new_gnu();
            header.set_size(payload.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            tar_builder
                .append_data(&mut header, "rigel-server", &payload[..])
                .unwrap();
            tar_builder.finish().unwrap();
        }
        let archive = gz.finish().unwrap();
        let extracted = extract_binary_from_tar_gz(&archive).unwrap();
        assert_eq!(extracted, b"#!/bin/sh\necho ok\n");
    }

    #[test]
    fn github_url_allowlist_enforces_https_and_trusted_hosts() {
        assert!(is_allowed_github_url_str(
            "https://github.com/rigelchat/server/releases/download/v1.0.0/rigel-server.tar.gz"
        ));
        assert!(is_allowed_github_url_str(
            "https://objects.githubusercontent.com/github-production-release-asset/foo"
        ));
        assert!(!is_allowed_github_url_str(
            "http://github.com/rigelchat/server/releases/download/v1.0.0/rigel-server.tar.gz"
        ));
        assert!(!is_allowed_github_url_str(
            "https://github.com.evil.com/rigel-server.tar.gz"
        ));
        assert!(!is_allowed_github_url_str(
            "https://evil.example/rigel-server.tar.gz"
        ));
    }
}
