use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use axum::{
    Json,
    body::Body,
    extract::{ConnectInfo, State},
    http::{HeaderMap, Request, StatusCode},
    middleware::Next,
    response::Response,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use sqlx::mysql::MySqlPool;

use crate::config::AppConfig;
use crate::error::AppError;
use crate::gateway::hub::GatewayHub;
use crate::state::AppState;

type HmacSha256 = Hmac<Sha256>;

pub const INTERNAL_METRICS_PATH: &str = "/_internal/metrics";
pub const INTERNAL_METRICS_HEADER: &str = "x-rigel-metrics-token";
const METRICS_TOKEN_DOMAIN: &[u8] = b"rigel-internal-metrics-v1";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LiveMetricsSnapshot {
    pub uptime_secs: u64,
    pub http_requests_total: u64,
    #[serde(default)]
    pub http_errors_total: u64,
    #[serde(default)]
    pub http_4xx_total: u64,
    #[serde(default)]
    pub http_5xx_total: u64,
    pub http_rate_limited_total: u64,
    pub ws_sessions: usize,
    pub ws_online_users: usize,
    pub ws_events_dispatched_total: u64,
    pub db_pool_size: u32,
    pub db_pool_idle: usize,
    pub db_pool_max: u32,
    pub memory_rss_bytes: Option<u64>,
    #[serde(default)]
    pub memory_peak_bytes: Option<u64>,
    #[serde(default)]
    pub process_threads: Option<u32>,
    pub cpu_percent: Option<f32>,
    #[serde(default)]
    pub media_used_bytes: u64,
    #[serde(default)]
    pub media_used_files: u64,
    #[serde(default)]
    pub media_quota_bytes: Option<u64>,
    #[serde(default)]
    pub disk_total_bytes: Option<u64>,
    #[serde(default)]
    pub disk_available_bytes: Option<u64>,
    #[serde(default)]
    pub media_min_free_bytes: u64,
}

#[cfg(target_os = "linux")]
#[derive(Clone, Copy)]
struct CpuSample {
    ticks: u64,
    at: Instant,
}

struct ServerMetricsInner {
    started_at: Instant,
    http_requests_total: AtomicU64,
    http_4xx_total: AtomicU64,
    http_5xx_total: AtomicU64,
    http_rate_limited_total: AtomicU64,
    ws_events_dispatched_total: AtomicU64,
    #[cfg(target_os = "linux")]
    cpu_prev: Mutex<Option<CpuSample>>,
    #[cfg(not(target_os = "linux"))]
    _cpu_prev: Mutex<()>,
}

#[derive(Clone)]
pub struct ServerMetrics {
    inner: Arc<ServerMetricsInner>,
}

impl Default for ServerMetrics {
    fn default() -> Self {
        Self::new()
    }
}

impl ServerMetrics {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(ServerMetricsInner {
                started_at: Instant::now(),
                http_requests_total: AtomicU64::new(0),
                http_4xx_total: AtomicU64::new(0),
                http_5xx_total: AtomicU64::new(0),
                http_rate_limited_total: AtomicU64::new(0),
                ws_events_dispatched_total: AtomicU64::new(0),
                #[cfg(target_os = "linux")]
                cpu_prev: Mutex::new(read_linux_cpu_ticks().map(|ticks| CpuSample {
                    ticks,
                    at: Instant::now(),
                })),
                #[cfg(not(target_os = "linux"))]
                _cpu_prev: Mutex::new(()),
            }),
        }
    }

    pub fn record_http(&self, status: StatusCode) {
        self.inner
            .http_requests_total
            .fetch_add(1, Ordering::Relaxed);
        if status == StatusCode::TOO_MANY_REQUESTS {
            self.inner
                .http_rate_limited_total
                .fetch_add(1, Ordering::Relaxed);
        }
        if status.is_client_error() {
            self.inner.http_4xx_total.fetch_add(1, Ordering::Relaxed);
        } else if status.is_server_error() {
            self.inner.http_5xx_total.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn record_ws_dispatches(&self, count: u64) {
        if count > 0 {
            self.inner
                .ws_events_dispatched_total
                .fetch_add(count, Ordering::Relaxed);
        }
    }

    pub fn snapshot(
        &self,
        hub: &GatewayHub,
        db: &MySqlPool,
        max_db_conns: u32,
    ) -> LiveMetricsSnapshot {
        let (ws_sessions, ws_online_users) = hub.session_stats();
        let c4xx = self.inner.http_4xx_total.load(Ordering::Relaxed);
        let c5xx = self.inner.http_5xx_total.load(Ordering::Relaxed);
        let proc_mem = read_process_status_stats();

        LiveMetricsSnapshot {
            uptime_secs: self.inner.started_at.elapsed().as_secs(),
            http_requests_total: self.inner.http_requests_total.load(Ordering::Relaxed),
            http_errors_total: c4xx.saturating_add(c5xx),
            http_4xx_total: c4xx,
            http_5xx_total: c5xx,
            http_rate_limited_total: self.inner.http_rate_limited_total.load(Ordering::Relaxed),
            ws_sessions,
            ws_online_users,
            ws_events_dispatched_total: self
                .inner
                .ws_events_dispatched_total
                .load(Ordering::Relaxed),
            db_pool_size: db.size(),
            db_pool_idle: db.num_idle(),
            db_pool_max: max_db_conns.max(1),
            memory_rss_bytes: proc_mem.rss_bytes,
            memory_peak_bytes: proc_mem.peak_rss_bytes,
            process_threads: proc_mem.threads,
            cpu_percent: self.sample_cpu_percent(),
            media_used_bytes: 0,
            media_used_files: 0,
            media_quota_bytes: None,
            disk_total_bytes: None,
            disk_available_bytes: None,
            media_min_free_bytes: 0,
        }
    }

    fn sample_cpu_percent(&self) -> Option<f32> {
        #[cfg(target_os = "linux")]
        {
            let now_ticks = read_linux_cpu_ticks()?;
            let now = Instant::now();
            let mut guard = self
                .inner
                .cpu_prev
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let pct = if let Some(prev) = *guard {
                let elapsed = now.saturating_duration_since(prev.at).as_secs_f64();
                if elapsed >= 0.05 {
                    let delta_ticks = now_ticks.saturating_sub(prev.ticks) as f64;
                    // Linux USER_HZ is 100 ticks/sec => (delta_ticks / 100) / elapsed * 100 == delta_ticks / elapsed
                    Some((delta_ticks / elapsed).clamp(0.0, 1000.0) as f32)
                } else {
                    Some(0.0)
                }
            } else {
                Some(0.0)
            };
            *guard = Some(CpuSample {
                ticks: now_ticks,
                at: now,
            });
            pct
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }
}

pub fn metrics_auth_token(secret: &str) -> Result<String, &'static str> {
    let mut mac =
        HmacSha256::new_from_slice(secret.as_bytes()).map_err(|_| "Invalid HMAC secret")?;
    mac.update(METRICS_TOKEN_DOMAIN);
    Ok(URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes()))
}

pub fn verify_metrics_token(secret: &str, candidate: &str) -> bool {
    let Ok(mut mac) = HmacSha256::new_from_slice(secret.as_bytes()) else {
        return false;
    };
    mac.update(METRICS_TOKEN_DOMAIN);
    let Ok(raw) = URL_SAFE_NO_PAD.decode(candidate.trim()) else {
        return false;
    };
    mac.verify_slice(&raw).is_ok()
}

pub fn local_metrics_url(config: &AppConfig) -> String {
    let trimmed = config.host.trim();
    let host = match trimmed {
        "" | "0.0.0.0" => "127.0.0.1".to_string(),
        "::" | "[::]" | "::1" | "[::1]" => "[::1]".to_string(),
        other if other.contains(':') && !other.starts_with('[') => format!("[{other}]"),
        other => other.to_string(),
    };
    format!("http://{host}:{}{INTERNAL_METRICS_PATH}", config.port)
}

pub async fn http_middleware(
    State(metrics): State<ServerMetrics>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let is_internal = req.uri().path().starts_with("/_internal/");
    let resp = next.run(req).await;
    if !is_internal {
        metrics.record_http(resp.status());
    }
    resp
}

pub async fn handler(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Result<Json<LiveMetricsSnapshot>, AppError> {
    if !addr.ip().is_loopback() {
        return Err(AppError::access_denied());
    }

    let token = headers
        .get(INTERNAL_METRICS_HEADER)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(AppError::unauthorized)?;

    if !verify_metrics_token(&state.config.auth_secret, token) {
        return Err(AppError::unauthorized());
    }

    let mut snap = state
        .metrics
        .snapshot(&state.hub, &state.db, state.config.db_max_connections);
    let media_snap = state.storage.snapshot_totals();
    let media_cfg = state.settings().media.clone();
    snap.media_used_bytes = media_snap.used_bytes;
    snap.media_used_files = media_snap.used_files;
    snap.media_quota_bytes = media_cfg.max_storage_bytes();
    snap.disk_total_bytes = media_snap
        .has_disk_stats
        .then_some(media_snap.disk_total_bytes);
    snap.disk_available_bytes = media_snap
        .has_disk_stats
        .then_some(media_snap.disk_available_bytes);
    snap.media_min_free_bytes = media_cfg.min_free_disk_bytes();
    Ok(Json(snap))
}

#[derive(Default)]
struct ProcessStatusStats {
    rss_bytes: Option<u64>,
    peak_rss_bytes: Option<u64>,
    threads: Option<u32>,
}

#[cfg(target_os = "linux")]
fn read_process_status_stats() -> ProcessStatusStats {
    let Ok(content) = std::fs::read_to_string("/proc/self/status") else {
        return ProcessStatusStats::default();
    };
    parse_linux_proc_status(&content)
}

#[cfg(not(target_os = "linux"))]
fn read_process_status_stats() -> ProcessStatusStats {
    ProcessStatusStats::default()
}

#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn parse_linux_proc_status(content: &str) -> ProcessStatusStats {
    let mut stats = ProcessStatusStats::default();
    for line in content.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            if let Some(kb) = rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse::<u64>().ok())
            {
                stats.rss_bytes = Some(kb.saturating_mul(1024));
            }
        } else if let Some(rest) = line.strip_prefix("VmHWM:") {
            if let Some(kb) = rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse::<u64>().ok())
            {
                stats.peak_rss_bytes = Some(kb.saturating_mul(1024));
            }
        } else if let Some(rest) = line.strip_prefix("Threads:")
            && let Some(t) = rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse::<u32>().ok())
        {
            stats.threads = Some(t);
        }
    }
    stats
}

#[cfg(target_os = "linux")]
fn read_linux_cpu_ticks() -> Option<u64> {
    let content = std::fs::read_to_string("/proc/self/stat").ok()?;
    let after_comm = content.rsplit_once(')')?.1;
    let mut fields = after_comm.split_whitespace();
    let utime: u64 = fields.nth(11)?.parse().ok()?;
    let stime: u64 = fields.next()?.parse().ok()?;
    Some(utime.saturating_add(stime))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metrics_token_verifies_constant_time_and_rejects_wrong_secret() {
        let tok = metrics_auth_token("super_secret_key_for_testing_32chars").unwrap();
        assert!(verify_metrics_token(
            "super_secret_key_for_testing_32chars",
            &tok
        ));
        assert!(!verify_metrics_token(
            "other_secret_key_for_testing_32ch",
            &tok
        ));
        assert!(!verify_metrics_token(
            "super_secret_key_for_testing_32chars",
            "invalid"
        ));
    }

    #[test]
    fn local_metrics_url_wraps_bare_ipv6_hosts() {
        let mk = |host: &str| AppConfig {
            host: host.to_string(),
            port: 3000,
            public_http_url: String::new(),
            public_ws_url: String::new(),
            cors_allowed_origins: vec![],
            trusted_proxies: vec![],
            database_url: String::new(),
            db_max_connections: 1,
            media_dir: String::new(),
            auth_secret: String::new(),
            klipy_api_key: None,
        };
        assert_eq!(
            local_metrics_url(&mk("0.0.0.0")),
            "http://127.0.0.1:3000/_internal/metrics"
        );
        assert_eq!(
            local_metrics_url(&mk("::1")),
            "http://[::1]:3000/_internal/metrics"
        );
        assert_eq!(
            local_metrics_url(&mk("fe80::1")),
            "http://[fe80::1]:3000/_internal/metrics"
        );
    }

    #[test]
    fn record_http_tracks_4xx_5xx_and_429_separately() {
        let m = ServerMetrics::new();
        m.record_http(StatusCode::OK);
        m.record_http(StatusCode::NOT_FOUND);
        m.record_http(StatusCode::TOO_MANY_REQUESTS);
        m.record_http(StatusCode::INTERNAL_SERVER_ERROR);

        assert_eq!(m.inner.http_requests_total.load(Ordering::Relaxed), 4);
        assert_eq!(m.inner.http_4xx_total.load(Ordering::Relaxed), 2);
        assert_eq!(m.inner.http_5xx_total.load(Ordering::Relaxed), 1);
        assert_eq!(m.inner.http_rate_limited_total.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn parses_linux_proc_status_rss_hwm_and_threads() {
        let sample = "\
Name:\trigel-server
Threads:\t12
VmHWM:\t   28160 kB
VmRSS:\t   20890 kB
";
        let stats = parse_linux_proc_status(sample);
        assert_eq!(stats.rss_bytes, Some(20_890 * 1024));
        assert_eq!(stats.peak_rss_bytes, Some(28_160 * 1024));
        assert_eq!(stats.threads, Some(12));
    }
}
