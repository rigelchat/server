use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use futures_util::stream::{self, StreamExt};
use serde::Deserialize;
use serde_json::Value;
use url::Url;

use crate::AppState;
use crate::constants::flags::{EmbedMediaFlags, PermissionFlags};
use crate::constants::limits::{
    MAX_EXTERNAL_URL_LENGTH, MAX_FAVORITE_GIF_RESOLVE_URLS, MAX_GIF_LOCALE_LENGTH,
    MAX_GIF_QUERY_LENGTH, MAX_GIF_REGISTER_SHARE_ID_LENGTH,
};
use crate::error::{AppError, ValidationCode};
use crate::models::message::{EmbedMedia, EmbedProvider, MessageEmbed};
use crate::models::rest::gifs::{
    GifCategoryTagResponse, GifFeaturedResponse, GifMediaFormat, GifRegisterShareRequest,
    GifResponse, ResolveGifUrlsRequest, ResolveGifUrlsResponse, ResolvedGifEntry,
};
use crate::services::{external_media_service, permission_service};
use crate::utils::snowflake::validate_snowflake;
use crate::utils::validation::{percent_encode_path_segment, reject_control_chars};

const KLIPY_BASE_URL: &str = "https://api.klipy.com/v2";
const KLIPY_PROVIDER_NAME: &str = "klipy";
const DEFAULT_CONTENT_FILTER: &str = "low";
const CLIENT_KEY: &str = "fluxer";
const DEFAULT_COUNTRY: &str = "US";
const MAX_RETRIES: usize = 3;
const BACKOFF_BASE_DELAY: Duration = Duration::from_secs(1);
const KLIPY_RESPONSE_LIMIT_BYTES: usize = 512 * 1024;
const MAX_FEATURED_CATEGORIES: usize = 50;
const FEATURED_CATEGORY_PREVIEW_CONCURRENCY: usize = 8;
const FAVORITE_GIF_RESOLVE_CONCURRENCY: usize = 8;
const KLIPY_FALLBACK_LOCALE: &str = "en_US";

const LIST_SEARCH_TTL: Duration = Duration::from_secs(5 * 60);
const LIST_FEATURED_TTL: Duration = Duration::from_secs(15 * 60);
const CATEGORIES_TTL: Duration = Duration::from_secs(6 * 60 * 60);
const SUGGEST_TTL: Duration = Duration::from_secs(2 * 60);
const RESOLVED_POSITIVE_TTL: Duration = Duration::from_secs(30 * 60);
const RESOLVED_NEGATIVE_TTL: Duration = Duration::from_secs(5 * 60);

const KLIPY_LOCALE_LANGUAGES: [&str; 38] = [
    "ar", "be", "bn", "ca", "cs", "da", "de", "el", "en", "es", "fa", "fi", "fil", "fr", "he",
    "hi", "hr", "hu", "id", "it", "ja", "ko", "ms", "nl", "no", "pl", "pt", "ro", "ru", "sk", "sq",
    "sv", "th", "tr", "uk", "ur", "vi", "zh",
];

const SIZE_KEY_PREFIXES: [(&str, &str); 4] =
    [("hd", ""), ("md", "medium"), ("sm", "tiny"), ("xs", "nano")];
const FILE_FORMATS: [&str; 4] = ["webm", "mp4", "webp", "gif"];
const MEDIA_FORMAT_PREFERENCE: [&str; 17] = [
    "webm",
    "mp4",
    "webp",
    "gif",
    "mediumgif",
    "tinywebm",
    "tinymp4",
    "tinygif",
    "nanowebm",
    "nanomp4",
    "nanogif",
    "loopedmp4",
    "mediummp4",
    "mediumwebm",
    "mediumwebp",
    "nanowebp",
    "tinywebp",
];

const PREVIEW_FORMAT_PRIORITY: [&str; 17] = [
    "tinywebm",
    "tinymp4",
    "mediumwebm",
    "mediummp4",
    "webm",
    "mp4",
    "loopedmp4",
    "nanowebm",
    "nanomp4",
    "tinywebp",
    "tinygif",
    "mediumwebp",
    "webp",
    "mediumgif",
    "gif",
    "nanowebp",
    "nanogif",
];

const KLIPY_EMBED_THUMBNAIL_PRIORITY: [&str; 8] = [
    "webp",
    "gif",
    "mediumwebp",
    "mediumgif",
    "tinywebp",
    "tinygif",
    "nanowebp",
    "nanogif",
];

const KLIPY_EMBED_VIDEO_PRIORITY: [&str; 8] = [
    "webm",
    "mp4",
    "mediumwebm",
    "mediummp4",
    "tinywebm",
    "tinymp4",
    "nanowebm",
    "nanomp4",
];

static MEDIA_FILTER: LazyLock<String> = LazyLock::new(|| MEDIA_FORMAT_PREFERENCE.join(","));

static KLIPY_HTTP_CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .user_agent("RigelServer/1.0")
        .timeout(Duration::from_secs(20))
        .connect_timeout(Duration::from_secs(5))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
});

struct BoundedTtlCache<V> {
    max_entries: usize,
    entries: HashMap<String, (V, Instant, Duration)>,
}

impl<V: Clone> BoundedTtlCache<V> {
    fn new(max_entries: usize) -> Self {
        Self {
            max_entries,
            entries: HashMap::new(),
        }
    }

    fn get(&mut self, key: &str) -> Option<V> {
        let now = Instant::now();
        match self.entries.get(key) {
            Some((val, inserted_at, ttl)) if now.saturating_duration_since(*inserted_at) < *ttl => {
                Some(val.clone())
            }
            Some(_) => {
                self.entries.remove(key);
                None
            }
            None => None,
        }
    }

    fn insert(&mut self, key: String, val: V, ttl: Duration) {
        let now = Instant::now();
        if self.entries.len() >= self.max_entries && !self.entries.contains_key(&key) {
            self.entries
                .retain(|_, (_, inserted_at, t)| now.saturating_duration_since(*inserted_at) < *t);
            if self.entries.len() >= self.max_entries {
                let to_evict = (self.entries.len() / 4).max(1);
                let mut oldest: Vec<(String, Instant)> = self
                    .entries
                    .iter()
                    .map(|(k, (_, ts, _))| (k.clone(), *ts))
                    .collect();
                oldest.sort_unstable_by_key(|(_, ts)| *ts);
                for (k, _) in oldest.into_iter().take(to_evict) {
                    self.entries.remove(&k);
                }
            }
        }
        self.entries.insert(key, (val, now, ttl));
    }
}

static GIF_LIST_CACHE: LazyLock<Mutex<BoundedTtlCache<Vec<GifResponse>>>> =
    LazyLock::new(|| Mutex::new(BoundedTtlCache::new(256)));
static GIF_CATEGORIES_CACHE: LazyLock<Mutex<BoundedTtlCache<Vec<GifCategoryTagResponse>>>> =
    LazyLock::new(|| Mutex::new(BoundedTtlCache::new(64)));
static GIF_SUGGEST_CACHE: LazyLock<Mutex<BoundedTtlCache<Vec<String>>>> =
    LazyLock::new(|| Mutex::new(BoundedTtlCache::new(256)));
static GIF_RESOLVED_CACHE: LazyLock<Mutex<BoundedTtlCache<Option<GifResponse>>>> =
    LazyLock::new(|| Mutex::new(BoundedTtlCache::new(1024)));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShareKind {
    Gif,
    Clip,
}

impl ShareKind {
    pub const fn resource(self) -> &'static str {
        match self {
            Self::Gif => "gifs",
            Self::Clip => "clips",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharePath {
    pub kind: ShareKind,
    pub slug: String,
}

pub fn parse_klipy_share_path(raw_url: &str) -> Option<SharePath> {
    let url = Url::parse(raw_url).ok()?;
    let host = url.host_str()?;
    if !host.eq_ignore_ascii_case("klipy.com") && !host.eq_ignore_ascii_case("www.klipy.com") {
        return None;
    }
    let mut segments = url.path_segments()?;
    let kind = match segments.next()?.to_ascii_lowercase().as_str() {
        "gif" | "gifs" => ShareKind::Gif,
        "clip" | "clips" => ShareKind::Clip,
        _ => return None,
    };
    let slug = segments.next()?.trim();
    if slug.is_empty() {
        return None;
    }
    Some(SharePath {
        kind,
        slug: slug.to_owned(),
    })
}

pub fn resolve_cache_key(url: &str) -> Option<String> {
    let path = parse_klipy_share_path(url)?;
    Some(format!("{}:{}", path.kind.resource(), path.slug))
}

fn direct_items_url(api_key: &str, kind: ShareKind, slug: &str) -> Result<Url, AppError> {
    let mut url = Url::parse("https://api.klipy.com/api/v1")
        .map_err(|err| AppError::internal(format!("Invalid KLIPY API base URL: {err}")))?;
    url.path_segments_mut()
        .map_err(|()| AppError::internal("KLIPY base URL cannot be a base"))?
        .push(api_key)
        .push(kind.resource())
        .push("items");
    url.query_pairs_mut().append_pair("slugs", slug);
    Ok(url)
}

fn build_klipy_v2_url(endpoint: &str, params: &[(&str, &str)]) -> Result<Url, AppError> {
    let mut url = Url::parse(&format!("{KLIPY_BASE_URL}/{endpoint}"))
        .map_err(|err| AppError::internal(format!("Invalid KLIPY v2 URL: {err}")))?;
    {
        let mut query = url.query_pairs_mut();
        query.append_pair("client_key", CLIENT_KEY);
        query.append_pair("contentfilter", DEFAULT_COUNTRY_FILTER);
        for (k, v) in params {
            query.append_pair(k, v);
        }
    }
    Ok(url)
}

const DEFAULT_COUNTRY_FILTER: &str = DEFAULT_CONTENT_FILTER;

pub fn normalize_locale(raw: Option<&str>) -> String {
    let locale = raw.unwrap_or("en-US").trim();
    let (language, region) = match locale.split_once(['-', '_']) {
        Some((l, r)) => (l, Some(r)),
        None => (locale, None),
    };
    let language = language.to_ascii_lowercase();
    let region = region
        .filter(|r| r.len() == 2 && r.chars().all(|c| c.is_ascii_alphabetic()))
        .map(str::to_ascii_uppercase);

    if language == "zh" {
        return match region.as_deref() {
            Some(r @ ("CN" | "TW" | "HK")) => format!("zh_{r}"),
            _ => "zh_CN".to_owned(),
        };
    }
    if !KLIPY_LOCALE_LANGUAGES.contains(&language.as_str()) {
        return KLIPY_FALLBACK_LOCALE.to_owned();
    }
    match region {
        Some(r) => format!("{language}_{r}"),
        None if language == "en" => KLIPY_FALLBACK_LOCALE.to_owned(),
        None => language,
    }
}

pub fn normalize_country(raw_header: Option<&str>) -> String {
    match raw_header.map(str::trim) {
        Some(c) if c.len() == 2 && c.bytes().all(|b| b.is_ascii_alphabetic()) => {
            c.to_ascii_uppercase()
        }
        _ => DEFAULT_COUNTRY.to_owned(),
    }
}

fn require_gifs_enabled(state: &AppState, is_bot: bool) -> Result<&str, AppError> {
    if is_bot {
        return Err(AppError::access_denied());
    }
    let settings = state.settings();
    if !settings.gif.enabled {
        return Err(AppError::feature_temporarily_disabled(
            "GIFs are currently disabled on this instance.",
        ));
    }
    let Some(key) = state.config.klipy_api_key.as_deref() else {
        return Err(AppError::feature_temporarily_disabled(
            "GIF provider is not configured on this instance.",
        ));
    };
    Ok(key)
}

fn validate_locale_opt(locale: Option<&str>) -> Result<String, AppError> {
    if let Some(raw) = locale {
        let trimmed = raw.trim();
        if trimmed.chars().count() > MAX_GIF_LOCALE_LENGTH {
            return Err(AppError::validation(
                "locale",
                ValidationCode::StringLengthInvalid,
                format!("Locale must not exceed {MAX_GIF_LOCALE_LENGTH} characters."),
            ));
        }
        reject_control_chars("locale", trimmed)?;
    }
    Ok(normalize_locale(locale))
}

fn validate_search_q(raw: &str) -> Result<&str, AppError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_GIF_QUERY_LENGTH {
        return Err(AppError::validation(
            "q",
            ValidationCode::StringLengthInvalid,
            format!("Query must be between 1 and {MAX_GIF_QUERY_LENGTH} characters."),
        ));
    }
    reject_control_chars("q", trimmed)?;
    Ok(trimmed)
}

#[derive(Debug, Deserialize)]
struct ResultsResponse {
    #[serde(default)]
    results: Vec<Value>,
}

#[derive(Debug, Deserialize)]
struct TagsResponse {
    #[serde(default)]
    tags: Vec<Value>,
}

#[derive(Debug, Deserialize)]
struct KlipyGif {
    id: Value,
    #[serde(default)]
    slug: Option<String>,
    #[serde(default)]
    title: String,
    #[serde(default)]
    itemurl: Option<String>,
    #[serde(default)]
    file: Option<BTreeMap<String, KlipyFileGroup>>,
    #[serde(default)]
    file_meta: Option<BTreeMap<String, KlipyFileMeta>>,
    #[serde(default)]
    media_formats: Option<BTreeMap<String, KlipyMediaEntry>>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum KlipyFileGroup {
    Sized(BTreeMap<String, KlipyMediaEntry>),
    Flat(KlipyMediaEntry),
}

#[derive(Debug, Deserialize)]
struct KlipyFileMeta {
    #[serde(default)]
    width: Option<i32>,
    #[serde(default)]
    height: Option<i32>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum KlipyMediaEntry {
    Url(String),
    Object {
        #[serde(default)]
        url: Option<String>,
        #[serde(default)]
        width: Option<i32>,
        #[serde(default)]
        height: Option<i32>,
        #[serde(default)]
        dims: Option<[i32; 2]>,
    },
}

#[derive(Debug, Deserialize)]
struct KlipyCategoryTag {
    searchterm: String,
}

#[derive(Debug, Deserialize)]
struct DirectGifResponse {
    #[serde(default)]
    data: Option<DirectGifItems>,
}

#[derive(Debug, Deserialize)]
struct DirectGifItems {
    #[serde(default)]
    data: Vec<KlipyGif>,
}

impl KlipyMediaEntry {
    fn media_parts(&self, meta: Option<&KlipyFileMeta>) -> Option<(&str, i32, i32)> {
        match self {
            KlipyMediaEntry::Url(url) => {
                let src = url.trim();
                if src.is_empty() {
                    return None;
                }
                let meta = meta?;
                let (w, h) = valid_dimensions(meta.width?, meta.height?)?;
                Some((src, w, h))
            }
            KlipyMediaEntry::Object {
                url,
                width,
                height,
                dims,
            } => {
                let src = url.as_deref().map(str::trim).filter(|u| !u.is_empty())?;
                let from_dims = (*dims).and_then(|[w, h]| valid_dimensions(w, h));
                let from_fields = (*width)
                    .zip(*height)
                    .and_then(|(w, h)| valid_dimensions(w, h));
                let (w, h) = from_dims.or(from_fields)?;
                Some((src, w, h))
            }
        }
    }
}

fn valid_dimensions(width: i32, height: i32) -> Option<(i32, i32)> {
    (width > 0 && height > 0).then_some((width, height))
}

fn public_format_key(size: &str, format: &str) -> Option<String> {
    if !FILE_FORMATS.contains(&format) {
        return None;
    }
    let prefix = SIZE_KEY_PREFIXES
        .iter()
        .find(|(known, _)| *known == size)
        .map(|(_, p)| *p)?;
    Some(format!("{prefix}{format}"))
}

fn klipy_id_as_string(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => {
            let t = s.trim();
            (!t.is_empty()).then(|| t.to_owned())
        }
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn build_share_url_with_type(kind: ShareKind, slug: &str) -> String {
    let encoded_slug = percent_encode_path_segment(slug);
    format!("https://klipy.com/{}/{encoded_slug}", kind.resource())
}

fn transform_klipy_gif(
    public_http_url: &str,
    auth_secret: &str,
    input: KlipyGif,
    fallback_path: Option<&SharePath>,
) -> Option<GifResponse> {
    let parsed_path = input.itemurl.as_deref().and_then(parse_klipy_share_path);
    let resolved_path = parsed_path.as_ref().or(fallback_path);
    let explicit_slug = input
        .slug
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let fallback_id = klipy_id_as_string(&input.id)?;
    let normalized_slug = explicit_slug
        .or_else(|| resolved_path.map(|p| p.slug.as_str()))
        .unwrap_or(fallback_id.as_str())
        .to_owned();
    let normalized_type = resolved_path.map(|p| p.kind).unwrap_or(ShareKind::Gif);
    let normalized_url = if resolved_path.is_some() || explicit_slug.is_some() {
        build_share_url_with_type(normalized_type, &normalized_slug)
    } else {
        input
            .itemurl
            .clone()
            .unwrap_or_else(|| build_share_url_with_type(normalized_type, &normalized_slug))
    };

    let mut media = BTreeMap::new();
    let mut preferred: Option<GifMediaFormat> = None;
    let to_fmt =
        |entry: &KlipyMediaEntry, meta: Option<&KlipyFileMeta>| -> Option<GifMediaFormat> {
            let (src, width, height) = entry.media_parts(meta)?;
            let proxy_src = external_media_service::build_external_media_proxy_url(
                public_http_url,
                auth_secret,
                src,
            )?;
            Some(GifMediaFormat {
                src: src.to_owned(),
                proxy_src,
                width,
                height,
            })
        };

    if let Some(files) = input.file.as_ref() {
        for (size, _) in SIZE_KEY_PREFIXES {
            let Some(KlipyFileGroup::Sized(bucket)) = files.get(size) else {
                continue;
            };
            for format in FILE_FORMATS {
                let Some(entry) = bucket.get(format) else {
                    continue;
                };
                let Some(mf) = to_fmt(entry, None) else {
                    continue;
                };
                let Some(key) = public_format_key(size, format) else {
                    continue;
                };
                media.entry(key).or_insert_with(|| mf.clone());
                if preferred.is_none() {
                    preferred = Some(mf);
                }
            }
        }
        for format in FILE_FORMATS {
            let Some(KlipyFileGroup::Flat(entry)) = files.get(format) else {
                continue;
            };
            let meta = input.file_meta.as_ref().and_then(|fm| fm.get(format));
            let Some(mf) = to_fmt(entry, meta) else {
                continue;
            };
            media.entry(format.to_owned()).or_insert_with(|| mf.clone());
            if preferred.is_none() {
                preferred = Some(mf);
            }
        }
    }

    if let Some(formats) = input.media_formats.as_ref() {
        for format in MEDIA_FORMAT_PREFERENCE {
            let Some(entry) = formats.get(format) else {
                continue;
            };
            let Some(mf) = to_fmt(entry, None) else {
                continue;
            };
            media.entry(format.to_owned()).or_insert_with(|| mf.clone());
            if preferred.is_none() {
                preferred = Some(mf);
            }
        }
    }

    let top = media.get("webm").cloned().or(preferred)?;
    Some(GifResponse {
        id: normalized_slug.clone(),
        slug: normalized_slug,
        provider: KLIPY_PROVIDER_NAME.to_owned(),
        title: input.title,
        url: normalized_url,
        src: top.src.clone(),
        proxy_src: top.proxy_src.clone(),
        width: top.width,
        height: top.height,
        media,
        placeholder: None,
    })
}

enum KlipyJsonFetch<T> {
    Found(T),
    NotFound,
}

async fn fetch_klipy_json_once<T: serde::de::DeserializeOwned>(
    url: Url,
) -> Result<KlipyJsonFetch<T>, AppError> {
    let mut resp = KLIPY_HTTP_CLIENT
        .get(url)
        .send()
        .await
        .map_err(|_| AppError::service_unavailable("GIF provider request failed."))?;
    if resp.status() == axum::http::StatusCode::NOT_FOUND {
        return Ok(KlipyJsonFetch::NotFound);
    }
    if !resp.status().is_success() {
        return Err(AppError::service_unavailable(
            "GIF provider returned an error response.",
        ));
    }
    if resp
        .content_length()
        .is_some_and(|len| len > KLIPY_RESPONSE_LIMIT_BYTES as u64)
    {
        return Err(AppError::service_unavailable(
            "GIF provider response exceeded maximum size.",
        ));
    }

    let cap = resp
        .content_length()
        .and_then(|l| usize::try_from(l).ok())
        .unwrap_or_default()
        .min(KLIPY_RESPONSE_LIMIT_BYTES);
    let mut bytes = Vec::with_capacity(cap);
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|_| AppError::service_unavailable("Failed reading GIF provider response."))?
    {
        if bytes.len().saturating_add(chunk.len()) > KLIPY_RESPONSE_LIMIT_BYTES {
            return Err(AppError::service_unavailable(
                "GIF provider response exceeded maximum size.",
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    let parsed = serde_json::from_slice::<T>(&bytes)
        .map_err(|_| AppError::service_unavailable("Failed parsing GIF provider response."))?;
    Ok(KlipyJsonFetch::Found(parsed))
}

async fn fetch_klipy_json<T: serde::de::DeserializeOwned>(
    url: Url,
) -> Result<KlipyJsonFetch<T>, AppError> {
    let mut last_err = None;
    for attempt in 0..MAX_RETRIES {
        match fetch_klipy_json_once(url.clone()).await {
            Ok(v) => return Ok(v),
            Err(err) if attempt + 1 < MAX_RETRIES => {
                last_err = Some(err);
                tokio::time::sleep(BACKOFF_BASE_DELAY * 2_u32.pow(attempt as u32)).await;
            }
            Err(err) => return Err(err),
        }
    }
    Err(last_err.unwrap_or_else(|| AppError::service_unavailable("GIF provider failed.")))
}

async fn fetch_klipy_gifs(
    state: &AppState,
    endpoint: &str,
    params: &[(&str, &str)],
) -> Result<Vec<GifResponse>, AppError> {
    let url = build_klipy_v2_url(endpoint, params)?;
    let KlipyJsonFetch::Found(resp) = fetch_klipy_json::<ResultsResponse>(url).await? else {
        return Err(AppError::service_unavailable(
            "GIF provider rejected the configured API key.",
        ));
    };

    let gifs: Vec<GifResponse> = resp
        .results
        .into_iter()
        .filter_map(|v| serde_json::from_value::<KlipyGif>(v).ok())
        .filter_map(|g| {
            transform_klipy_gif(
                &state.config.public_http_url,
                &state.config.auth_secret,
                g,
                None,
            )
        })
        .collect();

    cache_resolved_gifs(&gifs);
    Ok(gifs)
}

fn cache_resolved_gifs(gifs: &[GifResponse]) {
    let mut resolved = GIF_RESOLVED_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    for gif in gifs {
        if let Some(key) = resolve_cache_key(&gif.url) {
            resolved.insert(key, Some(gif.clone()), RESOLVED_POSITIVE_TTL);
        }
    }
}

pub async fn search_gifs(
    state: &AppState,
    is_bot: bool,
    q: &str,
    locale: Option<&str>,
    country: &str,
) -> Result<Vec<GifResponse>, AppError> {
    let api_key = require_gifs_enabled(state, is_bot)?;
    let q = validate_search_q(q)?;
    let locale = validate_locale_opt(locale)?;
    let cache_key = format!("search:{locale}:{country}:{q}");

    if let Some(cached) = GIF_LIST_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&cache_key)
    {
        return Ok(cached);
    }

    let gifs = fetch_klipy_gifs(
        state,
        "search",
        &[
            ("key", api_key),
            ("q", q),
            ("country", country),
            ("locale", &locale),
            ("limit", "50"),
            ("media_filter", MEDIA_FILTER.as_str()),
        ],
    )
    .await?;

    GIF_LIST_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(cache_key, gifs.clone(), LIST_SEARCH_TTL);

    Ok(gifs)
}

pub async fn trending_gifs(
    state: &AppState,
    is_bot: bool,
    locale: Option<&str>,
    country: &str,
) -> Result<Vec<GifResponse>, AppError> {
    let api_key = require_gifs_enabled(state, is_bot)?;
    let locale = validate_locale_opt(locale)?;
    let cache_key = format!("trending:{locale}:{country}");

    if let Some(cached) = GIF_LIST_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&cache_key)
    {
        return Ok(cached);
    }

    let gifs = fetch_klipy_gifs(
        state,
        "featured",
        &[
            ("key", api_key),
            ("country", country),
            ("locale", &locale),
            ("limit", "50"),
            ("media_filter", MEDIA_FILTER.as_str()),
        ],
    )
    .await?;

    GIF_LIST_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(cache_key, gifs.clone(), LIST_FEATURED_TTL);

    Ok(gifs)
}

pub async fn featured_gifs(
    state: &AppState,
    is_bot: bool,
    locale: Option<&str>,
    country: &str,
) -> Result<GifFeaturedResponse, AppError> {
    let api_key = require_gifs_enabled(state, is_bot)?;
    let locale = validate_locale_opt(locale)?;

    let gifs_key = format!("featured_gifs:{locale}:{country}");
    let categories_key = format!("featured_categories:{locale}");

    let cached_gifs = GIF_LIST_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&gifs_key);
    let cached_categories = GIF_CATEGORIES_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&categories_key);

    let gifs = match cached_gifs {
        Some(v) => v,
        None => {
            let fetched = fetch_klipy_gifs(
                state,
                "featured",
                &[
                    ("key", api_key),
                    ("country", country),
                    ("locale", &locale),
                    ("limit", "1"),
                    ("media_filter", MEDIA_FILTER.as_str()),
                ],
            )
            .await?;
            GIF_LIST_CACHE
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(gifs_key, fetched.clone(), LIST_FEATURED_TTL);
            fetched
        }
    };

    let categories = match cached_categories {
        Some(v) => v,
        None => {
            let url = build_klipy_v2_url(
                "categories",
                &[
                    ("key", api_key),
                    ("country", DEFAULT_COUNTRY),
                    ("locale", &locale),
                    ("type", "featured"),
                ],
            )?;
            let KlipyJsonFetch::Found(resp) = fetch_klipy_json::<TagsResponse>(url).await? else {
                return Err(AppError::service_unavailable(
                    "GIF provider rejected the configured API key.",
                ));
            };

            let mut seen = HashSet::new();
            let search_terms: Vec<String> = resp
                .tags
                .into_iter()
                .filter_map(|v| serde_json::from_value::<KlipyCategoryTag>(v).ok())
                .map(|t| t.searchterm.trim().to_owned())
                .filter(|t| !t.is_empty())
                .filter(|t| seen.insert(t.clone()))
                .take(MAX_FEATURED_CATEGORIES)
                .collect();

            let built: Vec<GifCategoryTagResponse> = stream::iter(search_terms)
                .map(|term| {
                    let locale_ref = &locale;
                    async move {
                        let gif = fetch_klipy_gifs(
                            state,
                            "search",
                            &[
                                ("key", api_key),
                                ("q", &term),
                                ("country", DEFAULT_COUNTRY),
                                ("locale", locale_ref),
                                ("limit", "1"),
                                ("media_filter", MEDIA_FILTER.as_str()),
                            ],
                        )
                        .await
                        .ok()
                        .and_then(|mut list| list.drain(..).next());

                        GifCategoryTagResponse {
                            src: gif.as_ref().map(|g| g.src.clone()).unwrap_or_default(),
                            proxy_src: gif
                                .as_ref()
                                .map(|g| g.proxy_src.clone())
                                .unwrap_or_default(),
                            gif,
                            name: term,
                        }
                    }
                })
                .buffered(FEATURED_CATEGORY_PREVIEW_CONCURRENCY)
                .collect()
                .await;

            GIF_CATEGORIES_CACHE
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(categories_key, built.clone(), CATEGORIES_TTL);
            built
        }
    };

    Ok(GifFeaturedResponse { gifs, categories })
}

pub async fn suggest_gifs(
    state: &AppState,
    is_bot: bool,
    q: &str,
    locale: Option<&str>,
) -> Result<Vec<String>, AppError> {
    let api_key = require_gifs_enabled(state, is_bot)?;
    let q = validate_search_q(q)?;
    let locale = validate_locale_opt(locale)?;
    let cache_key = format!("suggest:{locale}:{q}");

    if let Some(cached) = GIF_SUGGEST_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&cache_key)
    {
        return Ok(cached);
    }

    let url = build_klipy_v2_url(
        "autocomplete",
        &[("key", api_key), ("q", q), ("locale", &locale)],
    )?;
    let KlipyJsonFetch::Found(resp) = fetch_klipy_json::<ResultsResponse>(url).await? else {
        return Err(AppError::service_unavailable(
            "GIF provider rejected the configured API key.",
        ));
    };

    let suggestions: Vec<String> = resp
        .results
        .into_iter()
        .filter_map(|v| v.as_str().map(ToOwned::to_owned))
        .collect();

    GIF_SUGGEST_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(cache_key, suggestions.clone(), SUGGEST_TTL);

    Ok(suggestions)
}

pub async fn register_share(
    state: &AppState,
    is_bot: bool,
    payload: GifRegisterShareRequest,
    country: &str,
) -> Result<(), AppError> {
    let api_key = require_gifs_enabled(state, is_bot)?;
    let id = payload.id.trim();
    if id.is_empty() || id.chars().count() > MAX_GIF_REGISTER_SHARE_ID_LENGTH {
        return Err(AppError::validation(
            "id",
            ValidationCode::StringLengthInvalid,
            format!(
                "Share identifier must be between 1 and {MAX_GIF_REGISTER_SHARE_ID_LENGTH} characters."
            ),
        ));
    }
    reject_control_chars("id", id)?;

    let q = payload.q.as_deref().map(str::trim).unwrap_or("");
    if q.chars().count() > MAX_GIF_QUERY_LENGTH {
        return Err(AppError::validation(
            "q",
            ValidationCode::StringLengthInvalid,
            format!("Query must not exceed {MAX_GIF_QUERY_LENGTH} characters."),
        ));
    }
    reject_control_chars("q", q)?;
    let locale = validate_locale_opt(payload.locale.as_deref())?;

    let url = build_klipy_v2_url(
        "registershare",
        &[
            ("key", api_key),
            ("id", id),
            ("country", country),
            ("locale", &locale),
            ("q", q),
        ],
    )?;

    let resp = KLIPY_HTTP_CLIENT
        .get(url)
        .send()
        .await
        .map_err(|_| AppError::service_unavailable("GIF registershare request failed."))?;
    if !resp.status().is_success() {
        return Err(AppError::service_unavailable(
            "GIF registershare returned an error status.",
        ));
    }
    Ok(())
}

pub fn resolve_klipy_cached(raw_url: &str) -> Option<GifResponse> {
    let key = resolve_cache_key(raw_url)?;
    GIF_RESOLVED_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .flatten()
}

pub async fn resolve_klipy_by_url(
    state: &AppState,
    raw_url: &str,
) -> Result<Option<GifResponse>, AppError> {
    let Some(path) = parse_klipy_share_path(raw_url) else {
        return Ok(None);
    };
    let settings = state.settings();
    if !settings.gif.enabled {
        return Ok(None);
    }
    let Some(api_key) = state.config.klipy_api_key.as_deref() else {
        return Ok(None);
    };

    let cache_key = format!("{}:{}", path.kind.resource(), path.slug);
    if let Some(cached) = GIF_RESOLVED_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&cache_key)
    {
        return Ok(cached);
    }

    let url = direct_items_url(api_key, path.kind, &path.slug)?;
    let result = match fetch_klipy_json::<DirectGifResponse>(url).await? {
        KlipyJsonFetch::NotFound => None,
        KlipyJsonFetch::Found(resp) => {
            resp.data
                .and_then(|d| d.data.into_iter().next())
                .and_then(|gif| {
                    transform_klipy_gif(
                        &state.config.public_http_url,
                        &state.config.auth_secret,
                        gif,
                        Some(&path),
                    )
                })
        }
    };

    let ttl = if result.is_some() {
        RESOLVED_POSITIVE_TTL
    } else {
        RESOLVED_NEGATIVE_TTL
    };
    GIF_RESOLVED_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(cache_key, result.clone(), ttl);

    Ok(result)
}

fn infer_format_content_type(format_key: &str) -> &'static str {
    match format_key {
        "gif" | "mediumgif" | "tinygif" | "nanogif" => "image/gif",
        "webp" | "mediumwebp" | "tinywebp" | "nanowebp" => "image/webp",
        "mp4" | "mediummp4" | "tinymp4" | "nanomp4" | "loopedmp4" => "video/mp4",
        "webm" | "mediumwebm" | "tinywebm" | "nanowebm" => "video/webm",
        _ => "",
    }
}

fn format_key_from_content_type(ct: &str) -> Option<&'static str> {
    match ct {
        "image/gif" => Some("gif"),
        "image/webp" => Some("webp"),
        "video/webm" => Some("webm"),
        "video/mp4" => Some("mp4"),
        _ => None,
    }
}

pub fn build_embed_from_gif_item(gif: &GifResponse) -> MessageEmbed {
    let find_media = |priority: &[&str]| -> Option<EmbedMedia> {
        for key in priority {
            if let Some(fmt) = gif.media.get(*key) {
                let ct = infer_format_content_type(key);
                let content_type = (!ct.is_empty()).then(|| ct.to_string());
                let is_img = ct.starts_with("image/");
                return Some(EmbedMedia {
                    url: fmt.src.clone(),
                    proxy_url: Some(fmt.proxy_src.clone()),
                    width: Some(fmt.width.max(0) as u32),
                    height: Some(fmt.height.max(0) as u32),
                    content_type,
                    content_hash: None,
                    description: None,
                    placeholder: gif.placeholder.clone(),
                    duration: None,
                    flags: is_img.then_some(EmbedMediaFlags::IS_ANIMATED.bits()),
                });
            }
        }
        None
    };

    let thumbnail = find_media(&KLIPY_EMBED_THUMBNAIL_PRIORITY);
    let video = find_media(&KLIPY_EMBED_VIDEO_PRIORITY);

    MessageEmbed {
        kind: "gifv".to_string(),
        url: Some(gif.url.clone()),
        // Omit `title` so Fluxer treats gifv as media-only (`EmbedGifv`) rather than a RichEmbed card.
        title: None,
        provider: Some(EmbedProvider {
            name: Some("KLIPY".to_string()),
            url: Some("https://klipy.com".to_string()),
        }),
        thumbnail,
        video,
        ..Default::default()
    }
}

fn unresolved_favorite_gif_entry(url: String) -> ResolvedGifEntry {
    ResolvedGifEntry {
        proxy_url: url.clone(),
        url,
        width: 0,
        height: 0,
        media: BTreeMap::new(),
        content_type: String::new(),
        placeholder: None,
    }
}

fn favorite_gif_entry_from_gif_response(gif: GifResponse, fallback_url: &str) -> ResolvedGifEntry {
    let picked = PREVIEW_FORMAT_PRIORITY
        .iter()
        .find_map(|key| {
            gif.media
                .get(*key)
                .filter(|f| {
                    !f.src.is_empty() && !f.proxy_src.is_empty() && f.width > 0 && f.height > 0
                })
                .map(|f| (*key, f))
        })
        .or_else(|| {
            gif.media.iter().find_map(|(k, f)| {
                (!f.src.is_empty() && !f.proxy_src.is_empty() && f.width > 0 && f.height > 0)
                    .then_some((k.as_str(), f))
            })
        });

    let url = if gif.url.is_empty() {
        fallback_url.to_string()
    } else {
        gif.url
    };

    let (proxy_url, width, height, content_type) = match picked {
        Some((key, fmt)) => (
            fmt.proxy_src.clone(),
            fmt.width,
            fmt.height,
            infer_format_content_type(key).to_string(),
        ),
        None => (gif.proxy_src, gif.width, gif.height, String::new()),
    };

    ResolvedGifEntry {
        url,
        proxy_url,
        width,
        height,
        media: gif.media,
        content_type,
        placeholder: gif.placeholder,
    }
}

async fn resolve_own_attachment_favorite(
    state: &AppState,
    user_id: &str,
    raw_url: &str,
) -> Option<ResolvedGifEntry> {
    let parsed = Url::parse(raw_url).ok()?;
    if !external_media_service::is_own_media_url(&state.config.public_http_url, &parsed) {
        return None;
    }

    let media_path = parsed.path().strip_prefix("/media/attachments/")?;
    let mut parts = media_path.split('/');
    let channel_id = parts.next()?;
    let attachment_id = parts.next()?;
    if validate_snowflake("channel_id", channel_id).is_err()
        || validate_snowflake("attachment_id", attachment_id).is_err()
    {
        return Some(unresolved_favorite_gif_entry(raw_url.to_string()));
    }

    let channel_guild: Option<String> =
        sqlx::query_scalar("SELECT guild_id FROM channels WHERE id = ?")
            .bind(channel_id)
            .fetch_optional(&state.db)
            .await
            .ok()
            .flatten();
    let Some(guild_id) = channel_guild else {
        return Some(unresolved_favorite_gif_entry(raw_url.to_string()));
    };

    if permission_service::require_channel_permission_with_ctx(
        state,
        &guild_id,
        channel_id,
        user_id,
        PermissionFlags::VIEW_CHANNEL,
    )
    .await
    .is_err()
    {
        return Some(unresolved_favorite_gif_entry(raw_url.to_string()));
    }

    let att: Option<(Option<String>, Option<u32>, Option<u32>)> = sqlx::query_as(
        "SELECT content_type, width, height FROM message_attachments WHERE id = ? AND channel_id = ? LIMIT 1",
    )
    .bind(attachment_id)
    .bind(channel_id)
    .fetch_optional(&state.db)
    .await
    .ok()
    .flatten();

    let Some((ct_opt, w_opt, h_opt)) = att else {
        return Some(unresolved_favorite_gif_entry(raw_url.to_string()));
    };
    let ct = ct_opt.unwrap_or_default();
    let width = i32::try_from(w_opt.unwrap_or(0)).unwrap_or(0);
    let height = i32::try_from(h_opt.unwrap_or(0)).unwrap_or(0);

    let mut media = BTreeMap::new();
    if width > 0
        && height > 0
        && let Some(fmt_key) = format_key_from_content_type(&ct)
    {
        media.insert(
            fmt_key.to_string(),
            GifMediaFormat {
                src: raw_url.to_string(),
                proxy_src: raw_url.to_string(),
                width,
                height,
            },
        );
    }

    Some(ResolvedGifEntry {
        url: raw_url.to_string(),
        proxy_url: raw_url.to_string(),
        width,
        height,
        media,
        content_type: ct,
        placeholder: None,
    })
}

async fn resolve_single_favorite_gif(
    state: &AppState,
    user_id: &str,
    raw_url: &str,
) -> ResolvedGifEntry {
    if parse_klipy_share_path(raw_url).is_some() {
        if let Ok(Some(gif)) = resolve_klipy_by_url(state, raw_url).await {
            return favorite_gif_entry_from_gif_response(gif, raw_url);
        }
        return unresolved_favorite_gif_entry(raw_url.to_string());
    }

    if let Some(own) = resolve_own_attachment_favorite(state, user_id, raw_url).await {
        return own;
    }

    let Ok(meta) = external_media_service::probe_external_media(raw_url).await else {
        return unresolved_favorite_gif_entry(raw_url.to_string());
    };
    let Some(proxy_url) = external_media_service::build_external_media_proxy_url(
        &state.config.public_http_url,
        &state.config.auth_secret,
        &meta.url,
    ) else {
        return unresolved_favorite_gif_entry(raw_url.to_string());
    };

    let width = i32::try_from(meta.width.unwrap_or(0)).unwrap_or(0);
    let height = i32::try_from(meta.height.unwrap_or(0)).unwrap_or(0);
    let content_type = meta.content_type.unwrap_or_default();
    let mut media = BTreeMap::new();
    if width > 0
        && height > 0
        && let Some(key) = format_key_from_content_type(&content_type)
    {
        media.insert(
            key.to_string(),
            GifMediaFormat {
                src: meta.url.clone(),
                proxy_src: proxy_url.clone(),
                width,
                height,
            },
        );
    }

    ResolvedGifEntry {
        url: meta.url,
        proxy_url,
        width,
        height,
        media,
        content_type,
        placeholder: None,
    }
}

pub async fn resolve_favorite_gifs(
    state: &AppState,
    user_id: &str,
    is_bot: bool,
    payload: ResolveGifUrlsRequest,
) -> Result<ResolveGifUrlsResponse, AppError> {
    if is_bot {
        return Err(AppError::access_denied());
    }
    if payload.urls.is_empty() || payload.urls.len() > MAX_FAVORITE_GIF_RESOLVE_URLS {
        return Err(AppError::validation(
            "urls",
            ValidationCode::ValueMustBeIntegerInRange,
            format!("urls must contain between 1 and {MAX_FAVORITE_GIF_RESOLVE_URLS} items."),
        ));
    }
    for (idx, raw) in payload.urls.iter().enumerate() {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.len() > MAX_EXTERNAL_URL_LENGTH {
            return Err(AppError::validation(
                format!("urls.{idx}"),
                ValidationCode::UrlLengthInvalid,
                "Invalid GIF URL length.",
            ));
        }
        reject_control_chars("urls", trimmed)?;
        if Url::parse(trimmed)
            .ok()
            .filter(|u| matches!(u.scheme(), "http" | "https"))
            .is_none()
        {
            return Err(AppError::validation(
                format!("urls.{idx}"),
                ValidationCode::InvalidUrlFormat,
                "URL must be an http or https URL.",
            ));
        }
    }

    let mut unique_urls: Vec<String> = Vec::with_capacity(payload.urls.len());
    let mut seen: HashSet<String> = HashSet::with_capacity(payload.urls.len());
    for url in &payload.urls {
        let trimmed = url.trim().to_string();
        if seen.insert(trimmed.clone()) {
            unique_urls.push(trimmed);
        }
    }

    let resolved: HashMap<String, ResolvedGifEntry> = stream::iter(unique_urls)
        .map(|u| async move {
            let entry = resolve_single_favorite_gif(state, user_id, &u).await;
            (u, entry)
        })
        .buffer_unordered(FAVORITE_GIF_RESOLVE_CONCURRENCY)
        .collect()
        .await;

    let entries = payload
        .urls
        .iter()
        .map(|u| {
            let trimmed = u.trim();
            resolved
                .get(trimmed)
                .cloned()
                .unwrap_or_else(|| unresolved_favorite_gif_entry(trimmed.to_string()))
        })
        .collect();

    Ok(ResolveGifUrlsResponse { entries })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_locale_matches_klipy_supported_languages() {
        assert_eq!(normalize_locale(None), "en_US");
        assert_eq!(normalize_locale(Some("en-US")), "en_US");
        assert_eq!(normalize_locale(Some("fr-FR")), "fr_FR");
        assert_eq!(normalize_locale(Some("fr")), "fr");
        assert_eq!(normalize_locale(Some("zh-TW")), "zh_TW");
        assert_eq!(normalize_locale(Some("zh-foo")), "zh_CN");
        assert_eq!(normalize_locale(Some("xx-YY")), "en_US");
    }

    #[test]
    fn parse_klipy_share_path_accepts_gif_and_clip_urls() {
        assert_eq!(
            parse_klipy_share_path("https://klipy.com/gifs/happy-cat-123"),
            Some(SharePath {
                kind: ShareKind::Gif,
                slug: "happy-cat-123".to_string()
            })
        );
        assert_eq!(
            parse_klipy_share_path("https://www.klipy.com/clips/funny-clip"),
            Some(SharePath {
                kind: ShareKind::Clip,
                slug: "funny-clip".to_string()
            })
        );
        assert_eq!(parse_klipy_share_path("https://example.com/gifs/abc"), None);
    }

    #[test]
    fn transform_klipy_gif_maps_file_buckets_and_builds_gifv_embed() {
        let raw: KlipyGif = serde_json::from_value(serde_json::json!({
            "id": 999,
            "slug": "happy-cat-123",
            "title": "Happy Cat",
            "itemurl": "https://klipy.com/gifs/happy-cat-123",
            "file": {
                "hd": {
                    "webm": { "url": "https://cdn.klipy.com/hd.webm", "width": 640, "height": 360 },
                    "webp": { "url": "https://cdn.klipy.com/hd.webp", "width": 640, "height": 360 }
                },
                "sm": {
                    "gif": { "url": "https://cdn.klipy.com/sm.gif", "width": 220, "height": 124 }
                }
            }
        }))
        .unwrap();

        let gif = transform_klipy_gif(
            "https://chat.example.org",
            "secret_key_that_is_at_least_32_characters",
            raw,
            None,
        )
        .expect("transformed gif");

        assert_eq!(gif.provider, "klipy");
        assert_eq!(gif.slug, "happy-cat-123");
        assert_eq!(gif.url, "https://klipy.com/gifs/happy-cat-123");
        assert_eq!(gif.src, "https://cdn.klipy.com/hd.webm");
        assert!(
            gif.proxy_src
                .starts_with("https://chat.example.org/media/external/")
        );
        assert!(gif.media.contains_key("tinygif"));
        assert!(gif.media.contains_key("webp"));

        let embed = build_embed_from_gif_item(&gif);
        assert_eq!(embed.kind, "gifv");
        assert!(embed.title.is_none());
        assert_eq!(
            embed.provider.as_ref().unwrap().name.as_deref(),
            Some("KLIPY")
        );
        assert_eq!(
            embed.thumbnail.as_ref().unwrap().content_type.as_deref(),
            Some("image/webp")
        );
        assert_eq!(
            embed.thumbnail.as_ref().unwrap().flags,
            Some(EmbedMediaFlags::IS_ANIMATED.bits())
        );
        assert_eq!(
            embed.video.as_ref().unwrap().content_type.as_deref(),
            Some("video/webm")
        );
    }
}
