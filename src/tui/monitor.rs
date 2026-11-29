use std::collections::VecDeque;
use std::time::Duration;

use sqlx::mysql::MySqlPool;

use crate::config::AppConfig;
use crate::metrics::{
    INTERNAL_METRICS_HEADER, LiveMetricsSnapshot, local_metrics_url, metrics_auth_token,
};
use crate::services::admin;

pub const HISTORY_LEN: usize = 60;

pub struct MonitorState {
    client: reqwest::Client,
    metrics_url: String,
    metrics_token: String,
    pub paused: bool,
    pub server_online: bool,
    pub live: Option<LiveMetricsSnapshot>,
    prev_http_total: Option<u64>,
    prev_ws_events_total: Option<u64>,
    pub http_rps: VecDeque<u64>,
    pub ws_eps: VecDeque<u64>,
    pub db_latency_us: VecDeque<u64>,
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
            live: None,
            prev_http_total: None,
            prev_ws_events_total: None,
            http_rps: VecDeque::from(vec![0; HISTORY_LEN]),
            ws_eps: VecDeque::from(vec![0; HISTORY_LEN]),
            db_latency_us: VecDeque::from(vec![0; HISTORY_LEN]),
            hourly_messages: [0; 24],
            tick_counter: 0,
        }
    }

    pub async fn sample(&mut self, db: &MySqlPool) -> bool {
        if self.paused {
            return false;
        }

        if let Ok(us) = admin::measure_db_latency_us(db).await {
            push_bounded(&mut self.db_latency_us, us);
        }

        match self.fetch_live_metrics().await {
            Some(snap) => {
                let rps = self
                    .prev_http_total
                    .map_or(0, |prev| snap.http_requests_total.saturating_sub(prev));
                let eps = self.prev_ws_events_total.map_or(0, |prev| {
                    snap.ws_events_dispatched_total.saturating_sub(prev)
                });
                self.prev_http_total = Some(snap.http_requests_total);
                self.prev_ws_events_total = Some(snap.ws_events_dispatched_total);
                push_bounded(&mut self.http_rps, rps);
                push_bounded(&mut self.ws_eps, eps);
                self.server_online = true;
                self.live = Some(snap);
            }
            None => {
                self.server_online = false;
                self.live = None;
                self.prev_http_total = None;
                self.prev_ws_events_total = None;
                push_bounded(&mut self.http_rps, 0);
                push_bounded(&mut self.ws_eps, 0);
            }
        }

        let refresh_heavy = self.tick_counter.is_multiple_of(10);
        self.tick_counter = self.tick_counter.saturating_add(1);
        if refresh_heavy && let Ok(buckets) = admin::fetch_hourly_message_counts(db).await {
            self.hourly_messages = buckets;
        }
        refresh_heavy
    }

    pub async fn force_refresh_hourly(&mut self, db: &MySqlPool) {
        if let Ok(buckets) = admin::fetch_hourly_message_counts(db).await {
            self.hourly_messages = buckets;
        }
    }

    async fn fetch_live_metrics(&self) -> Option<LiveMetricsSnapshot> {
        let resp = self
            .client
            .get(&self.metrics_url)
            .header(INTERNAL_METRICS_HEADER, &self.metrics_token)
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let bytes = resp.bytes().await.ok()?;
        serde_json::from_slice::<LiveMetricsSnapshot>(&bytes).ok()
    }

    pub fn last_u64(series: &VecDeque<u64>) -> u64 {
        series.back().copied().unwrap_or(0)
    }

    pub fn max_u64(series: &VecDeque<u64>) -> u64 {
        series.iter().copied().max().unwrap_or(0)
    }

    pub fn avg_f64(series: &VecDeque<u64>) -> f64 {
        let non_zero_or_all = series.len().max(1);
        let sum: u64 = series.iter().copied().sum();
        sum as f64 / non_zero_or_all as f64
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

    #[test]
    fn formats_uptime_and_bounds_ring_buffer() {
        assert_eq!(format_uptime(65), "01m 05s");
        assert_eq!(format_uptime(3_661), "01h 01m 01s");
        assert_eq!(format_uptime(90_061), "1d 01h 01m 01s");

        let mut q = VecDeque::new();
        for i in 0..100 {
            push_bounded(&mut q, i);
        }
        assert_eq!(q.len(), HISTORY_LEN);
        assert_eq!(q.front().copied(), Some(40));
        assert_eq!(q.back().copied(), Some(99));
    }
}
