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
use crate::services::updater_service;
use crate::tui::app::{App, SettingsFocus};
use crate::tui::monitor::{MonitorState, format_uptime};
use crate::tui::settings_catalog::{
    SettingCategory, default_display_value, format_display_value, value_for_key,
};

pub fn render_overview(frame: &mut Frame, area: Rect, app: &App) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(area);

    let live_cell = match &app.monitor.live {
        Some(m) => Cell::from(format!(
            "ONLINE ({}, {} online / {} ws)",
            format_uptime(m.uptime_secs),
            m.ws_online_users,
            m.ws_sessions
        ))
        .style(Style::default().fg(Color::Green)),
        None => Cell::from("OFFLINE").style(Style::default().fg(Color::Red)),
    };

    let stats_rows = vec![
        Row::new([Cell::from("Live Server"), live_cell]),
        Row::new([
            Cell::from("Human Users"),
            Cell::from(app.stats.human_users.to_string()),
        ]),
        Row::new([
            Cell::from("Bot Accounts"),
            Cell::from(app.stats.bot_users.to_string()),
        ]),
        Row::new([
            Cell::from("Active Sessions"),
            Cell::from(app.stats.active_sessions.to_string()),
        ]),
        Row::new([
            Cell::from("Communities (Guilds)"),
            Cell::from(app.stats.guilds.to_string()),
        ]),
        Row::new([
            Cell::from("Discoverable Guilds"),
            Cell::from(app.stats.discoverable_guilds.to_string()),
        ]),
        Row::new([
            Cell::from("Pending Discovery Apps"),
            Cell::from(app.stats.pending_discovery_apps.to_string()),
        ]),
        Row::new([
            Cell::from("Channels & Threads"),
            Cell::from(app.stats.channels.to_string()),
        ]),
        Row::new([
            Cell::from("Messages"),
            Cell::from(app.stats.messages.to_string()),
        ]),
        Row::new([
            Cell::from("DB Schema Version"),
            Cell::from(format!("v{}", app.stats.schema_version)),
        ]),
        Row::new([
            Cell::from("Settings Version"),
            Cell::from(format!("v{}", app.stats.settings_version)),
        ]),
    ];

    let stats_table = Table::new(
        stats_rows,
        [Constraint::Percentage(65), Constraint::Percentage(35)],
    )
    .header(
        Row::new(["Metric", "Count"]).style(
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ),
    )
    .block(
        Block::default()
            .borders(Borders::ALL)
            .title(" Instance Metrics "),
    );
    frame.render_widget(stats_table, cols[0]);

    let s = &app.settings;
    let info_rows = vec![
        Row::new([
            Cell::from("Instance Name"),
            Cell::from(s.branding.name.clone()),
        ]),
        Row::new([
            Cell::from("Public HTTP URL"),
            Cell::from(app.config.public_http_url.clone()),
        ]),
        Row::new([
            Cell::from("Public WS URL"),
            Cell::from(app.config.public_ws_url.clone()),
        ]),
        Row::new([
            Cell::from("Login Mode"),
            Cell::from(s.auth.login_mode.as_str()),
        ]),
        Row::new([
            Cell::from("Tag Style"),
            Cell::from(s.auth.tag_style.as_str()),
        ]),
        Row::new([
            Cell::from("Registration"),
            Cell::from(s.auth.registration_mode.as_str()),
        ]),
        Row::new([
            Cell::from("Guild Creation"),
            Cell::from(s.community.guild_creation_policy.as_str()),
        ]),
        Row::new([
            Cell::from("Discovery Enabled"),
            Cell::from(s.discovery.enabled.to_string()),
        ]),
        Row::new([
            Cell::from("Discovery Min Members"),
            Cell::from(s.discovery.min_member_count.to_string()),
        ]),
        Row::new([
            Cell::from("Discovery Auto-Approve"),
            Cell::from(s.discovery.auto_approve.to_string()),
        ]),
    ];

    let info_table = Table::new(
        info_rows,
        [Constraint::Percentage(45), Constraint::Percentage(55)],
    )
    .header(
        Row::new(["Policy / Endpoint", "Active Value"]).style(
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ),
    )
    .block(
        Block::default()
            .borders(Borders::ALL)
            .title(" Active Configuration "),
    );
    frame.render_widget(info_table, cols[1]);
}

pub fn render_monitor(frame: &mut Frame, area: Rect, app: &App) {
    let vert = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(5),
            Constraint::Percentage(46),
            Constraint::Min(8),
        ])
        .split(area);

    let top_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage(34),
            Constraint::Percentage(33),
            Constraint::Percentage(33),
        ])
        .split(vert[0]);

    let m = &app.monitor;
    let status_lines = match &m.live {
        Some(snap) => {
            let rss_text = match snap.memory_rss_bytes {
                Some(b) => format!("{:.1} MiB", b as f64 / (1024.0 * 1024.0)),
                None => "n/a".to_string(),
            };
            vec![
                Line::from(vec![
                    Span::styled(
                        if m.paused { "PAUSED" } else { "ONLINE" },
                        Style::default()
                            .fg(if m.paused {
                                Color::Yellow
                            } else {
                                Color::Green
                            })
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(format!("  │  Up: {}", format_uptime(snap.uptime_secs))),
                ]),
                Line::from(format!(
                    "Online: {} users ({} WS)  │  RAM: {}",
                    snap.ws_online_users, snap.ws_sessions, rss_text
                )),
                Line::from(format!(
                    "HTTP Total: {}  │  Errors: {}  │  429: {}",
                    snap.http_requests_total, snap.http_errors_total, snap.http_rate_limited_total
                )),
            ]
        }
        None => vec![
            Line::from(Span::styled(
                "SERVER OFFLINE (showing DB metrics only)",
                Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
            )),
            Line::from(format!(
                "Expected endpoint: http://{}:{}",
                app.config.host, app.config.port
            )),
            Line::from("Start rigel-server to see live HTTP/Gateway/RAM/CPU metrics."),
        ],
    };
    let status_box = Paragraph::new(status_lines).block(
        Block::default()
            .borders(Borders::ALL)
            .title(" Live Status "),
    );
    frame.render_widget(status_box, top_cols[0]);

    let (pool_ratio, pool_label) = match &m.live {
        Some(snap) => {
            let active = snap.db_pool_size.saturating_sub(snap.db_pool_idle as u32);
            let ratio = (active as f64 / snap.db_pool_max.max(1) as f64).clamp(0.0, 1.0);
            (
                ratio,
                format!(
                    "{active} active / {} open (max {})",
                    snap.db_pool_size, snap.db_pool_max
                ),
            )
        }
        None => (0.0, "server offline".to_string()),
    };
    let pool_gauge = Gauge::default()
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" DB Pool Load "),
        )
        .gauge_style(Style::default().fg(Color::Cyan))
        .ratio(pool_ratio)
        .label(pool_label);
    frame.render_widget(pool_gauge, top_cols[1]);

    let (cpu_ratio, cpu_label) = match m.live.as_ref().and_then(|s| s.cpu_percent) {
        Some(pct) => (
            ((pct as f64) / 100.0).clamp(0.0, 1.0),
            format!("{pct:.1}% CPU"),
        ),
        None => (0.0, "n/a".to_string()),
    };
    let cpu_gauge = Gauge::default()
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Process CPU "),
        )
        .gauge_style(Style::default().fg(Color::Yellow))
        .ratio(cpu_ratio)
        .label(cpu_label);
    frame.render_widget(cpu_gauge, top_cols[2]);

    let mid_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(vert[1]);

    let http_data: Vec<u64> = m.http_rps.iter().copied().collect();
    let http_spark = Sparkline::default()
        .block(Block::default().borders(Borders::ALL).title(format!(
            " HTTP req/s (now: {}, max: {}, avg: {:.1}) ",
            MonitorState::last_u64(&m.http_rps),
            MonitorState::max_u64(&m.http_rps),
            MonitorState::avg_f64(&m.http_rps),
        )))
        .data(http_data)
        .style(Style::default().fg(Color::Cyan));
    frame.render_widget(http_spark, mid_cols[0]);

    let ws_data: Vec<u64> = m.ws_eps.iter().copied().collect();
    let ws_spark = Sparkline::default()
        .block(Block::default().borders(Borders::ALL).title(format!(
            " Gateway events/s (now: {}, max: {}, avg: {:.1}) ",
            MonitorState::last_u64(&m.ws_eps),
            MonitorState::max_u64(&m.ws_eps),
            MonitorState::avg_f64(&m.ws_eps),
        )))
        .data(ws_data)
        .style(Style::default().fg(Color::Green));
    frame.render_widget(ws_spark, mid_cols[1]);

    let bot_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(45), Constraint::Percentage(55)])
        .split(vert[2]);

    let lat_data: Vec<u64> = m.db_latency_us.iter().copied().collect();
    let lat_now_ms = MonitorState::last_u64(&m.db_latency_us) as f64 / 1000.0;
    let lat_max_ms = MonitorState::max_u64(&m.db_latency_us) as f64 / 1000.0;
    let lat_avg_ms = MonitorState::avg_f64(&m.db_latency_us) / 1000.0;
    let lat_spark = Sparkline::default()
        .block(Block::default().borders(Borders::ALL).title(format!(
            " MySQL Latency (now: {lat_now_ms:.2}ms, max: {lat_max_ms:.2}ms, avg: {lat_avg_ms:.2}ms) "
        )))
        .data(lat_data)
        .style(Style::default().fg(Color::Yellow));
    frame.render_widget(lat_spark, bot_cols[0]);

    let total_24h: u64 = m.hourly_messages.iter().copied().sum();
    let bars: Vec<Bar> = m
        .hourly_messages
        .iter()
        .enumerate()
        .map(|(idx, &count)| {
            let hours_ago = 23 - idx;
            let label = if hours_ago == 0 {
                "now".to_string()
            } else if hours_ago % 4 == 0 {
                format!("-{hours_ago}h")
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
        .bar_width(3)
        .bar_gap(1)
        .bar_style(Style::default().fg(Color::Magenta))
        .value_style(Style::default().fg(Color::White));
    frame.render_widget(msg_chart, bot_cols[1]);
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
        .map(|cat| Row::new([Cell::from(cat.label())]))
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
    let item_rows: Vec<Row> = specs
        .iter()
        .map(|spec| {
            let cur = format_display_value(value_for_key(&app.settings, spec.key).as_deref());
            let def = default_display_value(spec.key);
            let value_style = if cur != def {
                Style::default().fg(Color::Green)
            } else {
                Style::default()
            };
            Row::new([
                Cell::from(spec.label),
                Cell::from(cur).style(value_style),
                Cell::from(def).style(Style::default().fg(Color::DarkGray)),
            ])
        })
        .collect();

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
            .title(format!(" {} ", app.active_category().label())),
    )
    .row_highlight_style(
        Style::default()
            .bg(Color::Blue)
            .fg(Color::White)
            .add_modifier(Modifier::BOLD),
    );
    let mut item_state = TableState::default().with_selected(Some(app.item_idx));
    frame.render_stateful_widget(items_table, right[0], &mut item_state);

    let desc_lines = match app.selected_spec() {
        Some(spec) => vec![
            Line::from(vec![
                Span::styled(
                    spec.key,
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw(" — "),
                Span::raw(spec.label),
            ]),
            Line::from(spec.description),
        ],
        None => vec![Line::from("No setting selected.")],
    };
    let desc_box = Paragraph::new(desc_lines)
        .wrap(Wrap { trim: true })
        .block(Block::default().borders(Borders::ALL).title(" Details "));
    frame.render_widget(desc_box, right[1]);
}

pub fn render_users(frame: &mut Frame, area: Rect, app: &App) {
    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(6), Constraint::Length(5)])
        .split(area);

    let title = if app.users_search.is_empty() {
        format!(" Users ({}) ", app.users.len())
    } else {
        format!(
            " Users ({}) — filter: \"{}\" (Esc to clear) ",
            app.users.len(),
            app.users_search
        )
    };

    let rows: Vec<Row> = app
        .users
        .iter()
        .map(|u| {
            let role_label = if u.bot {
                "BOT"
            } else if u.is_staff() {
                "STAFF"
            } else {
                "USER"
            };
            let role_style = if u.bot {
                Style::default().fg(Color::Magenta)
            } else if u.is_staff() {
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::Gray)
            };
            Row::new([
                Cell::from(u.id.clone()),
                Cell::from(format!("{}#{}", u.username, u.discriminator)),
                Cell::from(role_label).style(role_style),
                Cell::from(u.guild_count.to_string()),
                Cell::from(u.session_count.to_string()),
                Cell::from(short_iso(u.created_at)),
            ])
        })
        .collect();

    let table = Table::new(
        rows,
        [
            Constraint::Length(20),
            Constraint::Percentage(30),
            Constraint::Length(8),
            Constraint::Length(8),
            Constraint::Length(10),
            Constraint::Min(16),
        ],
    )
    .header(
        Row::new(["ID", "Username", "Role", "Guilds", "Sessions", "Created"]).style(
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ),
    )
    .block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::Cyan))
            .title(title),
    )
    .row_highlight_style(
        Style::default()
            .bg(Color::Blue)
            .fg(Color::White)
            .add_modifier(Modifier::BOLD),
    );

    let mut state = TableState::default().with_selected(if app.users.is_empty() {
        None
    } else {
        Some(app.users_idx)
    });
    frame.render_stateful_widget(table, layout[0], &mut state);

    let detail_lines = match app.users.get(app.users_idx) {
        Some(u) => vec![
            Line::from(vec![
                Span::styled(
                    &u.username,
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw(format!(
                    "  (ID: {}, Display: {})",
                    u.id,
                    u.global_name.as_deref().unwrap_or("-")
                )),
            ]),
            Line::from(format!(
                "Flags: {}  │  Bot: {}  │  Guilds: {}  │  Active Sessions: {}",
                u.flag_summary(),
                u.bot,
                u.guild_count,
                u.session_count
            )),
        ],
        None => vec![Line::from("No users match the current filter.")],
    };
    let details = Paragraph::new(detail_lines)
        .wrap(Wrap { trim: true })
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Selected User "),
        );
    frame.render_widget(details, layout[1]);
}

pub fn render_guilds(frame: &mut Frame, area: Rect, app: &App) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(46), Constraint::Percentage(54)])
        .split(area);

    let mut title = if app.guilds_pending_only {
        format!(" Guilds — Pending Only ({}) ", app.guilds.len())
    } else {
        format!(" Guilds ({}) ", app.guilds.len())
    };
    if !app.guilds_search.is_empty() {
        title.push_str(&format!("[search: \"{}\"] ", app.guilds_search));
    }

    let rows: Vec<Row> = app
        .guilds
        .iter()
        .map(|g| {
            let (disc_text, disc_style) = match g.discovery_status.as_deref() {
                Some("pending") => (
                    "pending",
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                ),
                Some("approved") => ("approved", Style::default().fg(Color::Green)),
                Some("rejected") => ("rejected", Style::default().fg(Color::Red)),
                Some("removed") => ("removed", Style::default().fg(Color::Red)),
                Some(other) => (other, Style::default()),
                None if g.discoverable => ("listed", Style::default().fg(Color::Green)),
                None => ("-", Style::default().fg(Color::DarkGray)),
            };
            Row::new([
                Cell::from(g.name.clone()),
                Cell::from(g.owner_username.clone()),
                Cell::from(g.member_count.to_string()),
                Cell::from(disc_text).style(disc_style),
            ])
        })
        .collect();

    let table = Table::new(
        rows,
        [
            Constraint::Percentage(40),
            Constraint::Percentage(26),
            Constraint::Length(9),
            Constraint::Min(10),
        ],
    )
    .header(
        Row::new(["Name", "Owner", "Members", "Discovery"]).style(
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ),
    )
    .block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::Cyan))
            .title(title),
    )
    .row_highlight_style(
        Style::default()
            .bg(Color::Blue)
            .fg(Color::White)
            .add_modifier(Modifier::BOLD),
    );

    let mut state = TableState::default().with_selected(if app.guilds.is_empty() {
        None
    } else {
        Some(app.guilds_idx)
    });
    frame.render_stateful_widget(table, cols[0], &mut state);

    let detail_lines: Vec<Line> = match app.guilds.get(app.guilds_idx) {
        Some(g) => {
            let snap = app.guild_snapshot.as_ref().filter(|s| s.guild_id == g.id);
            let mut lines = vec![
                Line::from(vec![
                    Span::styled(
                        &g.name,
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!("  ({})", g.id),
                        Style::default().fg(Color::DarkGray),
                    ),
                ]),
                Line::from(format!(
                    "Owner: {} ({})  │  Created: {}",
                    g.owner_username,
                    g.owner_id,
                    short_iso(g.created_at)
                )),
                Line::from(format!(
                    "Verif: {}  │  NSFW: {}  │  Vanity: {}",
                    g.verification_label(),
                    if g.nsfw { "yes" } else { "no" },
                    g.vanity_url_code.as_deref().unwrap_or("-")
                )),
            ];

            if let Some(s) = snap {
                lines.push(Line::from(format!(
                    "Filter: {}  │  Notifs: {}  │  AFK: {} ({}s)",
                    s.explicit_filter_label(),
                    s.notifications_label(),
                    s.afk_channel_name.as_deref().unwrap_or("-"),
                    s.afk_timeout
                )));
                lines.push(Line::from(format!(
                    "System: {}  │  Rules: {}",
                    s.system_channel_name
                        .as_deref()
                        .map(|n| format!("#{n}"))
                        .unwrap_or_else(|| "-".to_string()),
                    s.rules_channel_name
                        .as_deref()
                        .map(|n| format!("#{n}"))
                        .unwrap_or_else(|| "-".to_string()),
                )));
            }

            if let Some(ref desc) = g.guild_description {
                lines.push(Line::from(format!("Desc: {desc}")));
            }

            lines.push(Line::from(""));
            lines.push(Line::from(vec![
                Span::styled(
                    "Counts: ",
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw(format!(
                    "{} members │ {} chans │ {} roles │ {} msgs │ {} invites │ {} bans",
                    g.member_count,
                    g.channel_count,
                    g.role_count,
                    g.message_count,
                    g.invite_count,
                    g.ban_count
                )),
            ]));

            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                "Discovery",
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            )));
            match g.discovery_status.as_deref() {
                Some(status) => {
                    let status_color = match status {
                        "pending" => Color::Yellow,
                        "approved" => Color::Green,
                        _ => Color::Red,
                    };
                    lines.push(Line::from(vec![
                        Span::raw("Status: "),
                        Span::styled(
                            status,
                            Style::default()
                                .fg(status_color)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::raw(format!(
                            " (listed: {})  │  {}  │  {}",
                            if g.discoverable { "yes" } else { "no" },
                            g.discovery_category_name().unwrap_or("-"),
                            g.discovery_language.as_deref().unwrap_or("-")
                        )),
                    ]));
                    if !g.discovery_tags.is_empty() {
                        lines.push(Line::from(format!("Tags: {}", g.discovery_tags.join(", "))));
                    }
                    if let Some(ref desc) = g.discovery_description {
                        lines.push(Line::from(format!("Listing: {desc}")));
                    }
                    if let Some(ref reason) = g.discovery_review_reason {
                        lines.push(Line::from(Span::styled(
                            format!("Review reason: {reason}"),
                            Style::default().fg(Color::Yellow),
                        )));
                    }
                    if let Some(ref reason) = g.discovery_removal_reason {
                        lines.push(Line::from(Span::styled(
                            format!("Removal reason: {reason}"),
                            Style::default().fg(Color::Red),
                        )));
                    }
                }
                None => {
                    lines.push(Line::from(Span::styled(
                        "Not applied",
                        Style::default().fg(Color::DarkGray),
                    )));
                }
            }

            if let Some(s) = snap {
                lines.push(Line::from(""));
                let ch_summary = if s.channels.is_empty() {
                    "none".to_string()
                } else {
                    let mut parts: Vec<String> = s
                        .channels
                        .iter()
                        .take(12)
                        .map(|c| {
                            let nsfw = if c.nsfw { " [NSFW]" } else { "" };
                            if c.message_count > 0 {
                                format!("{}{}{} ({})", c.prefix(), c.name, nsfw, c.message_count)
                            } else {
                                format!("{}{}{}", c.prefix(), c.name, nsfw)
                            }
                        })
                        .collect();
                    if g.channel_count as usize > parts.len() {
                        parts.push(format!("+{} more", g.channel_count as usize - parts.len()));
                    }
                    parts.join(", ")
                };
                lines.push(Line::from(vec![
                    Span::styled(
                        format!("Channels ({}): ", g.channel_count),
                        Style::default()
                            .fg(Color::Yellow)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(ch_summary),
                ]));

                let role_summary = if s.roles.is_empty() {
                    "none".to_string()
                } else {
                    let mut parts: Vec<String> = s
                        .roles
                        .iter()
                        .take(12)
                        .map(|r| {
                            if r.is_admin() {
                                format!("{} [ADMIN] ({})", r.name, r.member_count)
                            } else if r.member_count > 0 {
                                format!("{} ({})", r.name, r.member_count)
                            } else {
                                r.name.clone()
                            }
                        })
                        .collect();
                    if g.role_count as usize > parts.len() {
                        parts.push(format!("+{} more", g.role_count as usize - parts.len()));
                    }
                    parts.join(", ")
                };
                lines.push(Line::from(vec![
                    Span::styled(
                        format!("Roles ({}): ", g.role_count),
                        Style::default()
                            .fg(Color::Yellow)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(role_summary),
                ]));

                let member_summary = if s.members.is_empty() {
                    "none".to_string()
                } else {
                    let mut parts: Vec<String> = s
                        .members
                        .iter()
                        .take(15)
                        .map(|m| {
                            let label = m.nick.as_deref().unwrap_or(&m.username);
                            if m.user_id == g.owner_id {
                                format!("{label} [OWNER]")
                            } else if m.bot {
                                format!("{label} [BOT]")
                            } else {
                                label.to_string()
                            }
                        })
                        .collect();
                    if g.member_count as usize > parts.len() {
                        parts.push(format!("+{} more", g.member_count as usize - parts.len()));
                    }
                    parts.join(", ")
                };
                lines.push(Line::from(vec![
                    Span::styled(
                        format!("Members ({}): ", g.member_count),
                        Style::default()
                            .fg(Color::Yellow)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(member_summary),
                ]));

                let invite_summary = if s.invites.is_empty() {
                    "none".to_string()
                } else {
                    s.invites
                        .iter()
                        .take(8)
                        .map(|i| {
                            if i.max_uses == 0 {
                                format!("{} (#{}, {} uses)", i.code, i.channel_name, i.uses)
                            } else {
                                format!(
                                    "{} (#{}, {}/{})",
                                    i.code, i.channel_name, i.uses, i.max_uses
                                )
                            }
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                lines.push(Line::from(vec![
                    Span::styled(
                        format!("Invites ({}): ", g.invite_count),
                        Style::default()
                            .fg(Color::Yellow)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(invite_summary),
                ]));

                let ban_summary = if s.bans.is_empty() {
                    "none".to_string()
                } else {
                    s.bans
                        .iter()
                        .take(8)
                        .map(|b| match b.reason.as_deref() {
                            Some(r) => format!("{} ({r})", b.username),
                            None => b.username.clone(),
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                lines.push(Line::from(vec![
                    Span::styled(
                        format!("Bans ({}): ", g.ban_count),
                        Style::default()
                            .fg(Color::Yellow)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(ban_summary),
                ]));
            }

            lines
        }
        None => vec![Line::from("No communities match the current filter.")],
    };

    let details = Paragraph::new(detail_lines)
        .wrap(Wrap { trim: true })
        .scroll((app.guild_detail_scroll, 0))
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Guild Details (PgUp/PgDn or [/] to scroll) "),
        );
    frame.render_widget(details, cols[1]);
}

pub fn render_updates(frame: &mut Frame, area: Rect, app: &App) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(45), Constraint::Percentage(55)])
        .split(area);

    let target = updater_service::current_target_triple().unwrap_or("unsupported");
    let latest_tag = app
        .update_check
        .as_ref()
        .map(|c| c.release.tag_name.as_str())
        .unwrap_or("(not checked — press [c])");
    let status_text = match &app.update_check {
        None => "Not checked yet".to_string(),
        Some(c) if c.update_available => format!("Update available: {}", c.release.tag_name),
        Some(_) => "Up to date".to_string(),
    };
    let asset_text = match app
        .update_check
        .as_ref()
        .and_then(|c| c.release.archive_asset.as_ref())
    {
        Some(a) => format!("{} ({:.1} MiB)", a.name, a.size as f64 / (1024.0 * 1024.0)),
        None => "-".to_string(),
    };

    let rows = vec![
        Row::new([
            Cell::from("Current Version"),
            Cell::from(format!("v{}", env!("CARGO_PKG_VERSION"))),
        ]),
        Row::new([Cell::from("Target Platform"), Cell::from(target)]),
        Row::new([
            Cell::from("DB Schema Version"),
            Cell::from(format!("v{}", app.stats.schema_version)),
        ]),
        Row::new([
            Cell::from("Include Pre-releases"),
            Cell::from(app.include_prerelease.to_string()),
        ]),
        Row::new([Cell::from("Latest Release"), Cell::from(latest_tag)]),
        Row::new([Cell::from("Status"), Cell::from(status_text)]),
        Row::new([Cell::from("Binary Asset"), Cell::from(asset_text)]),
        Row::new([
            Cell::from("Active Sessions"),
            Cell::from(app.stats.active_sessions.to_string()),
        ]),
    ];

    let info_table = Table::new(
        rows,
        [Constraint::Percentage(42), Constraint::Percentage(58)],
    )
    .header(
        Row::new(["System / Update", "Value"]).style(
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ),
    )
    .block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::Cyan))
            .title(" Updates & Maintenance "),
    );
    frame.render_widget(info_table, cols[0]);

    let notes_lines: Vec<Line> = match &app.update_check {
        Some(check) => {
            let mut out = vec![
                Line::from(vec![
                    Span::styled(
                        &check.release.tag_name,
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(if check.release.prerelease {
                        " (pre-release)"
                    } else {
                        " (stable)"
                    }),
                ]),
                Line::from(Span::styled(
                    &check.release.html_url,
                    Style::default().fg(Color::DarkGray),
                )),
                Line::from(""),
            ];
            for line in check.release.body.lines().take(24) {
                out.push(Line::from(line.to_string()));
            }
            out
        }
        None => vec![
            Line::from("Press [c] to check GitHub Releases (rigelchat/server)."),
            Line::from("Press [p] to toggle pre-release builds."),
            Line::from("Press [u] to download, SHA-256 verify, and install the update."),
            Line::from("Press [m] to purge expired sessions from user_sessions."),
        ],
    };

    let notes_box = Paragraph::new(notes_lines)
        .wrap(Wrap { trim: false })
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Release Notes "),
        );
    frame.render_widget(notes_box, cols[1]);
}

fn short_iso(ms: u64) -> String {
    let iso = millis_to_iso(ms);
    iso.get(..16).map(|s| s.replace('T', " ")).unwrap_or(iso)
}
