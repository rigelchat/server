use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{
        Bar, BarChart, BarGroup, Block, Borders, Cell, Gauge, Paragraph, Row, Sparkline, Table,
        TableState, Wrap,
    },
};

use crate::models::serde_helpers::millis_to_iso;
use crate::services::admin;
use crate::settings::{LoginMode, RegistrationMode};
use crate::tui::app::{App, SettingsFocus};
use crate::tui::monitor::{MonitorState, format_uptime};
use crate::tui::settings_catalog::{
    SettingCategory, default_display_value, format_display_value, specs_for_category, value_for_key,
};

pub fn render_overview(frame: &mut Frame, area: Rect, app: &App) {
    let vert = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(5), Constraint::Min(8)])
        .split(area);

    let kpis = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage(25),
            Constraint::Percentage(25),
            Constraint::Percentage(25),
            Constraint::Percentage(25),
        ])
        .split(vert[0]);

    let (srv_badge, srv_color, srv_l2, srv_l3) = match &app.monitor.live {
        Some(m) => (
            format!("● ONLINE  ({})", format_uptime(m.uptime_secs)),
            Color::Green,
            format!("{} online │ {} WS", m.ws_online_users, m.ws_sessions),
            format!(
                "HTTP: {} req │ {} err",
                m.http_requests_total, m.http_errors_total
            ),
        ),
        None => (
            "○ OFFLINE".to_string(),
            Color::Red,
            format!("{}:{}", app.config.host, app.config.port),
            "Server metrics offline".to_string(),
        ),
    };
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(Span::styled(
                srv_badge,
                Style::default().fg(srv_color).add_modifier(Modifier::BOLD),
            )),
            Line::from(srv_l2),
            Line::from(Span::styled(srv_l3, Style::default().fg(Color::DarkGray))),
        ])
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(srv_color))
                .title(" Server "),
        ),
        kpis[0],
    );

    frame.render_widget(
        Paragraph::new(vec![
            Line::from(vec![
                Span::styled(
                    format!("{} ", app.stats.human_users),
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw(format!("humans  │  {} bots", app.stats.bot_users)),
            ]),
            Line::from(format!(
                "Staff: {}  │  Active sess: {}",
                app.stats.staff_users, app.stats.active_sessions
            )),
            Line::from(Span::styled(
                format!(
                    "Login: {} │ Reg: {}",
                    app.settings.auth.login_mode.as_str(),
                    app.settings.auth.registration_mode.as_str()
                ),
                Style::default().fg(Color::DarkGray),
            )),
        ])
        .block(Block::default().borders(Borders::ALL).title(" Users ")),
        kpis[1],
    );

    let pending_color = if app.stats.pending_discovery_apps > 0 {
        Color::Yellow
    } else {
        Color::Green
    };
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(vec![
                Span::styled(
                    format!("{} ", app.stats.guilds),
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw(format!(
                    "guilds  │  {} listed",
                    app.stats.discoverable_guilds
                )),
            ]),
            Line::from(vec![
                Span::raw("Pending apps: "),
                Span::styled(
                    app.stats.pending_discovery_apps.to_string(),
                    Style::default()
                        .fg(pending_color)
                        .add_modifier(Modifier::BOLD),
                ),
            ]),
            Line::from(Span::styled(
                format!("Channels & threads: {}", app.stats.channels),
                Style::default().fg(Color::DarkGray),
            )),
        ])
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Communities "),
        ),
        kpis[2],
    );

    let msg_24h: u64 = app.monitor.hourly_messages.iter().copied().sum();
    let db_ms = MonitorState::last_u64(&app.monitor.db_latency_us) as f64 / 1000.0;
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(vec![
                Span::styled(
                    format!("{msg_24h} "),
                    Style::default()
                        .fg(Color::Magenta)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw("msgs (24h)"),
            ]),
            Line::from(format!("Total msgs: {}", app.stats.messages)),
            Line::from(Span::styled(
                format!(
                    "DB ping: {db_ms:.2}ms │ Schema v{}",
                    app.stats.schema_version
                ),
                Style::default().fg(Color::DarkGray),
            )),
        ])
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Activity & DB "),
        ),
        kpis[3],
    );

    let body_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(vert[1]);

    let mut alerts: Vec<Line> = Vec::new();
    if !app.monitor.server_online {
        alerts.push(Line::from(vec![
            Span::styled("⚠ ", Style::default().fg(Color::Red)),
            Span::raw("Server metrics endpoint unreachable (DB-only mode)"),
        ]));
    }
    if app.stats.staff_users == 0 {
        alerts.push(Line::from(vec![
            Span::styled("⚠ ", Style::default().fg(Color::Red)),
            Span::raw("No STAFF user exists yet  "),
            Span::styled("[u] Users", Style::default().fg(Color::Cyan)),
        ]));
    }
    if app.stats.pending_discovery_apps > 0 {
        alerts.push(Line::from(vec![
            Span::styled("⚠ ", Style::default().fg(Color::Yellow)),
            Span::raw(format!(
                "{} pending discovery application(s)  ",
                app.stats.pending_discovery_apps
            )),
            Span::styled("[p] Review", Style::default().fg(Color::Cyan)),
        ]));
    }
    if app.settings.auth.registration_mode == RegistrationMode::Open {
        alerts.push(Line::from(vec![
            Span::styled("ℹ ", Style::default().fg(Color::Yellow)),
            Span::raw("Registration is OPEN to anyone  "),
            Span::styled("[s] Settings", Style::default().fg(Color::Cyan)),
        ]));
    }
    if app.settings.auth.login_mode == LoginMode::Email {
        alerts.push(Line::from(vec![
            Span::styled("ℹ ", Style::default().fg(Color::Yellow)),
            Span::raw("Email login mode active (no SMTP password reset)"),
        ]));
    }
    let cors_wildcard = app.config.cors_allowed_origins.is_empty()
        || app.config.cors_allowed_origins.iter().any(|o| o == "*");
    if cors_wildcard {
        alerts.push(Line::from(vec![
            Span::styled("⚠ ", Style::default().fg(Color::Yellow)),
            Span::raw("CORS allows '*' (restrict CORS_ALLOWED_ORIGINS in prod)"),
        ]));
    }
    if app.stats.expired_sessions > 0 {
        alerts.push(Line::from(vec![
            Span::styled("ℹ ", Style::default().fg(Color::Yellow)),
            Span::raw(format!(
                "{} expired session(s) in DB  ",
                app.stats.expired_sessions
            )),
            Span::styled("[m] Purge", Style::default().fg(Color::Cyan)),
        ]));
    }
    if admin::emoji_assets_ready() {
        alerts.push(Line::from(vec![
            Span::styled("✓ ", Style::default().fg(Color::Green)),
            Span::raw("Twemoji SVG assets ready (static/emoji)"),
        ]));
    } else {
        alerts.push(Line::from(vec![
            Span::styled("ℹ ", Style::default().fg(Color::Yellow)),
            Span::raw("Twemoji SVGs not downloaded yet (static/emoji)"),
        ]));
    }
    alerts.push(Line::from(vec![
        Span::styled("✓ ", Style::default().fg(Color::Green)),
        Span::raw(format!(
            "Runtime settings v{} │ Public HTTP: {}",
            app.stats.settings_version, app.config.public_http_url
        )),
    ]));

    frame.render_widget(
        Paragraph::new(alerts).wrap(Wrap { trim: true }).block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Alerts & Instance Health "),
        ),
        body_cols[0],
    );

    let mut recent: Vec<Line> = Vec::new();
    recent.push(Line::from(Span::styled(
        "Newest Users",
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD),
    )));
    if app.stats.recent_users.is_empty() {
        recent.push(Line::from(Span::styled(
            "  (no users yet)",
            Style::default().fg(Color::DarkGray),
        )));
    } else {
        for u in &app.stats.recent_users {
            let tag = if u.bot {
                " [BOT]"
            } else if u.is_staff() {
                " [STAFF]"
            } else {
                ""
            };
            recent.push(Line::from(vec![
                Span::raw(format!("  • {}", u.username)),
                Span::styled(tag, Style::default().fg(Color::Yellow)),
                Span::styled(
                    format!("  ({})", short_iso(u.created_at)),
                    Style::default().fg(Color::DarkGray),
                ),
            ]));
        }
    }

    recent.push(Line::from(""));
    recent.push(Line::from(Span::styled(
        "Newest Communities",
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD),
    )));
    if app.stats.recent_guilds.is_empty() {
        recent.push(Line::from(Span::styled(
            "  (no communities yet)",
            Style::default().fg(Color::DarkGray),
        )));
    } else {
        for g in &app.stats.recent_guilds {
            let disc = if g.discoverable {
                " [DISCOVERABLE]"
            } else {
                ""
            };
            recent.push(Line::from(vec![
                Span::raw(format!("  • {} ({} mbrs)", g.name, g.member_count)),
                Span::styled(disc, Style::default().fg(Color::Green)),
                Span::styled(
                    format!("  ({})", short_iso(g.created_at)),
                    Style::default().fg(Color::DarkGray),
                ),
            ]));
        }
    }

    frame.render_widget(
        Paragraph::new(recent).wrap(Wrap { trim: true }).block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Recent Activity "),
        ),
        body_cols[1],
    );
}

pub fn render_monitor(frame: &mut Frame, area: Rect, app: &App) {
    let vert = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(6),
            Constraint::Percentage(42),
            Constraint::Min(9),
        ])
        .split(area);

    let top_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage(34),
            Constraint::Percentage(22),
            Constraint::Percentage(22),
            Constraint::Percentage(22),
        ])
        .split(vert[0]);

    let m = &app.monitor;
    let target_addr = format!("{}:{}", app.config.host, app.config.port);

    let (status_badge, status_color) = if m.paused {
        ("⏸ PAUSED", Color::Yellow)
    } else if m.server_online {
        ("● ONLINE", Color::Green)
    } else {
        ("○ OFFLINE", Color::Red)
    };

    let status_lines = match &m.live {
        Some(snap) => {
            let rss_text = match snap.memory_rss_bytes {
                Some(b) => format!("{:.1} MiB RSS", b as f64 / (1024.0 * 1024.0)),
                None => "n/a".to_string(),
            };
            vec![
                Line::from(vec![
                    Span::styled(
                        status_badge,
                        Style::default()
                            .fg(status_color)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled("  │  ", Style::default().fg(Color::DarkGray)),
                    Span::raw(format!("Up {}", format_uptime(snap.uptime_secs))),
                ]),
                Line::from(vec![
                    Span::styled("Gateway : ", Style::default().fg(Color::DarkGray)),
                    Span::styled(
                        format!("{} online", snap.ws_online_users),
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(format!(" ({} WS)", snap.ws_sessions)),
                ]),
                Line::from(vec![
                    Span::styled("Memory  : ", Style::default().fg(Color::DarkGray)),
                    Span::raw(rss_text),
                ]),
                Line::from(vec![
                    Span::styled("Listen  : ", Style::default().fg(Color::DarkGray)),
                    Span::styled(target_addr, Style::default().fg(Color::Gray)),
                ]),
            ]
        }
        None => vec![
            Line::from(Span::styled(
                status_badge,
                Style::default()
                    .fg(status_color)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(
                "Live metrics unreachable",
                Style::default().fg(Color::Red),
            )),
            Line::from(vec![
                Span::styled("Target  : ", Style::default().fg(Color::DarkGray)),
                Span::raw(target_addr),
            ]),
            Line::from(Span::styled(
                "Showing MySQL DB metrics only",
                Style::default().fg(Color::DarkGray),
            )),
        ],
    };
    let live_card = Paragraph::new(status_lines).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(status_color))
            .title(" Live Status "),
    );
    frame.render_widget(live_card, top_cols[0]);

    let http_lines = match &m.live {
        Some(snap) => {
            let err_pct = if snap.http_requests_total == 0 {
                0.0
            } else {
                (snap.http_errors_total as f64 / snap.http_requests_total as f64) * 100.0
            };
            let err_color = if snap.http_errors_total > 0 {
                Color::Yellow
            } else {
                Color::Green
            };
            let rl_color = if snap.http_rate_limited_total > 0 {
                Color::Yellow
            } else {
                Color::Green
            };
            vec![
                Line::from(vec![
                    Span::styled("Requests : ", Style::default().fg(Color::DarkGray)),
                    Span::styled(
                        snap.http_requests_total.to_string(),
                        Style::default()
                            .fg(Color::White)
                            .add_modifier(Modifier::BOLD),
                    ),
                ]),
                Line::from(vec![
                    Span::styled("Errors   : ", Style::default().fg(Color::DarkGray)),
                    Span::styled(
                        format!("{} ({err_pct:.1}%)", snap.http_errors_total),
                        Style::default().fg(err_color),
                    ),
                ]),
                Line::from(vec![
                    Span::styled("Rate 429 : ", Style::default().fg(Color::DarkGray)),
                    Span::styled(
                        snap.http_rate_limited_total.to_string(),
                        Style::default().fg(rl_color),
                    ),
                ]),
                Line::from(vec![
                    Span::styled("Now rate : ", Style::default().fg(Color::DarkGray)),
                    Span::styled(
                        format!("{} req/s", MonitorState::last_u64(&m.http_rps)),
                        Style::default().fg(Color::Cyan),
                    ),
                ]),
            ]
        }
        None => vec![
            Line::from(Span::styled(
                "Requests : -",
                Style::default().fg(Color::DarkGray),
            )),
            Line::from(Span::styled(
                "Errors   : -",
                Style::default().fg(Color::DarkGray),
            )),
            Line::from(Span::styled(
                "Rate 429 : -",
                Style::default().fg(Color::DarkGray),
            )),
            Line::from(Span::styled(
                "Server offline",
                Style::default().fg(Color::DarkGray),
            )),
        ],
    };
    let http_card = Paragraph::new(http_lines).block(
        Block::default()
            .borders(Borders::ALL)
            .title(" HTTP Traffic "),
    );
    frame.render_widget(http_card, top_cols[1]);

    let pool_block = Block::default().borders(Borders::ALL).title(" DB Pool ");
    let pool_inner = pool_block.inner(top_cols[2]);
    frame.render_widget(pool_block, top_cols[2]);
    let pool_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(0),
        ])
        .split(pool_inner);
    let (pool_l1, pool_l2, pool_ratio, pool_label, pool_color) = match &m.live {
        Some(snap) => {
            let active = snap.db_pool_size.saturating_sub(snap.db_pool_idle as u32);
            let ratio = (active as f64 / snap.db_pool_max.max(1) as f64).clamp(0.0, 1.0);
            let color = if ratio >= 0.85 {
                Color::Red
            } else if ratio >= 0.6 {
                Color::Yellow
            } else {
                Color::Cyan
            };
            (
                Line::from(vec![
                    Span::styled("Open : ", Style::default().fg(Color::DarkGray)),
                    Span::raw(format!("{} / max {}", snap.db_pool_size, snap.db_pool_max)),
                ]),
                Line::from(vec![
                    Span::styled("Busy : ", Style::default().fg(Color::DarkGray)),
                    Span::raw(format!("{active}  (idle {})", snap.db_pool_idle)),
                ]),
                ratio,
                format!("{:.0}%", ratio * 100.0),
                color,
            )
        }
        None => (
            Line::from(Span::styled(
                "Open : -",
                Style::default().fg(Color::DarkGray),
            )),
            Line::from(Span::styled(
                "Busy : -",
                Style::default().fg(Color::DarkGray),
            )),
            0.0,
            "offline".to_string(),
            Color::DarkGray,
        ),
    };
    frame.render_widget(Paragraph::new(pool_l1), pool_rows[0]);
    frame.render_widget(Paragraph::new(pool_l2), pool_rows[1]);
    frame.render_widget(
        Gauge::default()
            .gauge_style(Style::default().fg(pool_color).bg(Color::DarkGray))
            .ratio(pool_ratio)
            .label(pool_label),
        pool_rows[2],
    );

    let cpu_block = Block::default()
        .borders(Borders::ALL)
        .title(" Process CPU ");
    let cpu_inner = cpu_block.inner(top_cols[3]);
    frame.render_widget(cpu_block, top_cols[3]);
    let cpu_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(0),
        ])
        .split(cpu_inner);
    let (cpu_l1, cpu_l2, cpu_ratio, cpu_label, cpu_color) =
        match m.live.as_ref().and_then(|s| s.cpu_percent) {
            Some(pct) => {
                let ratio = ((pct as f64) / 100.0).clamp(0.0, 1.0);
                let color = if pct >= 85.0 {
                    Color::Red
                } else if pct >= 60.0 {
                    Color::Yellow
                } else {
                    Color::Green
                };
                (
                    Line::from(vec![
                        Span::styled("Now  : ", Style::default().fg(Color::DarkGray)),
                        Span::styled(format!("{pct:.1}%"), Style::default().fg(color)),
                    ]),
                    Line::from(vec![
                        Span::styled("Peak : ", Style::default().fg(Color::DarkGray)),
                        Span::raw(format!("{:.1}%", m.cpu_peak_percent)),
                    ]),
                    ratio,
                    format!("{pct:.1}%"),
                    color,
                )
            }
            None => (
                Line::from(Span::styled(
                    "Now  : n/a",
                    Style::default().fg(Color::DarkGray),
                )),
                Line::from(Span::styled(
                    "Peak : n/a",
                    Style::default().fg(Color::DarkGray),
                )),
                0.0,
                "n/a".to_string(),
                Color::DarkGray,
            ),
        };
    frame.render_widget(Paragraph::new(cpu_l1), cpu_rows[0]);
    frame.render_widget(Paragraph::new(cpu_l2), cpu_rows[1]);
    frame.render_widget(
        Gauge::default()
            .gauge_style(Style::default().fg(cpu_color).bg(Color::DarkGray))
            .ratio(cpu_ratio)
            .label(cpu_label),
        cpu_rows[2],
    );

    let mid_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage(33),
            Constraint::Percentage(33),
            Constraint::Percentage(34),
        ])
        .split(vert[1]);

    let http_w = mid_cols[0].width.saturating_sub(2) as usize;
    let http_spark = Sparkline::default()
        .block(Block::default().borders(Borders::ALL).title(format!(
            " HTTP req/s ({} │ max {} │ avg {:.1}) ",
            MonitorState::last_u64(&m.http_rps),
            MonitorState::max_u64(&m.http_rps),
            MonitorState::avg_f64(&m.http_rps),
        )))
        .data(MonitorState::sparkline_data(&m.http_rps, http_w))
        .style(Style::default().fg(Color::Cyan));
    frame.render_widget(http_spark, mid_cols[0]);

    let ws_w = mid_cols[1].width.saturating_sub(2) as usize;
    let ws_spark = Sparkline::default()
        .block(Block::default().borders(Borders::ALL).title(format!(
            " WS events/s ({} │ max {} │ avg {:.1}) ",
            MonitorState::last_u64(&m.ws_eps),
            MonitorState::max_u64(&m.ws_eps),
            MonitorState::avg_f64(&m.ws_eps),
        )))
        .data(MonitorState::sparkline_data(&m.ws_eps, ws_w))
        .style(Style::default().fg(Color::Green));
    frame.render_widget(ws_spark, mid_cols[1]);

    let lat_w = mid_cols[2].width.saturating_sub(2) as usize;
    let lat_now_ms = MonitorState::last_u64(&m.db_latency_us) as f64 / 1000.0;
    let lat_max_ms = MonitorState::max_u64(&m.db_latency_us) as f64 / 1000.0;
    let lat_avg_ms = MonitorState::avg_f64(&m.db_latency_us) / 1000.0;
    let lat_color = if lat_now_ms >= 25.0 {
        Color::Red
    } else if lat_now_ms >= 5.0 {
        Color::Yellow
    } else {
        Color::Green
    };
    let lat_spark = Sparkline::default()
        .block(Block::default().borders(Borders::ALL).title(format!(
            " MySQL ({lat_now_ms:.2}ms │ max {lat_max_ms:.2}ms │ avg {lat_avg_ms:.2}ms) "
        )))
        .data(MonitorState::sparkline_data(&m.db_latency_us, lat_w))
        .style(Style::default().fg(lat_color));
    frame.render_widget(lat_spark, mid_cols[2]);

    let chart_inner_w = vert[2].width.saturating_sub(2) as usize;
    let (bar_width, bar_gap) = if chart_inner_w >= 71 {
        ((((chart_inner_w - 23) / 24).clamp(2, 5)) as u16, 1u16)
    } else {
        (((chart_inner_w / 24).max(1)) as u16, 0u16)
    };

    let total_24h: u64 = m.hourly_messages.iter().copied().sum();
    let bars: Vec<Bar> = m
        .hourly_messages
        .iter()
        .enumerate()
        .map(|(idx, &count)| {
            let hours_ago = 23 - idx;
            let label = if hours_ago == 0 {
                if bar_width >= 3 {
                    "now".to_string()
                } else {
                    "0h".to_string()
                }
            } else if hours_ago % 4 == 0 {
                if bar_width >= 4 {
                    format!("-{hours_ago}h")
                } else if bar_width == 3 {
                    format!("{hours_ago}h")
                } else {
                    hours_ago.to_string()
                }
            } else {
                String::new()
            };
            Bar::default().value(count).label(Line::from(label))
        })
        .collect();

    let msg_chart = BarChart::default()
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(format!(" Messages / Hour — Last 24h (total: {total_24h}) ")),
        )
        .data(BarGroup::default().bars(&bars))
        .bar_width(bar_width)
        .bar_gap(bar_gap)
        .bar_style(Style::default().fg(Color::Magenta))
        .value_style(Style::default().fg(Color::White));
    frame.render_widget(msg_chart, vert[2]);
}

pub fn render_settings(frame: &mut Frame, area: Rect, app: &App) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(24), Constraint::Min(30)])
        .split(area);

    let cat_border = if app.settings_focus == SettingsFocus::Categories {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let cat_rows: Vec<Row> = SettingCategory::ALL
        .iter()
        .map(|cat| {
            let modified = specs_for_category(*cat)
                .into_iter()
                .filter(|spec| {
                    let cur =
                        format_display_value(value_for_key(&app.settings, spec.key).as_deref());
                    cur != default_display_value(spec.key)
                })
                .count();
            let label = if modified > 0 {
                format!("{} ({modified}*)", cat.label())
            } else {
                cat.label().to_string()
            };
            Row::new([Cell::from(label)])
        })
        .collect();
    let cat_table = Table::new(cat_rows, [Constraint::Percentage(100)])
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(cat_border)
                .title(" Categories "),
        )
        .row_highlight_style(
            Style::default()
                .bg(Color::DarkGray)
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        );
    let mut cat_state = TableState::default().with_selected(Some(app.category_idx));
    frame.render_stateful_widget(cat_table, cols[0], &mut cat_state);

    let right = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(6), Constraint::Length(5)])
        .split(cols[1]);

    let items_border = if app.settings_focus == SettingsFocus::Items {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    };

    let specs = app.current_specs();
    let login_locked = app.stats.human_users > 0;
    let item_rows: Vec<Row> = specs
        .iter()
        .map(|spec| {
            let cur = format_display_value(value_for_key(&app.settings, spec.key).as_deref());
            let def = default_display_value(spec.key);
            let is_locked = spec.key == "auth.login_mode" && login_locked;
            let display_val = if is_locked {
                format!("{cur} [LOCKED]")
            } else {
                cur.clone()
            };
            let value_style = if is_locked {
                Style::default().fg(Color::Yellow)
            } else if cur != def {
                Style::default().fg(Color::Green)
            } else {
                Style::default()
            };
            Row::new([
                Cell::from(spec.label),
                Cell::from(display_val).style(value_style),
                Cell::from(def).style(Style::default().fg(Color::DarkGray)),
            ])
        })
        .collect();

    let items_title = if app.settings_search.is_empty() {
        format!(" {} ", app.active_category().label())
    } else {
        format!(
            " Search: \"{}\" ({} match(es), Esc to clear) ",
            app.settings_search,
            specs.len()
        )
    };

    let items_table = Table::new(
        item_rows,
        [
            Constraint::Percentage(32),
            Constraint::Percentage(42),
            Constraint::Percentage(26),
        ],
    )
    .header(
        Row::new(["Setting", "Value", "Default"]).style(
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ),
    )
    .block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(items_border)
            .title(items_title),
    )
    .row_highlight_style(
        Style::default()
            .bg(Color::Blue)
            .fg(Color::White)
            .add_modifier(Modifier::BOLD),
    );
    let mut item_state = TableState::default().with_selected(if specs.is_empty() {
        None
    } else {
        Some(app.item_idx.min(specs.len().saturating_sub(1)))
    });
    frame.render_stateful_widget(items_table, right[0], &mut item_state);

    let desc_lines = match app.selected_spec() {
        Some(spec) => {
            let mut extra = String::new();
            if spec.key == "auth.login_mode" && login_locked {
                extra.push_str("  [LOCKED: human accounts already exist]");
            } else if spec.key == "branding.owner_id"
                && let Some(ref uname) = app.branding_owner_username
            {
                extra.push_str(&format!("  (resolved: @{uname})"));
            }
            vec![
                Line::from(vec![
                    Span::styled(
                        spec.key,
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(" — "),
                    Span::raw(spec.label),
                    Span::styled(extra, Style::default().fg(Color::Yellow)),
                ]),
                Line::from(spec.description),
            ]
        }
        None => vec![Line::from("No settings match the current search.")],
    };
    let desc_box = Paragraph::new(desc_lines)
        .wrap(Wrap { trim: true })
        .block(Block::default().borders(Borders::ALL).title(" Details "));
    frame.render_widget(desc_box, right[1]);
}

pub(crate) fn short_iso(ms: u64) -> String {
    let iso = millis_to_iso(ms);
    iso.get(..16).map(|s| s.replace('T', " ")).unwrap_or(iso)
}
