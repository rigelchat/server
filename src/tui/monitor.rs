use std::collections::VecDeque;
use std::time::{Duration, Instant};

use sqlx::mysql::MySqlPool;

use crate::config::AppConfig;
use crate::metrics::{
    INTERNAL_METRICS_HEADER, LiveMetricsSnapshot, local_metrics_url, metrics_auth_token,
};
use crate::services::admin;

pub const HISTORY_LEN: usize = 300;

#[derive(Clone)]
pub struct MonitorPollConfig {
    pub client: reqwest::Client,
    pub metrics_url: String,
    pub metrics_token: String,
}

#[derive(Debug, Clone)]
pub struct MonitorSample {
    pub sampled_at: Instant,
    pub db_latency_us: Option<u64>,
    pub live: Option<LiveMetricsSnapshot>,
    pub hourly_messages: Option<[u64; 24]>,
}

pub async fn sample_once(
    cfg: MonitorPollConfig,
    db: MySqlPool,
    include_hourly: bool,
) -> MonitorSample {
    let db_latency_us = admin::measure_db_latency_us(&db).await.ok();
    let sampled_at = Instant::now();
    let live = fetch_live_metrics(&cfg.client, &cfg.metrics_url, &cfg.metrics_token).await;
    let hourly_messages = if include_hourly {
        admin::fetch_hourly_message_counts(&db).await.ok()
    } else {
        None
    };

    MonitorSample {
        sampled_at,
        db_latency_us,
        live,
        hourly_messages,
    }
}

async fn fetch_live_metrics(
    client: &reqwest::Client,
    metrics_url: &str,
    metrics_token: &str,
) -> Option<LiveMetricsSnapshot> {
    let resp = client
        .get(metrics_url)
        .header(INTERNAL_METRICS_HEADER, metrics_token)
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let bytes = resp.bytes().await.ok()?;
    serde_json::from_slice::<LiveMetricsSnapshot>(&bytes).ok()
}

pub struct MonitorState {
    client: reqwest::Client,
    metrics_url: String,
    metrics_token: String,
    pub paused: bool,
    pub server_online: bool,
    pub db_online: bool,
    pub live: Option<LiveMetricsSnapshot>,
    prev_http_total: Option<u64>,
    prev_ws_events_total: Option<u64>,
    prev_uptime_secs: Option<u64>,
    last_sample_at: Option<Instant>,
    pub http_rps: VecDeque<u64>,
    pub ws_eps: VecDeque<u64>,
    pub db_latency_us: VecDeque<u64>,
    pub cpu_peak_percent: f32,
    pub memory_peak_bytes: u64,
    pub hourly_messages: [u64; 24],
    tick_counter: u64,
}

impl MonitorState {
    pub fn new(config: &AppConfig) -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_millis(500))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let metrics_url = local_metrics_url(config);
        let metrics_token = metrics_auth_token(&config.auth_secret).unwrap_or_default();

        Self {
            client,
            metrics_url,
            metrics_token,
            paused: false,
            server_online: false,
            db_online: true,
            live: None,
            prev_http_total: None,
            prev_ws_events_total: None,
            prev_uptime_secs: None,
            last_sample_at: None,
            http_rps: VecDeque::with_capacity(HISTORY_LEN),
            ws_eps: VecDeque::with_capacity(HISTORY_LEN),
            db_latency_us: VecDeque::with_capacity(HISTORY_LEN),
            cpu_peak_percent: 0.0,
            memory_peak_bytes: 0,
            hourly_messages: [0; 24],
            tick_counter: 0,
        }
    }

    pub fn toggle_pause(&mut self) -> bool {
        self.paused = !self.paused;
        if !self.paused {
            self.reset_rate_baseline();
        }
        self.paused
    }

    fn reset_rate_baseline(&mut self) {
        self.prev_http_total = None;
        self.prev_ws_events_total = None;
        self.prev_uptime_secs = None;
        self.last_sample_at = None;
    }

    pub fn poll_config(&self) -> MonitorPollConfig {
        MonitorPollConfig {
            client: self.client.clone(),
            metrics_url: self.metrics_url.clone(),
            metrics_token: self.metrics_token.clone(),
        }
    }

    pub fn next_should_fetch_hourly(&mut self) -> bool {
        let fetch = self.tick_counter.is_multiple_of(10);
        self.tick_counter = self.tick_counter.saturating_add(1);
        fetch
    }

    pub fn apply_sample(&mut self, sample: MonitorSample) {
        if self.paused {
            return;
        }
        self.db_online = sample.db_latency_us.is_some();
        if let Some(us) = sample.db_latency_us {
            push_bounded(&mut self.db_latency_us, us);
        }
        self.record_live_sample(sample.live, sample.sampled_at);
        if let Some(buckets) = sample.hourly_messages {
            self.hourly_messages = buckets;
        }
    }

    fn record_live_sample(&mut self, snap_opt: Option<LiveMetricsSnapshot>, now: Instant) {
        match snap_opt {
            Some(snap) => {
                if let Some(cpu) = snap.cpu_percent {
                    self.cpu_peak_percent = self.cpu_peak_percent.max(cpu);
                }
                if let Some(rss) = snap.memory_rss_bytes {
                    self.memory_peak_bytes = self.memory_peak_bytes.max(rss);
                }
                if let Some(hwm) = snap.memory_peak_bytes {
                    self.memory_peak_bytes = self.memory_peak_bytes.max(hwm);
                }

                let restarted = self
                    .prev_uptime_secs
                    .is_some_and(|prev_up| snap.uptime_secs < prev_up)
                    || self
                        .prev_http_total
                        .is_some_and(|prev_http| snap.http_requests_total < prev_http)
                    || self
                        .prev_ws_events_total
                        .is_some_and(|prev_ws| snap.ws_events_dispatched_total < prev_ws);

                if restarted {
                    push_bounded(&mut self.http_rps, 0);
                    push_bounded(&mut self.ws_eps, 0);
                } else if let (Some(prev_http), Some(prev_ws), Some(prev_at)) = (
                    self.prev_http_total,
                    self.prev_ws_events_total,
                    self.last_sample_at,
                ) {
                    let dt = now
                        .saturating_duration_since(prev_at)
                        .as_secs_f64()
                        .max(0.25);
                    let rps = (snap.http_requests_total.saturating_sub(prev_http) as f64 / dt)
                        .round() as u64;
                    let eps = (snap.ws_events_dispatched_total.saturating_sub(prev_ws) as f64 / dt)
                        .round() as u64;
                    push_bounded(&mut self.http_rps, rps);
                    push_bounded(&mut self.ws_eps, eps);
                } else {
                    push_bounded(&mut self.http_rps, 0);
                    push_bounded(&mut self.ws_eps, 0);
                }

                self.prev_http_total = Some(snap.http_requests_total);
                self.prev_ws_events_total = Some(snap.ws_events_dispatched_total);
                self.prev_uptime_secs = Some(snap.uptime_secs);
                self.last_sample_at = Some(now);
                self.server_online = true;
                self.live = Some(snap);
            }
            None => {
                self.server_online = false;
                self.live = None;
                self.reset_rate_baseline();
                push_bounded(&mut self.http_rps, 0);
                push_bounded(&mut self.ws_eps, 0);
            }
        }
    }

    pub async fn force_refresh_hourly(&mut self, db: &MySqlPool) {
        if let Ok(buckets) = admin::fetch_hourly_message_counts(db).await {
            self.hourly_messages = buckets;
        }
    }

    pub fn sparkline_points(series: &VecDeque<u64>, width: usize) -> Vec<Option<u64>> {
        if width == 0 {
            return Vec::new();
        }
        let len = series.len();
        if len >= width {
            series.iter().skip(len - width).copied().map(Some).collect()
        } else {
            let mut out = vec![None; width - len];
            out.extend(series.iter().copied().map(Some));
            out
        }
    }

    pub fn sparkline_ceiling(series: &VecDeque<u64>, width: usize, min_ceiling: u64) -> u64 {
        let take_n = width.max(1);
        let skip = series.len().saturating_sub(take_n);
        let max_visible = series.iter().skip(skip).copied().max().unwrap_or(0);
        max_visible.max(min_ceiling)
    }

    pub fn http_4xx_5xx(snap: &LiveMetricsSnapshot) -> (u64, u64) {
        if snap.http_4xx_total == 0 && snap.http_5xx_total == 0 && snap.http_errors_total > 0 {
            (snap.http_errors_total, 0)
        } else {
            (snap.http_4xx_total, snap.http_5xx_total)
        }
    }

    pub fn last_u64(series: &VecDeque<u64>) -> u64 {
        series.back().copied().unwrap_or(0)
    }

    pub fn max_u64(series: &VecDeque<u64>) -> u64 {
        series.iter().copied().max().unwrap_or(0)
    }

    pub fn avg_f64(series: &VecDeque<u64>) -> f64 {
        if series.is_empty() {
            return 0.0;
        }
        let sum: u64 = series.iter().copied().sum();
        sum as f64 / series.len() as f64
    }
}

fn push_bounded(buf: &mut VecDeque<u64>, val: u64) {
    if buf.len() >= HISTORY_LEN {
        buf.pop_front();
    }
    buf.push_back(val);
}

pub fn format_uptime(secs: u64) -> String {
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let mins = (secs % 3_600) / 60;
    let rem = secs % 60;
    if days > 0 {
        format!("{days}d {hours:02}h {mins:02}m {rem:02}s")
    } else if hours > 0 {
        format!("{hours:02}h {mins:02}m {rem:02}s")
    } else {
        format!("{mins:02}m {rem:02}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_snap(uptime: u64, http: u64, ws: u64, cpu: Option<f32>) -> LiveMetricsSnapshot {
        LiveMetricsSnapshot {
            uptime_secs: uptime,
            http_requests_total: http,
            http_errors_total: 0,
            http_4xx_total: 0,
            http_5xx_total: 0,
            http_rate_limited_total: 0,
            ws_sessions: 1,
            ws_online_users: 1,
            ws_events_dispatched_total: ws,
            db_pool_size: 2,
            db_pool_idle: 2,
            db_pool_max: 16,
            memory_rss_bytes: Some(20 * 1024 * 1024),
            memory_peak_bytes: Some(24 * 1024 * 1024),
            process_threads: Some(4),
            cpu_percent: cpu,
            ..Default::default()
        }
    }

    #[test]
    fn formats_uptime_and_bounds_ring_buffer() {
        assert_eq!(format_uptime(65), "01m 05s");
        assert_eq!(format_uptime(3_661), "01h 01m 01s");
        assert_eq!(format_uptime(90_061), "1d 01h 01m 01s");

        let mut q = VecDeque::new();
        for i in 0..(HISTORY_LEN as u64 + 40) {
            push_bounded(&mut q, i);
        }
        assert_eq!(q.len(), HISTORY_LEN);
        assert_eq!(q.front().copied(), Some(40));
        assert_eq!(q.back().copied(), Some(HISTORY_LEN as u64 + 39));
    }

    #[test]
    fn sparkline_points_distinguishes_absent_and_zero_samples() {
        let mut series = VecDeque::new();
        series.push_back(0);
        series.push_back(9);
        assert_eq!(
            MonitorState::sparkline_points(&series, 5),
            vec![None, None, None, Some(0), Some(9)]
        );
        assert_eq!(MonitorState::sparkline_points(&series, 1), vec![Some(9)]);
        assert_eq!(MonitorState::sparkline_ceiling(&series, 5, 10), 10);
        series.push_back(42);
        assert_eq!(MonitorState::sparkline_ceiling(&series, 5, 10), 42);

        let cfg = AppConfig {
            host: "127.0.0.1".into(),
            port: 3000,
            public_http_url: String::new(),
            public_ws_url: String::new(),
            cors_allowed_origins: vec![],
            trusted_proxies: vec![],
            database_url: String::new(),
            db_max_connections: 1,
            media_dir: String::new(),
            auth_secret: "secret".into(),
            klipy_api_key: None,
        };
        let mut m = MonitorState::new(&cfg);
        let t0 = Instant::now();
        m.record_live_sample(Some(mk_snap(10, 100, 50, Some(12.5))), t0);
        m.record_live_sample(
            Some(mk_snap(12, 120, 60, Some(25.0))),
            t0 + Duration::from_secs(2),
        );
        assert_eq!(m.http_rps.back().copied(), Some(10));
        assert_eq!(m.ws_eps.back().copied(), Some(5));
        assert_eq!(m.cpu_peak_percent, 25.0);
        assert_eq!(m.memory_peak_bytes, 24 * 1024 * 1024);

        assert!(m.toggle_pause());
        assert!(!m.toggle_pause());
        m.record_live_sample(
            Some(mk_snap(42, 999, 500, None)),
            t0 + Duration::from_secs(32),
        );
        assert_eq!(m.http_rps.back().copied(), Some(0));
    }
}
