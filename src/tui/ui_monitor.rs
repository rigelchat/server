use std::collections::VecDeque;

use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Bar, BarChart, BarGroup, Paragraph, Sparkline},
};

use crate::services::admin::system::format_bytes;
use crate::tui::app::App;
use crate::tui::monitor::{MonitorState, format_uptime};
use crate::tui::theme;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BarGeometry {
    pub bar_width: u16,
    pub bar_gap: u16,
    pub used_width: u16,
    pub left_pad: u16,
}

pub fn compute_bar_geometry(plot_width: u16, bar_count: usize) -> BarGeometry {
    if plot_width == 0 || bar_count == 0 {
        return BarGeometry {
            bar_width: 1,
            bar_gap: 0,
            used_width: 0,
            left_pad: 0,
        };
    }

    let n = bar_count as u16;
    let gaps = n.saturating_sub(1);

    let (best_bw, best_gap) = if gaps == 0 {
        (plot_width, 0)
    } else {
        let mut best: Option<(u16, u16, u16)> = None;
        for gap in [1u16, 2, 3, 0] {
            if gap > 0 && gaps * gap >= plot_width {
                continue;
            }
            let bw = (plot_width - gaps * gap) / n;
            if bw == 0 {
                continue;
            }
            if gap > 1 && bw < gap * 2 {
                continue;
            }
            if gap == 0 && plot_width >= n * 2 + gaps {
                continue;
            }
            let used = n * bw + gaps * gap;
            let replace = match best {
                None => true,
                Some((prev_bw, _, prev_used)) => {
                    used > prev_used || (used == prev_used && bw > prev_bw)
                }
            };
            if replace {
                best = Some((bw, gap, used));
            }
        }
        match best {
            Some((bw, gap, _)) => (bw, gap),
            None => ((plot_width / n).max(1), 0),
        }
    };

    let used_width = (n * best_bw + gaps * best_gap).min(plot_width);
    let left_pad = plot_width.saturating_sub(used_width) / 2;

    BarGeometry {
        bar_width: best_bw,
        bar_gap: best_gap,
        used_width,
        left_pad,
    }
}

pub fn render_monitor(frame: &mut Frame, area: Rect, app: &App) {
    let vert = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(7),
            Constraint::Percentage(40),
            Constraint::Min(9),
        ])
        .split(area);

    render_top_cards(frame, vert[0], app);
    render_sparkline_row(frame, vert[1], app);
    render_hourly_chart(frame, vert[2], app);
}

fn render_top_cards(frame: &mut Frame, area: Rect, app: &App) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Ratio(1, 3),
            Constraint::Ratio(1, 3),
            Constraint::Ratio(1, 3),
        ])
        .split(area);

    let m = &app.monitor;
    let target_addr = format!("{}:{}", app.config.host, app.config.port);

    let (status_label, status_color) = if m.paused {
        ("PAUSED", theme::WARN)
    } else if m.server_online {
        ("ONLINE", theme::OK)
    } else {
        ("OFFLINE", theme::DANGER)
    };

    // Card 1: Server & Process (uniform 4-line KV grid matching sibling cards)
    let srv_lines = match &m.live {
        Some(snap) => {
            let listen_val = match snap.process_threads {
                Some(t) => format!("{target_addr}  ·  {t} threads"),
                None => target_addr,
            };
            let mem_val = match snap.memory_rss_bytes {
                Some(b) => {
                    let rss_mib = b as f64 / (1024.0 * 1024.0);
                    let peak_mib = m.memory_peak_bytes.max(b) as f64 / (1024.0 * 1024.0);
                    format!("{rss_mib:.1} MiB RSS  (peak {peak_mib:.1} MiB)")
                }
                None => "n/a".to_string(),
            };
            let (cpu_val, cpu_color) = match snap.cpu_percent {
                Some(pct) => {
                    let color = if pct >= 85.0 {
                        theme::DANGER
                    } else if pct >= 60.0 {
                        theme::WARN
                    } else {
                        theme::OK
                    };
                    (
                        format!("{pct:.1}%  (peak {:.1}%)", m.cpu_peak_percent),
                        color,
                    )
                }
                None => ("n/a".to_string(), theme::TEXT_DIM),
            };
            let (media_val, media_color) = match snap.media_quota_bytes {
                Some(q) if q > 0 => {
                    let pct = (snap.media_used_bytes as f64 / q as f64) * 100.0;
                    let color = if snap.media_used_bytes >= q {
                        theme::DANGER
                    } else if pct >= 85.0 {
                        theme::WARN
                    } else {
                        theme::OK
                    };
                    (
                        format!(
                            "{} / {} ({pct:.0}%)",
                            format_bytes(snap.media_used_bytes),
                            format_bytes(q)
                        ),
                        color,
                    )
                }
                _ => (
                    format!(
                        "{} ({} files)",
                        format_bytes(snap.media_used_bytes),
                        snap.media_used_files
                    ),
                    theme::ACCENT,
                ),
            };
            vec![
                Line::from(vec![
                    Span::styled(
                        format!("{:<9}", "Status"),
                        Style::default().fg(theme::TEXT_MUTED),
                    ),
                    Span::styled(
                        status_label,
                        Style::default()
                            .fg(status_color)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled("  ·  ", Style::default().fg(theme::BORDER_MUTED)),
                    Span::raw(format!("Up {}", format_uptime(snap.uptime_secs))),
                ]),
                theme::kv_line("Listen", 9, Span::raw(listen_val)),
                theme::kv_line("Memory", 9, Span::raw(mem_val)),
                theme::kv_line(
                    "CPU",
                    9,
                    Span::styled(cpu_val, Style::default().fg(cpu_color)),
                ),
                theme::kv_line(
                    "Media",
                    9,
                    Span::styled(media_val, Style::default().fg(media_color)),
                ),
            ]
        }
        None => vec![
            theme::kv_line(
                "Status",
                9,
                Span::styled(
                    status_label,
                    Style::default()
                        .fg(status_color)
                        .add_modifier(Modifier::BOLD),
                ),
            ),
            theme::kv_line("Target", 9, Span::raw(target_addr)),
            theme::kv_line(
                "Memory",
                9,
                Span::styled("offline", Style::default().fg(theme::TEXT_DIM)),
            ),
            theme::kv_line(
                "CPU",
                9,
                Span::styled("offline", Style::default().fg(theme::TEXT_DIM)),
            ),
            theme::kv_line(
                "Media",
                9,
                Span::styled("offline", Style::default().fg(theme::TEXT_DIM)),
            ),
        ],
    };
    frame.render_widget(
        Paragraph::new(srv_lines).block(theme::status_block(" Server & Process ", status_color)),
        cols[0],
    );

    // Card 2: HTTP & Rate Limits
    let http_lines = match &m.live {
        Some(snap) => {
            let (c4xx, c5xx) = MonitorState::http_4xx_5xx(snap);
            let c2xx_3xx = snap
                .http_requests_total
                .saturating_sub(c4xx)
                .saturating_sub(c5xx);
            let total = snap.http_requests_total.max(1) as f64;
            let p_ok = (c2xx_3xx as f64 / total) * 100.0;
            let p4 = (c4xx as f64 / total) * 100.0;
            let p5 = (c5xx as f64 / total) * 100.0;
            let c5_color = if c5xx > 0 { theme::DANGER } else { theme::OK };
            let rl_color = if snap.http_rate_limited_total > 0 {
                theme::WARN
            } else {
                theme::OK
            };
            vec![
                Line::from(vec![
                    Span::styled(
                        format!("{:<9}", "Total"),
                        Style::default().fg(theme::TEXT_MUTED),
                    ),
                    Span::styled(
                        format!("{} requests", snap.http_requests_total),
                        Style::default().add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!("  ·  {} req/s", MonitorState::last_u64(&m.http_rps)),
                        Style::default().fg(theme::ACCENT),
                    ),
                ]),
                theme::kv_line(
                    "2xx/3xx",
                    9,
                    Span::styled(
                        format!("{c2xx_3xx} ({p_ok:.1}%)"),
                        Style::default().fg(theme::OK),
                    ),
                ),
                theme::kv_line(
                    "4xx",
                    9,
                    Span::styled(
                        format!("{c4xx} ({p4:.1}%)"),
                        Style::default().fg(if c4xx > 0 {
                            theme::TEXT_MUTED
                        } else {
                            theme::OK
                        }),
                    ),
                ),
                theme::kv_line(
                    "5xx",
                    9,
                    Span::styled(
                        format!("{c5xx} ({p5:.1}%)"),
                        Style::default().fg(c5_color).add_modifier(if c5xx > 0 {
                            Modifier::BOLD
                        } else {
                            Modifier::empty()
                        }),
                    ),
                ),
                theme::kv_line(
                    "429 Ltd",
                    9,
                    Span::styled(
                        format!("{} throttled", snap.http_rate_limited_total),
                        Style::default().fg(rl_color),
                    ),
                ),
            ]
        }
        None => vec![
            theme::kv_line(
                "Total",
                9,
                Span::styled("-", Style::default().fg(theme::TEXT_DIM)),
            ),
            theme::kv_line(
                "2xx/3xx",
                9,
                Span::styled("-", Style::default().fg(theme::TEXT_DIM)),
            ),
            theme::kv_line(
                "4xx",
                9,
                Span::styled("-", Style::default().fg(theme::TEXT_DIM)),
            ),
            theme::kv_line(
                "5xx",
                9,
                Span::styled("-", Style::default().fg(theme::TEXT_DIM)),
            ),
            theme::kv_line(
                "429 Ltd",
                9,
                Span::styled("-", Style::default().fg(theme::TEXT_DIM)),
            ),
        ],
    };
    frame.render_widget(
        Paragraph::new(http_lines).block(theme::status_block(
            " HTTP & Rate Limits ",
            theme::BORDER_MUTED,
        )),
        cols[1],
    );

    // Card 3: Gateway & MySQL
    let db_border = if m.db_online {
        theme::BORDER_MUTED
    } else {
        theme::DANGER
    };
    let lat_now_ms = MonitorState::last_u64(&m.db_latency_us) as f64 / 1000.0;
    let lat_avg_ms = MonitorState::avg_f64(&m.db_latency_us) / 1000.0;
    let lat_color = if !m.db_online || lat_now_ms >= 25.0 {
        theme::DANGER
    } else if lat_now_ms >= 5.0 {
        theme::WARN
    } else {
        theme::OK
    };
    let ping_span = Span::styled(
        if m.db_online {
            format!("{lat_now_ms:.2}ms  ·  avg {lat_avg_ms:.2}ms")
        } else {
            "DB ERROR".to_string()
        },
        Style::default().fg(lat_color),
    );

    let gw_lines = match &m.live {
        Some(snap) => {
            let active = snap.db_pool_size.saturating_sub(snap.db_pool_idle as u32);
            let pool_ratio =
                (f64::from(active) / f64::from(snap.db_pool_max.max(1))).clamp(0.0, 1.0);
            let pool_color = if pool_ratio >= 0.85 {
                theme::DANGER
            } else if pool_ratio >= 0.60 {
                theme::WARN
            } else {
                theme::ACCENT
            };
            vec![
                Line::from(vec![
                    Span::styled(
                        format!("{:<9}", "Gateway"),
                        Style::default().fg(theme::TEXT_MUTED),
                    ),
                    Span::styled(
                        format!("{} users", snap.ws_online_users),
                        Style::default()
                            .fg(theme::ACCENT)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(format!("  ({} connections)", snap.ws_sessions)),
                ]),
                theme::kv_line(
                    "Events",
                    9,
                    Span::raw(format!(
                        "{}/s  ·  avg {:.1}  ·  peak {}/s",
                        MonitorState::last_u64(&m.ws_eps),
                        MonitorState::avg_f64(&m.ws_eps),
                        MonitorState::max_u64(&m.ws_eps),
                    )),
                ),
                theme::kv_line("Ping", 9, ping_span),
                theme::kv_line(
                    "DB Pool",
                    9,
                    Span::styled(
                        format!(
                            "{active} busy / {} idle  (open {} / max {})",
                            snap.db_pool_idle, snap.db_pool_size, snap.db_pool_max
                        ),
                        Style::default().fg(pool_color),
                    ),
                ),
                theme::kv_line(
                    "Disk",
                    9,
                    match (snap.disk_available_bytes, snap.disk_total_bytes) {
                        (Some(avail), Some(total)) if total > 0 => {
                            let disk_color = if snap.media_min_free_bytes > 0
                                && avail <= snap.media_min_free_bytes
                            {
                                theme::DANGER
                            } else if snap.media_min_free_bytes > 0
                                && avail <= snap.media_min_free_bytes.saturating_mul(2)
                            {
                                theme::WARN
                            } else {
                                theme::OK
                            };
                            Span::styled(
                                format!("{} free / {}", format_bytes(avail), format_bytes(total)),
                                Style::default().fg(disk_color),
                            )
                        }
                        _ => Span::styled("scanning...", Style::default().fg(theme::TEXT_DIM)),
                    },
                ),
            ]
        }
        None => vec![
            theme::kv_line(
                "Gateway",
                9,
                Span::styled("-", Style::default().fg(theme::TEXT_DIM)),
            ),
            theme::kv_line(
                "Events",
                9,
                Span::styled("-", Style::default().fg(theme::TEXT_DIM)),
            ),
            theme::kv_line("Ping", 9, ping_span),
            theme::kv_line(
                "DB Pool",
                9,
                Span::styled("offline", Style::default().fg(theme::TEXT_DIM)),
            ),
            theme::kv_line(
                "Disk",
                9,
                Span::styled("offline", Style::default().fg(theme::TEXT_DIM)),
            ),
        ],
    };
    frame.render_widget(
        Paragraph::new(gw_lines).block(theme::status_block(" Gateway & MySQL ", db_border)),
        cols[2],
    );
}

fn render_sparkline_row(frame: &mut Frame, area: Rect, app: &App) {
    let mid_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Ratio(1, 3),
            Constraint::Ratio(1, 3),
            Constraint::Ratio(1, 3),
        ])
        .split(area);

    let m = &app.monitor;

    render_live_sparkline(
        frame,
        mid_cols[0],
        SparklineSpec {
            title: " HTTP req/s ",
            right_stats: format!(
                " {} │ max {} │ avg {:.1} ",
                MonitorState::last_u64(&m.http_rps),
                MonitorState::max_u64(&m.http_rps),
                MonitorState::avg_f64(&m.http_rps),
            ),
            series: &m.http_rps,
            min_ceiling: 10,
            color: theme::ACCENT,
            unit: "req/s",
            scale_div: 1.0,
            idle_label: if m.server_online {
                "idle (0 req/s)"
            } else {
                "server offline"
            },
        },
    );

    render_live_sparkline(
        frame,
        mid_cols[1],
        SparklineSpec {
            title: " Gateway events/s ",
            right_stats: format!(
                " {} │ max {} │ avg {:.1} ",
                MonitorState::last_u64(&m.ws_eps),
                MonitorState::max_u64(&m.ws_eps),
                MonitorState::avg_f64(&m.ws_eps),
            ),
            series: &m.ws_eps,
            min_ceiling: 10,
            color: theme::OK,
            unit: "events/s",
            scale_div: 1.0,
            idle_label: if m.server_online {
                "idle (0 events/s)"
            } else {
                "server offline"
            },
        },
    );

    let lat_now_ms = MonitorState::last_u64(&m.db_latency_us) as f64 / 1000.0;
    let lat_max_ms = MonitorState::max_u64(&m.db_latency_us) as f64 / 1000.0;
    let lat_avg_ms = MonitorState::avg_f64(&m.db_latency_us) / 1000.0;
    let lat_color = if !m.db_online || lat_now_ms >= 25.0 {
        theme::DANGER
    } else if lat_now_ms >= 5.0 {
        theme::WARN
    } else {
        theme::OK
    };

    render_live_sparkline(
        frame,
        mid_cols[2],
        SparklineSpec {
            title: " MySQL Ping ",
            right_stats: format!(
                " {lat_now_ms:.2}ms │ max {lat_max_ms:.2}ms │ avg {lat_avg_ms:.2}ms "
            ),
            series: &m.db_latency_us,
            min_ceiling: 5_000,
            color: lat_color,
            unit: "ms",
            scale_div: 1000.0,
            idle_label: if m.db_online {
                "waiting for ping..."
            } else {
                "MySQL unreachable"
            },
        },
    );
}

struct SparklineSpec<'a> {
    title: &'a str,
    right_stats: String,
    series: &'a VecDeque<u64>,
    min_ceiling: u64,
    color: Color,
    unit: &'a str,
    scale_div: f64,
    idle_label: &'a str,
}

fn render_live_sparkline(frame: &mut Frame, area: Rect, spec: SparklineSpec<'_>) {
    let est_w = area.width.saturating_sub(4) as usize;
    let ceiling = MonitorState::sparkline_ceiling(spec.series, est_w, spec.min_ceiling);
    let scale_label = if (spec.scale_div - 1.0).abs() < f64::EPSILON {
        format!(" scale: 0–{ceiling} {} ", spec.unit)
    } else {
        format!(
            " scale: 0–{:.1} {} ",
            ceiling as f64 / spec.scale_div,
            spec.unit
        )
    };
    let sampled_in_view = spec.series.len().min(est_w);
    let window_label = format!(" {sampled_in_view}s / {est_w}s window ");

    let block = theme::chart_block(spec.title, spec.color)
        .title_top(
            Line::from(Span::styled(
                spec.right_stats,
                Style::default().fg(theme::TEXT_MUTED),
            ))
            .right_aligned(),
        )
        .title_bottom(Line::from(Span::styled(
            scale_label,
            Style::default().fg(theme::TEXT_DIM),
        )))
        .title_bottom(
            Line::from(Span::styled(
                window_label,
                Style::default().fg(theme::TEXT_DIM),
            ))
            .right_aligned(),
        );

    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.is_empty() {
        return;
    }

    let points = MonitorState::sparkline_points(spec.series, inner.width as usize);
    let spark = Sparkline::default()
        .data(points.clone())
        .max(ceiling)
        .absent_value_symbol(" ")
        .style(Style::default().fg(spec.color));
    frame.render_widget(spark, inner);

    // Draw a subtle floor baseline so sampled zeros and unsampled left slots are clearly legible.
    let baseline_y = inner.bottom() - 1;
    let buf = frame.buffer_mut();
    for (i, pt) in points.iter().enumerate() {
        let x = inner.x + i as u16;
        if x >= inner.right() {
            break;
        }
        if buf[(x, baseline_y)].symbol() == " " {
            match pt {
                None => {
                    buf[(x, baseline_y)]
                        .set_symbol("·")
                        .set_style(Style::default().fg(theme::TEXT_DIM));
                }
                Some(0) => {
                    buf[(x, baseline_y)]
                        .set_symbol("▁")
                        .set_style(Style::default().fg(theme::BORDER_MUTED));
                }
                _ => {}
            }
        }
    }

    let has_nonzero = points.iter().any(|pt| matches!(pt, Some(v) if *v > 0));
    if !has_nonzero && inner.height >= 3 && inner.width as usize >= spec.idle_label.len() + 2 {
        let msg_y = inner.y + (inner.height - 1) / 2;
        let msg_x = inner.x + (inner.width - spec.idle_label.len() as u16) / 2;
        buf.set_string(
            msg_x,
            msg_y,
            spec.idle_label,
            Style::default().fg(theme::TEXT_DIM),
        );
    }
}

fn render_hourly_chart(frame: &mut Frame, area: Rect, app: &App) {
    let total_24h: u64 = app.monitor.hourly_messages.iter().copied().sum();
    let peak_hour = app
        .monitor
        .hourly_messages
        .iter()
        .copied()
        .max()
        .unwrap_or(0);
    let chart_max = peak_hour.max(4);

    let block = theme::chart_block(" Messages / Hour — Last 24h ", theme::VIOLET)
        .title_top(
            Line::from(Span::styled(
                format!(" total: {total_24h} · peak: {peak_hour}/h "),
                Style::default().fg(theme::TEXT_MUTED),
            ))
            .right_aligned(),
        )
        .title_bottom(
            Line::from(Span::styled(
                " oldest (-23h) ─────────────────────────── now ",
                Style::default().fg(theme::TEXT_DIM),
            ))
            .right_aligned(),
        );

    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width < 32 || inner.height < 3 {
        return;
    }

    let horiz = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(6), Constraint::Min(24)])
        .split(inner);

    let y_axis_area = horiz[0];
    let plot_area = horiz[1];

    // Draw Y-axis labels aligned with plot area (top, mid, bottom above X-axis label row).
    let bars_bottom_y = plot_area.bottom().saturating_sub(2);
    let bars_top_y = plot_area.top();
    let buf = frame.buffer_mut();
    for y in bars_top_y..=bars_bottom_y {
        let tick = if y == bars_top_y {
            "┐"
        } else if bars_bottom_y > bars_top_y + 2 && y == (bars_top_y + bars_bottom_y) / 2 {
            "┤"
        } else if y == bars_bottom_y {
            "┘"
        } else {
            "│"
        };
        buf[(y_axis_area.right() - 1, y)]
            .set_symbol(tick)
            .set_style(Style::default().fg(theme::BORDER_MUTED));
    }
    let top_lbl = format!("{:>5}", theme::format_compact_count(chart_max));
    buf.set_string(
        y_axis_area.x,
        bars_top_y,
        top_lbl,
        Style::default().fg(theme::TEXT_DIM),
    );
    if bars_bottom_y > bars_top_y + 2 {
        let mid_val = chart_max / 2;
        let mid_lbl = format!("{:>5}", theme::format_compact_count(mid_val));
        buf.set_string(
            y_axis_area.x,
            (bars_top_y + bars_bottom_y) / 2,
            mid_lbl,
            Style::default().fg(theme::TEXT_DIM),
        );
    }
    buf.set_string(
        y_axis_area.x,
        bars_bottom_y,
        "    0",
        Style::default().fg(theme::TEXT_DIM),
    );

    let geom = compute_bar_geometry(plot_area.width, app.monitor.hourly_messages.len());
    let chart_rect = Rect::new(
        plot_area.x + geom.left_pad,
        plot_area.y,
        geom.used_width.min(plot_area.width),
        plot_area.height,
    );
    let bars_h = u128::from(chart_rect.height.saturating_sub(1));

    let bars: Vec<Bar> = app
        .monitor
        .hourly_messages
        .iter()
        .enumerate()
        .map(|(idx, &count)| {
            let hours_ago = 23 - idx;
            let label = if hours_ago == 0 {
                if geom.bar_width >= 3 {
                    "now".to_string()
                } else {
                    "0h".to_string()
                }
            } else if hours_ago == 23 || hours_ago % 4 == 0 {
                if geom.bar_width >= 4 {
                    format!("-{hours_ago}h")
                } else if geom.bar_width == 3 {
                    format!("{hours_ago}h")
                } else {
                    hours_ago.to_string()
                }
            } else {
                String::new()
            };

            let bar_color = if hours_ago == 0 {
                theme::ACCENT
            } else {
                theme::VIOLET
            };
            let fills_bottom_cell = u128::from(count) * bars_h >= u128::from(chart_max);
            let value_style = if fills_bottom_cell {
                Style::default()
                    .fg(Color::Black)
                    .bg(bar_color)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD)
            };

            Bar::default()
                .value(count)
                .label(Line::from(label))
                .style(Style::default().fg(bar_color))
                .value_style(value_style)
                .text_value(if count == 0 {
                    String::new()
                } else {
                    theme::format_compact_count(count)
                })
        })
        .collect();

    let chart = BarChart::default()
        .data(BarGroup::default().bars(&bars))
        .max(chart_max)
        .bar_width(geom.bar_width)
        .bar_gap(geom.bar_gap)
        .bar_style(Style::default().fg(theme::VIOLET))
        .value_style(
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        )
        .label_style(Style::default().fg(theme::TEXT_MUTED));
    frame.render_widget(chart, chart_rect);

    // Paint subtle baseline under 0-count bars and an optional empty hint.
    let buf = frame.buffer_mut();
    let stride = geom.bar_width + geom.bar_gap;
    for (idx, &count) in app.monitor.hourly_messages.iter().enumerate() {
        if count == 0 {
            let bx = chart_rect.x + idx as u16 * stride;
            for dx in 0..geom.bar_width {
                let x = bx + dx;
                if x < chart_rect.right() && buf[(x, bars_bottom_y)].symbol() == " " {
                    buf[(x, bars_bottom_y)]
                        .set_symbol("▁")
                        .set_style(Style::default().fg(theme::BORDER_MUTED));
                }
            }
        }
    }

    if total_24h == 0 && chart_rect.height >= 4 && chart_rect.width >= 38 {
        let hint = "No messages recorded in the last 24h";
        let hy = chart_rect.y + (chart_rect.height - 2) / 2;
        let hx = chart_rect.x + (chart_rect.width - hint.len() as u16) / 2;
        buf.set_string(hx, hy, hint, Style::default().fg(theme::TEXT_DIM));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bar_geometry_scales_beyond_five_and_fills_wide_terminals() {
        // Regression test for the old `.clamp(2, 5)` bug capping chart width at 143 cols.
        let wide = compute_bar_geometry(191, 24);
        assert_eq!(wide.bar_width, 7);
        assert_eq!(wide.bar_gap, 1);
        assert_eq!(wide.used_width, 191);
        assert_eq!(wide.left_pad, 0);

        let ultrawide = compute_bar_geometry(240, 24);
        assert_eq!(ultrawide.bar_width, 9);
        assert_eq!(ultrawide.used_width, 239);
        assert_eq!(ultrawide.left_pad, 0);

        // Medium terminal uses gaps nicely and stays centered within symmetric slack.
        let med = compute_bar_geometry(120, 24);
        assert!(med.used_width >= 100);
        assert!(med.bar_gap >= 1);

        // Narrow terminal gracefully falls back to 0 gap without overflowing.
        let narrow = compute_bar_geometry(40, 24);
        assert_eq!(narrow.bar_width, 1);
        assert_eq!(narrow.bar_gap, 0);
        assert_eq!(narrow.used_width, 24);
    }
}
