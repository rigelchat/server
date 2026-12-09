use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures_util::StreamExt;
use hmac::{Hmac, KeyInit, Mac};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use sha2::{Digest, Sha256};
use tokio::net::lookup_host;
use url::{Host, Url};

use crate::AppState;
use crate::error::AppError;
use crate::routes::media::{MediaQuery, matches_if_none_match};
use crate::services::media_service::{
    self, MediaAssetKind, MediaImageFormat, MediaTransformOptions, ServedMedia,
};

type HmacSha256 = Hmac<Sha256>;

const OPAQUE_PREFIX: &str = "v2/";
const MAX_URL_LEN: usize = 4096;
const ALLOWED_PUBLIC_URL_PORTS: [u16; 2] = [80, 443];
const EXTERNAL_FETCH_REDIRECT_LIMIT: usize = 5;
const MAX_QUERY_SEGMENTS: usize = 32;
const MAX_PUBLIC_DNS_ADDRESSES: usize = 64;
const MAX_PUBLIC_HOSTNAME_BYTES: usize = 253;
const MAX_PUBLIC_HOSTNAME_LABEL_BYTES: usize = 63;

const MAX_EXTERNAL_TRANSFORM_INPUT_BYTES: usize = 16 * 1024 * 1024;
const MAX_EXTERNAL_PASSTHROUGH_BYTES: usize = 64 * 1024 * 1024;
const EXTERNAL_SNIFF_BYTES: usize = 8192;

const TRANSFORM_CACHE_MAX_ENTRIES: usize = 256;
const TRANSFORM_CACHE_MAX_BYTES: usize = 32 * 1024 * 1024;
const TRANSFORM_CACHE_TTL: Duration = Duration::from_secs(15 * 60);

const META_CACHE_MAX_ENTRIES: usize = 512;
const META_CACHE_TTL: Duration = Duration::from_secs(30 * 60);

const NON_PUBLIC_IPV4_SUBNETS: &[(Ipv4Addr, u32)] = &[
    (Ipv4Addr::UNSPECIFIED, 8),
    (Ipv4Addr::new(10, 0, 0, 0), 8),
    (Ipv4Addr::new(100, 64, 0, 0), 10),
    (Ipv4Addr::new(127, 0, 0, 0), 8),
    (Ipv4Addr::new(169, 254, 0, 0), 16),
    (Ipv4Addr::new(172, 16, 0, 0), 12),
    (Ipv4Addr::new(192, 0, 0, 0), 24),
    (Ipv4Addr::new(192, 0, 2, 0), 24),
    (Ipv4Addr::new(192, 88, 99, 0), 24),
    (Ipv4Addr::new(192, 168, 0, 0), 16),
    (Ipv4Addr::new(198, 18, 0, 0), 15),
    (Ipv4Addr::new(198, 51, 100, 0), 24),
    (Ipv4Addr::new(203, 0, 113, 0), 24),
    (Ipv4Addr::new(224, 0, 0, 0), 4),
    (Ipv4Addr::new(240, 0, 0, 0), 4),
];

const PUBLIC_IPV4_SPECIAL_USE_EXCEPTIONS: &[(Ipv4Addr, u32)] = &[
    (Ipv4Addr::new(192, 0, 0, 9), 32),
    (Ipv4Addr::new(192, 0, 0, 10), 32),
];

const IPV6_GLOBAL_UNICAST_SUBNETS: &[(Ipv6Addr, u32)] =
    &[(Ipv6Addr::new(0x2000, 0, 0, 0, 0, 0, 0, 0), 3)];

const NON_PUBLIC_IPV6_SUBNETS: &[(Ipv6Addr, u32)] = &[
    (Ipv6Addr::UNSPECIFIED, 96),
    (Ipv6Addr::new(0x0064, 0xff9b, 1, 0, 0, 0, 0, 0), 48),
    (Ipv6Addr::new(0x0100, 0, 0, 0, 0, 0, 0, 0), 63),
    (Ipv6Addr::new(0x2001, 0, 0, 0, 0, 0, 0, 0), 23),
    (Ipv6Addr::new(0x2001, 0x0db8, 0, 0, 0, 0, 0, 0), 32),
    (Ipv6Addr::new(0x2002, 0, 0, 0, 0, 0, 0, 0), 16),
    (Ipv6Addr::new(0x3fff, 0, 0, 0, 0, 0, 0, 0), 20),
    (Ipv6Addr::new(0x5f00, 0, 0, 0, 0, 0, 0, 0), 16),
    (Ipv6Addr::new(0xfc00, 0, 0, 0, 0, 0, 0, 0), 7),
    (Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 0), 10),
    (Ipv6Addr::new(0xfec0, 0, 0, 0, 0, 0, 0, 0), 10),
    (Ipv6Addr::new(0xff00, 0, 0, 0, 0, 0, 0, 0), 8),
];

const PUBLIC_IPV6_SPECIAL_USE_EXCEPTIONS: &[(Ipv6Addr, u32)] = &[
    (Ipv6Addr::new(0x2001, 1, 0, 0, 0, 0, 0, 1), 128),
    (Ipv6Addr::new(0x2001, 1, 0, 0, 0, 0, 0, 2), 128),
    (Ipv6Addr::new(0x2001, 1, 0, 0, 0, 0, 0, 3), 128),
    (Ipv6Addr::new(0x2001, 3, 0, 0, 0, 0, 0, 0), 32),
    (Ipv6Addr::new(0x2001, 4, 0x0112, 0, 0, 0, 0, 0), 48),
    (Ipv6Addr::new(0x2001, 0x20, 0, 0, 0, 0, 0, 0), 28),
    (Ipv6Addr::new(0x2001, 0x30, 0, 0, 0, 0, 0, 0), 28),
];

fn ipv4_in(address: Ipv4Addr, prefix: Ipv4Addr, bits: u32) -> bool {
    let mask = if bits == 0 {
        0
    } else {
        u32::MAX << (32 - bits)
    };
    (u32::from_be_bytes(address.octets()) & mask) == (u32::from_be_bytes(prefix.octets()) & mask)
}

fn ipv6_in(address: Ipv6Addr, prefix: Ipv6Addr, bits: u32) -> bool {
    let mask = if bits == 0 {
        0
    } else {
        u128::MAX << (128 - bits)
    };
    (u128::from_be_bytes(address.octets()) & mask) == (u128::from_be_bytes(prefix.octets()) & mask)
}

fn is_blocked_ipv4(address: Ipv4Addr) -> bool {
    if PUBLIC_IPV4_SPECIAL_USE_EXCEPTIONS
        .iter()
        .any(|(prefix, bits)| ipv4_in(address, *prefix, *bits))
    {
        return false;
    }
    NON_PUBLIC_IPV4_SUBNETS
        .iter()
        .any(|(prefix, bits)| ipv4_in(address, *prefix, *bits))
}

fn embedded_ipv4(address: Ipv6Addr) -> Option<Ipv4Addr> {
    if !ipv6_in(address, Ipv6Addr::new(0x0064, 0xff9b, 0, 0, 0, 0, 0, 0), 96) {
        return None;
    }
    let o = address.octets();
    Some(Ipv4Addr::new(o[12], o[13], o[14], o[15]))
}

fn is_blocked_ipv6(address: Ipv6Addr) -> bool {
    if let Some(mapped) = address.to_ipv4_mapped() {
        return is_blocked_ipv4(mapped);
    }
    if let Some(embedded) = embedded_ipv4(address) {
        return is_blocked_ipv4(embedded);
    }
    if PUBLIC_IPV6_SPECIAL_USE_EXCEPTIONS
        .iter()
        .any(|(prefix, bits)| ipv6_in(address, *prefix, *bits))
    {
        return false;
    }
    if !IPV6_GLOBAL_UNICAST_SUBNETS
        .iter()
        .any(|(prefix, bits)| ipv6_in(address, *prefix, *bits))
    {
        return true;
    }
    NON_PUBLIC_IPV6_SUBNETS
        .iter()
        .any(|(prefix, bits)| ipv6_in(address, *prefix, *bits))
}

pub fn is_public_ip(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(addr) => !is_blocked_ipv4(addr),
        IpAddr::V6(addr) => !is_blocked_ipv6(addr),
    }
}

pub fn is_valid_public_hostname(host: &str) -> bool {
    if host.is_empty() || host.len() > MAX_PUBLIC_HOSTNAME_BYTES || !host.contains('.') {
        return false;
    }
    let mut last = "";
    for label in host.split('.') {
        if label.is_empty() || label.len() > MAX_PUBLIC_HOSTNAME_LABEL_BYTES {
            return false;
        }
        let bytes = label.as_bytes();
        if !bytes[0].is_ascii_alphanumeric() || !bytes[bytes.len() - 1].is_ascii_alphanumeric() {
            return false;
        }
        if !bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'-')
        {
            return false;
        }
        last = label;
    }
    !last.bytes().all(|byte| byte.is_ascii_digit())
}

#[derive(Clone, Copy, Debug)]
struct PinnedResolveError(&'static str);

impl std::fmt::Display for PinnedResolveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for PinnedResolveError {}

struct PinnedDnsResolver;

impl Resolve for PinnedDnsResolver {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let host = name.as_str().to_owned();
            let err_box = |msg: &'static str| -> Box<dyn std::error::Error + Send + Sync> {
                Box::new(PinnedResolveError(msg))
            };
            let looked_up = lookup_host((host.as_str(), 0))
                .await
                .map_err(|_| err_box("host lookup failed"))?;

            let mut screened = Vec::with_capacity(MAX_PUBLIC_DNS_ADDRESSES);
            for addr in looked_up {
                if screened.len() == MAX_PUBLIC_DNS_ADDRESSES {
                    return Err(err_box("host resolved to too many network addresses"));
                }
                if !is_public_ip(addr.ip()) {
                    return Err(err_box("host resolved to a blocked network address"));
                }
                screened.push(addr);
            }
            if screened.is_empty() {
                return Err(err_box("host resolved to no network addresses"));
            }
            let addrs: Addrs = Box::new(screened.into_iter());
            Ok(addrs)
        })
    }
}

static EXTERNAL_HTTP_CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .dns_resolver(Arc::new(PinnedDnsResolver))
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(20))
        .user_agent("RigelMediaProxy/1.0")
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
});

pub fn validate_public_http_url(raw: &str) -> Result<Url, AppError> {
    if raw.is_empty() || raw.len() > MAX_URL_LEN || raw.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(AppError::access_denied());
    }

    let mut parsed = Url::parse(raw).map_err(|_| AppError::access_denied())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(AppError::access_denied());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(AppError::access_denied());
    }
    let Some(port) = parsed.port_or_known_default() else {
        return Err(AppError::access_denied());
    };
    if !ALLOWED_PUBLIC_URL_PORTS.contains(&port) {
        return Err(AppError::access_denied());
    }

    match parsed.host() {
        Some(Host::Ipv4(v4)) => {
            if !is_public_ip(IpAddr::V4(v4)) {
                return Err(AppError::access_denied());
            }
        }
        Some(Host::Ipv6(v6)) => {
            if !is_public_ip(IpAddr::V6(v6)) {
                return Err(AppError::access_denied());
            }
        }
        Some(Host::Domain(domain)) => {
            let trimmed = domain.trim_end_matches('.').to_ascii_lowercase();
            if !is_valid_public_hostname(&trimmed) {
                return Err(AppError::access_denied());
            }
        }
        None => return Err(AppError::access_denied()),
    }

    parsed.set_fragment(None);
    Ok(parsed)
}

fn signing_key(auth_secret: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"rigel-external-media-v1:");
    hasher.update(auth_secret.as_bytes());
    hasher.finalize().into()
}

fn create_signature(input: &str, secret: &[u8]) -> Option<String> {
    let mut mac = HmacSha256::new_from_slice(secret).ok()?;
    mac.update(input.as_bytes());
    Some(URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes()))
}

fn verify_signature(input: &str, provided: &str, secret: &[u8]) -> bool {
    let Some(expected) = create_signature(input, secret) else {
        return false;
    };
    if expected.len() != provided.len() {
        return false;
    }
    expected
        .bytes()
        .zip(provided.bytes())
        .fold(0u8, |diff, (a, b)| diff | (a ^ b))
        == 0
}

fn percent_encode_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'!'
            | b'~'
            | b'*'
            | b'\''
            | b'('
            | b')' => out.push(byte as char),
            _ => {
                use std::fmt::Write as _;
                let _ = write!(out, "%{byte:02X}");
            }
        }
    }
    out
}

fn hex_val(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

fn percent_decode(input: &str) -> Vec<u8> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let ch = bytes[i];
        if ch == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(ch);
        i += 1;
    }
    out
}

fn percent_decode_string(input: &str) -> String {
    String::from_utf8_lossy(&percent_decode(input)).into_owned()
}

pub fn build_external_media_proxy_path(input_url: &str) -> Option<String> {
    let (scheme, remainder) = input_url.split_once("://")?;
    if scheme.is_empty() || remainder.is_empty() {
        return None;
    }
    let fetchable = remainder.split_once('#').map_or(remainder, |(h, _)| h);
    let (authority_and_path, query) = match fetchable.split_once('?') {
        Some((head, tail)) => (head, (!tail.is_empty()).then_some(tail)),
        None => (fetchable, None),
    };
    let (authority, path) = match authority_and_path.split_once('/') {
        Some((a, p)) => (a, p),
        None => (authority_and_path, ""),
    };
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    if host.is_empty() {
        return None;
    }

    let mut segments = Vec::new();
    if let Some(q) = query {
        segments.push(percent_encode_component(&format!("?{q}")));
    }
    segments.push(scheme.to_owned());
    segments.push(host.to_owned());
    if !path.is_empty() {
        segments.push(
            path.split('/')
                .map(percent_encode_component)
                .collect::<Vec<_>>()
                .join("/"),
        );
    }
    Some(segments.join("/"))
}

pub fn is_own_media_url(public_http_url: &str, target: &Url) -> bool {
    let media_base = format!("{}/media", public_http_url.trim_end_matches('/'));
    let Ok(base) = Url::parse(&media_base) else {
        return false;
    };
    let same_host = match (base.host_str(), target.host_str()) {
        (Some(bh), Some(th)) => bh.eq_ignore_ascii_case(th),
        _ => false,
    };
    same_host
        && base.scheme().eq_ignore_ascii_case(target.scheme())
        && base.port_or_known_default() == target.port_or_known_default()
        && target
            .path()
            .strip_prefix(base.path().trim_end_matches('/'))
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

pub fn build_external_media_proxy_url(
    public_http_url: &str,
    auth_secret: &str,
    input_url: &str,
) -> Option<String> {
    let parsed = Url::parse(input_url).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    if is_own_media_url(public_http_url, &parsed) {
        return Some(parsed.to_string());
    }
    let path = build_external_media_proxy_path(parsed.as_str())?;
    let key = signing_key(auth_secret);
    let sig = create_signature(&path, &key)?;
    Some(format!(
        "{}/media/external/{sig}/{path}",
        public_http_url.trim_end_matches('/')
    ))
}

fn is_scheme_segment(part: &str) -> bool {
    let mut bytes = part.bytes();
    bytes
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic())
        && bytes.all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'.' | b'-'))
}

fn segmented_protocol_index(parts: &[&str]) -> Option<usize> {
    parts.iter().enumerate().find_map(|(index, part)| {
        let legacy_query = index == 0 && part.contains("%3D");
        (!legacy_query && is_scheme_segment(part)).then_some(index)
    })
}

fn reconstruct_segmented_at(parts: &[&str], protocol_index: usize) -> Option<String> {
    if protocol_index + 1 >= parts.len() {
        return None;
    }
    let protocol = parts[protocol_index];
    let host_port = percent_decode_string(parts[protocol_index + 1]);
    let query_raw = parts[..protocol_index].join("/");
    let path_raw = parts[protocol_index + 2..].join("/");
    let query = percent_decode_string(&query_raw);
    let path = percent_decode_string(&path_raw);
    let normalized_query = query.strip_prefix('?').unwrap_or(&query);
    Some(format!(
        "{protocol}://{host_port}/{path}{}{normalized_query}",
        if normalized_query.is_empty() { "" } else { "?" }
    ))
}

fn reconstruct_original_url(proxy_path: &str) -> Option<String> {
    if let Some(encoded) = proxy_path.strip_prefix(OPAQUE_PREFIX) {
        if encoded.is_empty() {
            return None;
        }
        let bytes = URL_SAFE_NO_PAD.decode(encoded).ok()?;
        return String::from_utf8(bytes).ok();
    }
    let parts: Vec<&str> = proxy_path.split('/').collect();
    let idx = segmented_protocol_index(&parts)?;
    reconstruct_segmented_at(&parts, idx)
}

fn protocol_index_candidates(parts: &[&str]) -> Vec<usize> {
    let default = segmented_protocol_index(parts);
    let mut candidates: Vec<usize> = default.into_iter().collect();
    let starts_with_query = parts
        .first()
        .and_then(|p| p.get(..3))
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("%3F"));
    if starts_with_query {
        let last = parts.len().saturating_sub(1).min(MAX_QUERY_SEGMENTS);
        candidates.extend(
            (1..last).filter(|&index| Some(index) != default && is_scheme_segment(parts[index])),
        );
    }
    candidates
}

pub fn verify_signed_proxy_path(
    proxy_path: &str,
    signature: &str,
    auth_secret: &str,
) -> Result<Url, AppError> {
    if proxy_path.is_empty() || signature.is_empty() || proxy_path.len() > MAX_URL_LEN * 2 {
        return Err(AppError::access_denied());
    }
    let key = signing_key(auth_secret);
    let reconstructed = if verify_signature(proxy_path, signature, &key) {
        reconstruct_original_url(proxy_path)
    } else if !proxy_path.starts_with(OPAQUE_PREFIX) {
        let parts: Vec<&str> = proxy_path.split('/').collect();
        protocol_index_candidates(&parts)
            .into_iter()
            .find_map(|idx| {
                let url = reconstruct_segmented_at(&parts, idx)?;
                let canonical = build_external_media_proxy_path(&url)?;
                if verify_signature(&canonical, signature, &key)
                    && reconstruct_original_url(&canonical).as_deref() == Some(url.as_str())
                {
                    Some(url)
                } else {
                    None
                }
            })
    } else {
        None
    };

    let raw_url = reconstructed.ok_or_else(AppError::access_denied)?;
    validate_public_http_url(&raw_url)
}

#[derive(Clone, Hash, PartialEq, Eq)]
struct TransformCacheKey {
    url: String,
    size: Option<u32>,
    width: Option<u32>,
    height: Option<u32>,
    format: Option<&'static str>,
    quality: Option<u8>,
    animated: bool,
}

#[derive(Clone)]
struct CachedTransformEntry {
    served: ServedMedia,
    inserted_at: Instant,
    last_used: Instant,
}

struct TransformCache {
    entries: HashMap<TransformCacheKey, CachedTransformEntry>,
    total_bytes: usize,
}

impl TransformCache {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            total_bytes: 0,
        }
    }

    fn sweep_expired(&mut self, now: Instant) {
        let expired: Vec<TransformCacheKey> = self
            .entries
            .iter()
            .filter(|(_, e)| now.saturating_duration_since(e.inserted_at) >= TRANSFORM_CACHE_TTL)
            .map(|(k, _)| k.clone())
            .collect();
        for k in expired {
            if let Some(old) = self.entries.remove(&k) {
                self.total_bytes = self.total_bytes.saturating_sub(old.served.bytes.len());
            }
        }
    }

    fn get(&mut self, key: &TransformCacheKey) -> Option<ServedMedia> {
        let now = Instant::now();
        let entry = self.entries.get_mut(key)?;
        if now.saturating_duration_since(entry.inserted_at) >= TRANSFORM_CACHE_TTL {
            let removed = self.entries.remove(key)?;
            self.total_bytes = self.total_bytes.saturating_sub(removed.served.bytes.len());
            return None;
        }
        entry.last_used = now;
        Some(entry.served.clone())
    }

    fn insert(&mut self, key: TransformCacheKey, served: ServedMedia) {
        if served.bytes.len() > TRANSFORM_CACHE_MAX_BYTES / 2 {
            return;
        }
        let now = Instant::now();
        self.sweep_expired(now);

        if let Some(prev) = self.entries.remove(&key) {
            self.total_bytes = self.total_bytes.saturating_sub(prev.served.bytes.len());
        }

        while self.entries.len() >= TRANSFORM_CACHE_MAX_ENTRIES
            || self.total_bytes.saturating_add(served.bytes.len()) > TRANSFORM_CACHE_MAX_BYTES
        {
            let Some(oldest_key) = self
                .entries
                .iter()
                .min_by_key(|(_, e)| e.last_used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some(old) = self.entries.remove(&oldest_key) {
                self.total_bytes = self.total_bytes.saturating_sub(old.served.bytes.len());
            }
        }

        self.total_bytes += served.bytes.len();
        self.entries.insert(
            key,
            CachedTransformEntry {
                served,
                inserted_at: now,
                last_used: now,
            },
        );
    }
}

static EXTERNAL_TRANSFORM_CACHE: LazyLock<Mutex<TransformCache>> =
    LazyLock::new(|| Mutex::new(TransformCache::new()));

#[derive(Debug, Clone)]
pub struct ExternalMediaMeta {
    pub url: String,
    pub content_type: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub animated: bool,
}

#[derive(Clone)]
struct CachedMetaEntry {
    meta: ExternalMediaMeta,
    inserted_at: Instant,
}

static EXTERNAL_META_CACHE: LazyLock<Mutex<HashMap<String, CachedMetaEntry>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn get_cached_meta(url: &str) -> Option<ExternalMediaMeta> {
    let mut map = EXTERNAL_META_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    match map.get(url) {
        Some(e) if now.saturating_duration_since(e.inserted_at) < META_CACHE_TTL => {
            Some(e.meta.clone())
        }
        Some(_) => {
            map.remove(url);
            None
        }
        None => None,
    }
}

fn insert_cached_meta(url: String, meta: ExternalMediaMeta) {
    let mut map = EXTERNAL_META_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    if map.len() >= META_CACHE_MAX_ENTRIES && !map.contains_key(&url) {
        map.retain(|_, v| now.saturating_duration_since(v.inserted_at) < META_CACHE_TTL);
        if map.len() >= META_CACHE_MAX_ENTRIES {
            let mut entries: Vec<(String, Instant)> = map
                .iter()
                .map(|(k, v)| (k.clone(), v.inserted_at))
                .collect();
            entries.sort_unstable_by_key(|(_, ts)| *ts);
            for (k, _) in entries.into_iter().take((map.len() / 4).max(1)) {
                map.remove(&k);
            }
        }
    }
    map.insert(
        url,
        CachedMetaEntry {
            meta,
            inserted_at: now,
        },
    );
}

fn sanitize_single_byte_range(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    if trimmed.len() > 64 || !trimmed.starts_with("bytes=") || trimmed.contains(',') {
        return None;
    }
    let spec = &trimmed["bytes=".len()..];
    let (start, end) = spec.split_once('-')?;
    if (start.is_empty() && end.is_empty())
        || (!start.is_empty() && !start.bytes().all(|b| b.is_ascii_digit()))
        || (!end.is_empty() && !end.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    Some(trimmed)
}

async fn send_upstream_following_redirects(
    initial: Url,
    method: Method,
    range_header: Option<&str>,
) -> Result<(Url, reqwest::Response), AppError> {
    let mut current = initial;
    let mut visited = HashSet::with_capacity(EXTERNAL_FETCH_REDIRECT_LIMIT + 1);

    for _ in 0..=EXTERNAL_FETCH_REDIRECT_LIMIT {
        let canonical = current.to_string();
        if !visited.insert(canonical.clone()) {
            return Err(AppError::service_unavailable(
                "External media redirect loop detected.",
            ));
        }
        validate_public_http_url(&canonical)?;

        let req_method = if method == Method::HEAD {
            reqwest::Method::HEAD
        } else {
            reqwest::Method::GET
        };
        let mut req = EXTERNAL_HTTP_CLIENT.request(req_method, current.clone());
        if let Some(range) = range_header {
            req = req.header(header::RANGE, range);
        }

        let resp = req.send().await.map_err(|err| {
            let mut source: Option<&(dyn std::error::Error + 'static)> = Some(&err);
            while let Some(cur) = source {
                if cur.downcast_ref::<PinnedResolveError>().is_some() {
                    return AppError::access_denied();
                }
                source = cur.source();
            }
            AppError::service_unavailable("Failed to fetch external media.")
        })?;

        let status = resp.status();
        if matches!(
            status,
            StatusCode::MOVED_PERMANENTLY
                | StatusCode::FOUND
                | StatusCode::SEE_OTHER
                | StatusCode::TEMPORARY_REDIRECT
                | StatusCode::PERMANENT_REDIRECT
        ) {
            let location = resp
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    AppError::service_unavailable("External media returned invalid redirect.")
                })?;
            let joined = current
                .join(location)
                .map_err(|_| AppError::access_denied())?;
            current = validate_public_http_url(joined.as_str())?;
            continue;
        }

        return Ok((current, resp));
    }

    Err(AppError::service_unavailable(
        "External media exceeded redirect limit.",
    ))
}

async fn read_bounded_bytes(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, AppError> {
    if let Some(cl) = resp.content_length()
        && cl > max_bytes as u64
    {
        return Err(AppError::service_unavailable(
            "External media exceeds size limit.",
        ));
    }
    let cap = resp
        .content_length()
        .and_then(|cl| usize::try_from(cl).ok())
        .map(|cl| cl.min(max_bytes))
        .unwrap_or(0);
    let mut out = Vec::with_capacity(cap);
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|_| AppError::service_unavailable("Failed reading external media."))?
    {
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err(AppError::service_unavailable(
                "External media exceeds size limit.",
            ));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

fn normalize_content_type(raw: Option<&str>) -> Option<String> {
    raw.and_then(|v| v.split(';').next())
        .map(|v| v.trim().to_ascii_lowercase())
        .filter(|v| !v.is_empty())
}

fn sniff_container_mime(prefix: &[u8]) -> Option<&'static str> {
    if let Some(fmt) = media_service::sniff_image_format_bytes(prefix) {
        return Some(fmt.mime_type());
    }
    if prefix.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        return Some("video/webm");
    }
    if prefix.len() >= 12 && &prefix[4..8] == b"ftyp" {
        return Some("video/mp4");
    }
    None
}

fn is_safe_inline_mime(mime: &str) -> bool {
    matches!(
        mime,
        "image/png"
            | "image/jpeg"
            | "image/jpg"
            | "image/gif"
            | "image/webp"
            | "image/apng"
            | "image/avif"
            | "video/webm"
            | "video/mp4"
            | "video/quicktime"
            | "video/ogg"
            | "audio/mpeg"
            | "audio/ogg"
            | "audio/wav"
            | "audio/webm"
            | "audio/aac"
            | "audio/flac"
    )
}

fn apply_security_headers(headers: &mut HeaderMap) {
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("sandbox; default-src 'none'"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::HeaderName::from_static("cross-origin-resource-policy"),
        HeaderValue::from_static("cross-origin"),
    );
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=86400"),
    );
}

fn served_media_response(served: &ServedMedia, headers: &HeaderMap, method: &Method) -> Response {
    if matches_if_none_match(headers, &served.etag) {
        let mut resp = StatusCode::NOT_MODIFIED.into_response();
        let h = resp.headers_mut();
        if let Ok(etag) = HeaderValue::from_str(&served.etag) {
            h.insert(header::ETAG, etag);
        }
        apply_security_headers(h);
        return resp;
    }

    let body = if *method == Method::HEAD {
        Body::empty()
    } else {
        Body::from(served.bytes.clone())
    };
    let mut resp = Response::new(body);
    *resp.status_mut() = StatusCode::OK;
    let h = resp.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(served.mime));
    if let Ok(cl) = HeaderValue::from_str(&served.bytes.len().to_string()) {
        h.insert(header::CONTENT_LENGTH, cl);
    }
    if let Ok(etag) = HeaderValue::from_str(&served.etag) {
        h.insert(header::ETAG, etag);
    }
    apply_security_headers(h);
    resp
}

pub async fn serve_external_media(
    state: &AppState,
    method: Method,
    sig: &str,
    proxy_path: &str,
    query: &MediaQuery,
    req_headers: &HeaderMap,
) -> Result<Response, AppError> {
    query.reject_invalid_explicit_format()?;
    let target_url = verify_signed_proxy_path(proxy_path, sig, &state.config.auth_secret)?;
    let target_str = target_url.to_string();

    let wants_transform = query.size.is_some()
        || query.width.is_some()
        || query.height.is_some()
        || query.format.is_some()
        || query.fmt.is_some()
        || query.animated.is_some();

    if wants_transform {
        let requested_format = query
            .format
            .as_deref()
            .or(query.fmt.as_deref())
            .and_then(MediaImageFormat::from_name);
        let animated = MediaQuery::parse_bool(query.animated.as_deref()).unwrap_or(true);
        let quality = query.parse_quality();
        let cache_key = TransformCacheKey {
            url: target_str.clone(),
            size: query.size,
            width: query.width,
            height: query.height,
            format: requested_format.map(|f| f.extension()),
            quality,
            animated,
        };

        if let Some(cached) = {
            let mut cache = EXTERNAL_TRANSFORM_CACHE
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            cache.get(&cache_key)
        } {
            return Ok(served_media_response(&cached, req_headers, &method));
        }

        let (_, resp) = send_upstream_following_redirects(target_url, Method::GET, None).await?;
        let status = resp.status();
        if status == StatusCode::NOT_FOUND || status == StatusCode::GONE {
            return Err(AppError::not_found());
        }
        if !status.is_success() {
            return Err(AppError::service_unavailable(
                "External media upstream error.",
            ));
        }

        let bytes = read_bounded_bytes(resp, MAX_EXTERNAL_TRANSFORM_INPUT_BYTES).await?;
        let served = media_service::transform_media_bytes(
            bytes,
            MediaAssetKind::Attachment,
            MediaTransformOptions {
                size: query.size,
                width: query.width,
                height: query.height,
                format: requested_format,
                quality,
                animated,
            },
        )
        .await?;

        {
            let mut cache = EXTERNAL_TRANSFORM_CACHE
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            cache.insert(cache_key, served.clone());
        }

        return Ok(served_media_response(&served, req_headers, &method));
    }

    let range_header = req_headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(sanitize_single_byte_range);

    let (_, mut resp) =
        send_upstream_following_redirects(target_url, method.clone(), range_header).await?;
    let upstream_status = resp.status();
    if upstream_status == StatusCode::NOT_FOUND || upstream_status == StatusCode::GONE {
        return Err(AppError::not_found());
    }
    if upstream_status == StatusCode::RANGE_NOT_SATISFIABLE {
        let mut out = StatusCode::RANGE_NOT_SATISFIABLE.into_response();
        if let Some(cr) = resp.headers().get(header::CONTENT_RANGE) {
            out.headers_mut().insert(header::CONTENT_RANGE, cr.clone());
        }
        apply_security_headers(out.headers_mut());
        return Ok(out);
    }
    if !upstream_status.is_success() {
        return Err(AppError::service_unavailable(
            "External media upstream error.",
        ));
    }

    let upstream_ct = normalize_content_type(
        resp.headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
    );
    let content_length = resp.content_length();
    if content_length.is_some_and(|len| len > MAX_EXTERNAL_PASSTHROUGH_BYTES as u64) {
        return Err(AppError::service_unavailable(
            "External media exceeds maximum proxy stream size.",
        ));
    }
    let upstream_range = resp.headers().get(header::CONTENT_RANGE).cloned();
    let upstream_accept_ranges = resp.headers().get(header::ACCEPT_RANGES).cloned();
    let upstream_etag = resp.headers().get(header::ETAG).cloned();

    if method == Method::HEAD {
        let mime = upstream_ct
            .as_deref()
            .filter(|m| is_safe_inline_mime(m))
            .unwrap_or("application/octet-stream");
        let mut out = Response::new(Body::empty());
        *out.status_mut() = upstream_status;
        let h = out.headers_mut();
        if let Ok(hv) = HeaderValue::from_str(mime) {
            h.insert(header::CONTENT_TYPE, hv);
        }
        if let Some(len) = content_length
            && let Ok(hv) = HeaderValue::from_str(&len.to_string())
        {
            h.insert(header::CONTENT_LENGTH, hv);
        }
        if let Some(cr) = upstream_range {
            h.insert(header::CONTENT_RANGE, cr);
        }
        if let Some(ar) = upstream_accept_ranges {
            h.insert(header::ACCEPT_RANGES, ar);
        }
        if let Some(etag) = upstream_etag {
            h.insert(header::ETAG, etag);
        }
        apply_security_headers(h);
        return Ok(out);
    }

    let mut prefix = Vec::with_capacity(EXTERNAL_SNIFF_BYTES);
    let mut stream_err = false;
    while prefix.len() < EXTERNAL_SNIFF_BYTES {
        match resp.chunk().await {
            Ok(Some(chunk)) => {
                prefix.extend_from_slice(&chunk);
                if prefix.len() > MAX_EXTERNAL_PASSTHROUGH_BYTES {
                    return Err(AppError::service_unavailable(
                        "External media exceeds maximum proxy stream size.",
                    ));
                }
            }
            Err(_) => {
                stream_err = true;
                break;
            }
            Ok(None) => break,
        }
    }
    if stream_err && prefix.is_empty() {
        return Err(AppError::service_unavailable(
            "Failed reading external media stream.",
        ));
    }

    let resolved_mime: String = if let Some(sniffed) = sniff_container_mime(&prefix) {
        sniffed.to_string()
    } else if let Some(ct) = upstream_ct
        && is_safe_inline_mime(&ct)
    {
        ct
    } else {
        "application/octet-stream".to_string()
    };
    let force_attachment = !is_safe_inline_mime(&resolved_mime);

    let total_seen = prefix.len();
    let initial_chunk = Bytes::from(prefix);
    let first_stream =
        futures_util::stream::once(async move { Ok::<Bytes, std::io::Error>(initial_chunk) });
    let tail_stream =
        futures_util::stream::unfold((resp, total_seen), |(mut r, mut seen)| async move {
            match r.chunk().await {
                Ok(Some(chunk)) => {
                    seen = seen.saturating_add(chunk.len());
                    if seen > MAX_EXTERNAL_PASSTHROUGH_BYTES {
                        return Some((
                            Err(std::io::Error::other(
                                "external media stream limit exceeded",
                            )),
                            (r, seen),
                        ));
                    }
                    Some((Ok(chunk), (r, seen)))
                }
                Err(err) => Some((Err(std::io::Error::other(err.to_string())), (r, seen))),
                Ok(None) => None,
            }
        });

    let combined = first_stream.chain(tail_stream);
    let mut out = Response::new(Body::from_stream(combined));
    *out.status_mut() = upstream_status;
    let h = out.headers_mut();
    if let Ok(hv) = HeaderValue::from_str(&resolved_mime) {
        h.insert(header::CONTENT_TYPE, hv);
    }
    if let Some(len) = content_length
        && let Ok(hv) = HeaderValue::from_str(&len.to_string())
    {
        h.insert(header::CONTENT_LENGTH, hv);
    }
    if let Some(cr) = upstream_range {
        h.insert(header::CONTENT_RANGE, cr);
    }
    if let Some(ar) = upstream_accept_ranges {
        h.insert(header::ACCEPT_RANGES, ar);
    }
    if let Some(etag) = upstream_etag {
        h.insert(header::ETAG, etag);
    }
    if force_attachment {
        h.insert(
            header::CONTENT_DISPOSITION,
            HeaderValue::from_static("attachment"),
        );
    }
    apply_security_headers(h);
    Ok(out)
}

pub async fn probe_external_media(raw_url: &str) -> Result<ExternalMediaMeta, AppError> {
    let parsed = validate_public_http_url(raw_url)?;
    let key = parsed.to_string();
    if let Some(cached) = get_cached_meta(&key) {
        return Ok(cached);
    }

    if let Ok((_, head_resp)) =
        send_upstream_following_redirects(parsed.clone(), Method::HEAD, None).await
        && head_resp.status().is_success()
    {
        let ct = normalize_content_type(
            head_resp
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
        );
        if ct.as_deref().is_some_and(|m| m.starts_with("video/")) {
            let meta = ExternalMediaMeta {
                url: key.clone(),
                content_type: ct,
                width: None,
                height: None,
                animated: true,
            };
            insert_cached_meta(key, meta.clone());
            return Ok(meta);
        }
    }

    let (_, resp) = send_upstream_following_redirects(parsed, Method::GET, None).await?;
    if !resp.status().is_success() {
        return Err(AppError::service_unavailable(
            "Failed to resolve external media.",
        ));
    }

    let upstream_ct = normalize_content_type(
        resp.headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
    );
    if upstream_ct
        .as_deref()
        .is_some_and(|m| m.starts_with("video/"))
    {
        let meta = ExternalMediaMeta {
            url: key.clone(),
            content_type: upstream_ct,
            width: None,
            height: None,
            animated: true,
        };
        insert_cached_meta(key, meta.clone());
        return Ok(meta);
    }

    let bytes = read_bounded_bytes(resp, MAX_EXTERNAL_TRANSFORM_INPUT_BYTES).await?;
    let sniffed_ct = sniff_container_mime(&bytes).map(str::to_string);

    let (width, height, animated) =
        if let Some((_fmt, w, h, anim)) = media_service::probe_image_bytes(bytes).await {
            (Some(w), Some(h), anim)
        } else {
            let anim = sniffed_ct
                .as_deref()
                .is_some_and(|m| m.starts_with("video/"));
            (None, None, anim)
        };

    let meta = ExternalMediaMeta {
        url: key.clone(),
        content_type: sniffed_ct.or(upstream_ct),
        width,
        height,
        animated,
    };
    insert_cached_meta(key, meta.clone());
    Ok(meta)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_ip_blocks_private_loopback_metadata_and_allows_public() {
        assert!(!is_public_ip("127.0.0.1".parse().unwrap()));
        assert!(!is_public_ip("10.0.0.1".parse().unwrap()));
        assert!(!is_public_ip("172.16.0.1".parse().unwrap()));
        assert!(!is_public_ip("192.168.1.1".parse().unwrap()));
        assert!(!is_public_ip("169.254.169.254".parse().unwrap()));
        assert!(!is_public_ip("100.64.0.1".parse().unwrap()));
        assert!(!is_public_ip("::1".parse().unwrap()));
        assert!(!is_public_ip("fe80::1".parse().unwrap()));
        assert!(!is_public_ip("fc00::1".parse().unwrap()));
        assert!(!is_public_ip("::ffff:127.0.0.1".parse().unwrap()));

        assert!(is_public_ip("1.1.1.1".parse().unwrap()));
        assert!(is_public_ip("8.8.8.8".parse().unwrap()));
        assert!(is_public_ip("2606:4700:4700::1111".parse().unwrap()));
    }

    #[test]
    fn validate_public_http_url_rejects_internal_credentials_and_non_standard_ports() {
        assert!(validate_public_http_url("http://localhost/x.png").is_err());
        assert!(validate_public_http_url("http://127.0.0.1/x.png").is_err());
        assert!(validate_public_http_url("http://169.254.169.254/latest/meta-data").is_err());
        assert!(validate_public_http_url("https://user:pass@cdn.klipy.com/a.gif").is_err());
        assert!(validate_public_http_url("https://cdn.klipy.com:8443/a.gif").is_err());
        assert!(validate_public_http_url("ftp://cdn.klipy.com/a.gif").is_err());
        assert!(validate_public_http_url("https://cdn.klipy.com/a.gif?x=1#frag").is_ok());
    }

    #[test]
    fn external_proxy_url_roundtrips_and_rejects_tampering() {
        let secret = "super_secret_hmac_key_at_least_32_characters";
        let origin = "https://img.klipy.com/media/abc/funny%20cat.gif?v=1&q=hd";
        let proxied = build_external_media_proxy_url("https://chat.example.org", secret, origin)
            .expect("proxied url");
        assert!(proxied.starts_with("https://chat.example.org/media/external/"));

        let rest = proxied
            .strip_prefix("https://chat.example.org/media/external/")
            .unwrap();
        let (sig, path) = rest.split_once('/').unwrap();
        let verified = verify_signed_proxy_path(path, sig, secret).unwrap();
        assert_eq!(verified.as_str(), origin);

        let reencoded = "%3Fv%3D1%26q%3Dhd/https/img.klipy.com/media/abc/funny%2520cat.gif";
        let _ = reencoded;
        let decoded_once = percent_decode_string(path);
        // Even if a reverse proxy alters encoding on non-opaque path, verify rejects tampered sig:
        assert!(verify_signed_proxy_path(path, "tampered", secret).is_err());
        assert!(verify_signed_proxy_path(&format!("{path}x"), sig, secret).is_err());
        drop(decoded_once);
    }

    #[test]
    fn sanitize_range_header_accepts_single_range_and_rejects_multi() {
        assert_eq!(
            sanitize_single_byte_range("bytes=0-1023"),
            Some("bytes=0-1023")
        );
        assert_eq!(
            sanitize_single_byte_range("bytes=1024-"),
            Some("bytes=1024-")
        );
        assert_eq!(sanitize_single_byte_range("bytes=-500"), Some("bytes=-500"));
        assert_eq!(sanitize_single_byte_range("bytes=0-10, 20-30"), None);
        assert_eq!(sanitize_single_byte_range("items=0-5"), None);
    }
}
