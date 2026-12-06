use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Paragraph, Wrap},
};

use crate::services::admin;
use crate::tui::app::{AlertSeverity, App, OverviewFocus};
use crate::tui::monitor::format_uptime;
use crate::tui::theme;

pub fn render_overview(frame: &mut Frame, area: Rect, app: &mut App) {
    let vert = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(5), Constraint::Min(8)])
        .split(area);

    render_kpi_strip(frame, vert[0], app);

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(52), Constraint::Percentage(48)])
        .split(vert[1]);

    render_left_column(frame, cols[0], app);
    render_recent_activity(frame, cols[1], app);
}

fn render_kpi_strip(frame: &mut Frame, area: Rect, app: &App) {
    let kpis = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Ratio(1, 4),
            Constraint::Ratio(1, 4),
            Constraint::Ratio(1, 4),
            Constraint::Ratio(1, 4),
        ])
        .split(area);

    let (srv_badge, srv_color, srv_line2, srv_line3) = match &app.monitor.live {
        Some(m) => (
            format!("ONLINE  ({})", format_uptime(m.uptime_secs)),
            theme::OK,
            format!(
                "Gateway: {} users ({} connections)",
                m.ws_online_users, m.ws_sessions
            ),
            format!("HTTP {}:{}", app.config.host, app.config.port),
        ),
        None => (
            "OFFLINE".to_string(),
            theme::DANGER,
            format!("Target {}:{}", app.config.host, app.config.port),
            "DB-only admin mode".to_string(),
        ),
    };
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(Span::styled(
                srv_badge,
                Style::default().fg(srv_color).add_modifier(Modifier::BOLD),
            )),
            Line::from(srv_line2),
            Line::from(Span::styled(
                srv_line3,
                Style::default().fg(theme::TEXT_MUTED),
            )),
        ])
        .block(theme::status_block(" Instance ", srv_color)),
        kpis[0],
    );

    frame.render_widget(
        Paragraph::new(vec![
            Line::from(vec![
                Span::styled(
                    format!("{} ", app.stats.human_users),
                    Style::default()
                        .fg(theme::ACCENT)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw(format!("humans · {} bots", app.stats.bot_users)),
            ]),
            Line::from(format!(
                "Staff: {} · Sess: {} · Del: {}",
                app.stats.staff_users, app.stats.active_sessions, app.stats.deleted_users
            )),
            Line::from(Span::styled(
                format!(
                    "Login: {} · Registration: {}",
                    app.settings.auth.login_mode.as_str(),
                    app.settings.auth.registration_mode.as_str(),
                ),
                Style::default().fg(theme::TEXT_MUTED),
            )),
        ])
        .block(theme::status_block(" Accounts ", theme::BORDER_MUTED)),
        kpis[1],
    );

    let pending_color = if app.stats.pending_discovery_apps > 0 {
        theme::WARN
    } else {
        theme::OK
    };
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(vec![
                Span::styled(
                    format!("{} ", app.stats.guilds),
                    Style::default()
                        .fg(theme::ACCENT)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw(format!("guilds · {} listed", app.stats.discoverable_guilds)),
            ]),
            Line::from(vec![
                Span::raw("Pending: "),
                Span::styled(
                    app.stats.pending_discovery_apps.to_string(),
                    Style::default()
                        .fg(pending_color)
                        .add_modifier(Modifier::BOLD),
                ),
            ]),
            Line::from(Span::styled(
                format!("Channels & threads: {}", app.stats.channels),
                Style::default().fg(theme::TEXT_MUTED),
            )),
        ])
        .block(theme::status_block(" Communities ", theme::BORDER_MUTED)),
        kpis[2],
    );

    let msg_24h: u64 = app.monitor.hourly_messages.iter().copied().sum();
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(vec![
                Span::styled(
                    format!("{} ", app.stats.messages),
                    Style::default()
                        .fg(theme::VIOLET)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw(format!("messages ({msg_24h} / 24h)")),
            ]),
            Line::from(format!(
                "Schema v{} · Settings v{}",
                app.stats.schema_version, app.stats.settings_version
            )),
            Line::from(Span::styled(
                format!("Expired sessions: {}", app.stats.expired_sessions),
                Style::default().fg(if app.stats.expired_sessions > 0 {
                    theme::WARN
                } else {
                    theme::TEXT_MUTED
                }),
            )),
        ])
        .block(theme::status_block(" Data & State ", theme::BORDER_MUTED)),
        kpis[3],
    );
}

fn render_left_column(frame: &mut Frame, area: Rect, app: &mut App) {
    let splits = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(6), Constraint::Length(6)])
        .split(area);

    render_action_center(frame, splits[0], app);
    render_runtime_summary(frame, splits[1], app);
}

fn render_action_center(frame: &mut Frame, area: Rect, app: &mut App) {
    let focused = app.overview_focus == OverviewFocus::Alerts;
    app.hit_map.overview_alerts_area = area;

    let alerts = app.overview_alerts();
    let title = if alerts.is_empty() {
        " Action Center ".to_string()
    } else {
        format!(" Action Center ({}) ", alerts.len())
    };
    let block = theme::panel_block(title, focused);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.is_empty() {
        return;
    }

    if alerts.is_empty() {
        let ok_msg = Paragraph::new(vec![
            Line::from(""),
            Line::from(Span::styled(
                "All instance checks look healthy. No pending actions.",
                Style::default().fg(theme::OK),
            )),
        ])
        .wrap(Wrap { trim: true });
        frame.render_widget(ok_msg, inner);
        return;
    }

    let selected_idx = app.overview_alert_idx.min(alerts.len() - 1);
    let max_rows = inner.height as usize;
    let scroll_start = selected_idx.saturating_sub(max_rows.saturating_sub(1));

    for (row_offset, (idx, alert)) in alerts
        .iter()
        .enumerate()
        .skip(scroll_start)
        .take(max_rows)
        .enumerate()
    {
        let y = inner.y + row_offset as u16;
        let row_rect = Rect::new(inner.x, y, inner.width, 1);
        app.hit_map.overview_alert_rows.push((row_rect, idx));

        let is_selected = idx == selected_idx;
        let (badge, badge_color) = match alert.severity {
            AlertSeverity::Critical => ("[CRIT] ", theme::DANGER),
            AlertSeverity::Warning => ("[WARN] ", theme::WARN),
            AlertSeverity::Info => ("[INFO] ", theme::ACCENT),
        };

        let mut spans = vec![
            Span::styled(
                if is_selected { "▸ " } else { "  " },
                Style::default().fg(if is_selected && focused {
                    theme::ACCENT
                } else {
                    theme::TEXT_DIM
                }),
            ),
            Span::styled(
                badge,
                Style::default()
                    .fg(badge_color)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(alert.message.clone()),
        ];
        if let Some(hint) = alert.action_hint {
            spans.push(Span::styled(
                format!("  [{hint}]"),
                Style::default()
                    .fg(theme::ACCENT_SOFT)
                    .add_modifier(Modifier::BOLD),
            ));
        }

        let mut p = Paragraph::new(Line::from(spans));
        if is_selected {
            p = p.style(theme::table_highlight_style(focused));
        }
        frame.render_widget(p, row_rect);
    }

    if alerts.len() > max_rows {
        theme::render_scrollbar(frame, area, alerts.len(), selected_idx);
    }
}

fn render_runtime_summary(frame: &mut Frame, area: Rect, app: &App) {
    let emoji_text = if admin::emoji_assets_ready() {
        Span::styled("Ready", Style::default().fg(theme::OK))
    } else {
        Span::styled(
            "Pending sync on server boot",
            Style::default().fg(theme::WARN),
        )
    };
    let cors_text = if app.config.cors_allowed_origins.is_empty()
        || app.config.cors_allowed_origins.iter().any(|o| o == "*")
    {
        "* (wildcard)".to_string()
    } else {
        format!("{} origin(s)", app.config.cors_allowed_origins.len())
    };

    let lines = vec![
        theme::kv_line(
            "Public HTTP",
            16,
            Span::raw(app.config.public_http_url.clone()),
        ),
        theme::kv_line(
            "Public Gateway",
            16,
            Span::raw(app.config.public_ws_url.clone()),
        ),
        Line::from(vec![
            Span::styled(
                format!("{:<16}", "CORS Policy"),
                Style::default().fg(theme::TEXT_MUTED),
            ),
            Span::raw(cors_text),
            Span::styled("  │  Twemoji: ", Style::default().fg(theme::TEXT_MUTED)),
            emoji_text,
        ]),
        Line::from(vec![
            Span::styled(
                format!("{:<16}", "Authentication"),
                Style::default().fg(theme::TEXT_MUTED),
            ),
            Span::raw(format!(
                "{} / {} tags / {} registration",
                app.settings.auth.login_mode.as_str(),
                app.settings.auth.tag_style.as_str(),
                app.settings.auth.registration_mode.as_str(),
            )),
            Span::styled("  │  Media: ", Style::default().fg(theme::TEXT_MUTED)),
            Span::styled(
                {
                    let used = app
                        .monitor
                        .live
                        .as_ref()
                        .map(|m| m.media_used_bytes)
                        .or_else(|| app.storage_report.as_ref().map(|r| r.total_bytes));
                    let mode = if app.settings.media.uploads_enabled {
                        "on"
                    } else {
                        "off"
                    };
                    match (used, app.settings.media.max_storage_bytes()) {
                        (Some(u), Some(q)) => format!(
                            "{mode} · {}/{}",
                            admin::system::format_bytes(u),
                            admin::system::format_bytes(q)
                        ),
                        (Some(u), None) => format!("{mode} · {}", admin::system::format_bytes(u)),
                        (None, Some(q)) => {
                            format!("{mode} · cap {}", admin::system::format_bytes(q))
                        }
                        (None, None) => {
                            if app.settings.media.uploads_enabled {
                                "uploads on".to_string()
                            } else {
                                "minimalist (off)".to_string()
                            }
                        }
                    }
                },
                Style::default().fg(if app.settings.media.uploads_enabled {
                    theme::OK
                } else {
                    theme::WARN
                }),
            ),
        ]),
    ];

    let widget = Paragraph::new(lines).block(theme::status_block(
        " Instance Summary ",
        theme::BORDER_MUTED,
    ));
    frame.render_widget(widget, area);
}

fn render_recent_activity(frame: &mut Frame, area: Rect, app: &mut App) {
    let focused = app.overview_focus == OverviewFocus::Recent;
    app.hit_map.overview_recent_area = area;

    let block = theme::panel_block(" Recent Activity ", focused);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.is_empty() {
        return;
    }

    let user_count = app.stats.recent_users.len();
    let total_entries = user_count + app.stats.recent_guilds.len();
    let selected_idx = if total_entries == 0 {
        0
    } else {
        app.overview_recent_idx.min(total_entries - 1)
    };

    let mut y = inner.y;
    let bottom = inner.bottom();

    if y < bottom {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "Newest Users",
                Style::default()
                    .fg(theme::ACCENT_SOFT)
                    .add_modifier(Modifier::BOLD),
            ))),
            Rect::new(inner.x, y, inner.width, 1),
        );
        y += 1;
    }

    if app.stats.recent_users.is_empty() {
        if y < bottom {
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    "  (no users yet)",
                    Style::default().fg(theme::TEXT_DIM),
                ))),
                Rect::new(inner.x, y, inner.width, 1),
            );
            y += 1;
        }
    } else {
        for (i, u) in app.stats.recent_users.iter().enumerate() {
            if y >= bottom {
                break;
            }
            let row_rect = Rect::new(inner.x, y, inner.width, 1);
            app.hit_map.overview_recent_rows.push((row_rect, i));
            let is_sel = total_entries > 0 && i == selected_idx;

            let (tag, tag_color) = if u.bot {
                (" [BOT]", theme::VIOLET)
            } else if u.is_staff() {
                (" [STAFF]", theme::WARN)
            } else {
                ("", Color::Reset)
            };

            let mut spans = vec![
                Span::styled(
                    if is_sel { "▸ " } else { "  " },
                    Style::default().fg(if is_sel && focused {
                        theme::ACCENT
                    } else {
                        theme::TEXT_DIM
                    }),
                ),
                Span::raw(u.username.clone()),
            ];
            if !tag.is_empty() {
                spans.push(Span::styled(
                    tag,
                    Style::default().fg(tag_color).add_modifier(Modifier::BOLD),
                ));
            }
            spans.push(Span::styled(
                format!("  {}", theme::short_iso(u.created_at)),
                Style::default().fg(theme::TEXT_MUTED),
            ));

            let mut p = Paragraph::new(Line::from(spans));
            if is_sel {
                p = p.style(theme::table_highlight_style(focused));
            }
            frame.render_widget(p, row_rect);
            y += 1;
        }
    }

    if y < bottom {
        y += 1;
    }

    if y < bottom {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "Newest Communities",
                Style::default()
                    .fg(theme::ACCENT_SOFT)
                    .add_modifier(Modifier::BOLD),
            ))),
            Rect::new(inner.x, y, inner.width, 1),
        );
        y += 1;
    }

    if app.stats.recent_guilds.is_empty() {
        if y < bottom {
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    "  (no communities yet)",
                    Style::default().fg(theme::TEXT_DIM),
                ))),
                Rect::new(inner.x, y, inner.width, 1),
            );
        }
    } else {
        for (i, g) in app.stats.recent_guilds.iter().enumerate() {
            if y >= bottom {
                break;
            }
            let flat_idx = user_count + i;
            let row_rect = Rect::new(inner.x, y, inner.width, 1);
            app.hit_map.overview_recent_rows.push((row_rect, flat_idx));
            let is_sel = total_entries > 0 && flat_idx == selected_idx;

            let mut spans = vec![
                Span::styled(
                    if is_sel { "▸ " } else { "  " },
                    Style::default().fg(if is_sel && focused {
                        theme::ACCENT
                    } else {
                        theme::TEXT_DIM
                    }),
                ),
                Span::raw(format!("{} ({} members)", g.name, g.member_count)),
            ];
            if g.discoverable {
                spans.push(Span::styled(
                    " [LISTED]",
                    Style::default().fg(theme::OK).add_modifier(Modifier::BOLD),
                ));
            }
            spans.push(Span::styled(
                format!("  {}", theme::short_iso(g.created_at)),
                Style::default().fg(theme::TEXT_MUTED),
            ));

            let mut p = Paragraph::new(Line::from(spans));
            if is_sel {
                p = p.style(theme::table_highlight_style(focused));
            }
            frame.render_widget(p, row_rect);
            y += 1;
        }
    }
}
