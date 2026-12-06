use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Padding, Paragraph, Wrap},
};

use crate::services::admin::guilds::AdminGuildItem;
use crate::tui::app::{
    ActiveTab, App, GuildDetailTab, GuildsFocus, SettingsFocus, SystemSection, UserDetailTab,
    UsersFocus,
};
use crate::tui::monitor::MonitorState;
use crate::tui::{
    theme, ui_guilds, ui_modals, ui_monitor, ui_overview, ui_settings, ui_system, ui_users,
};

const MIN_TERM_WIDTH: u16 = 68;
const MIN_TERM_HEIGHT: u16 = 18;

pub fn render(frame: &mut Frame, app: &mut App) {
    app.hit_map.clear();

    let area = frame.area();
    if area.width < MIN_TERM_WIDTH || area.height < MIN_TERM_HEIGHT {
        render_too_small(frame, area);
        return;
    }

    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(8),
            Constraint::Length(4),
        ])
        .split(area);

    render_header(frame, outer[0], app);

    match app.tab {
        ActiveTab::Overview => ui_overview::render_overview(frame, outer[1], app),
        ActiveTab::Monitor => ui_monitor::render_monitor(frame, outer[1], app),
        ActiveTab::Settings => ui_settings::render_settings(frame, outer[1], app),
        ActiveTab::Users => ui_users::render_users(frame, outer[1], app),
        ActiveTab::Guilds => ui_guilds::render_guilds(frame, outer[1], app),
        ActiveTab::System => ui_system::render_system(frame, outer[1], app),
    }

    render_footer(frame, outer[2], app);

    if let Some(ref modal) = app.modal {
        ui_modals::render_modal(frame, area, modal);
    }
}

fn render_too_small(frame: &mut Frame, area: Rect) {
    let popup = theme::bounded_centered_rect(36, 56, 90, 7, area);
    let msg = vec![
        Line::from(Span::styled(
            "Terminal too small",
            Style::default()
                .fg(theme::WARN)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(format!(
            "Current: {}x{}  │  Minimum: {MIN_TERM_WIDTH}x{MIN_TERM_HEIGHT}",
            area.width, area.height
        )),
        Line::from(Span::styled(
            "Resize window or press [q] to quit.",
            Style::default().fg(theme::TEXT_MUTED),
        )),
    ];
    let card = Paragraph::new(msg)
        .wrap(Wrap { trim: true })
        .block(theme::modal_block(" Rigel Admin ", theme::WARN));
    frame.render_widget(card, popup);
}

fn render_header(frame: &mut Frame, area: Rect, app: &mut App) {
    let (live_label, live_color) = if app.monitor.paused {
        ("PAUSED", theme::WARN)
    } else if app.monitor.server_online {
        ("ONLINE", theme::OK)
    } else {
        ("OFFLINE", theme::DANGER)
    };

    let db_ms = MonitorState::last_u64(&app.monitor.db_latency_us) as f64 / 1000.0;
    let (db_label, db_color) = if !app.monitor.db_online {
        ("DB ERROR".to_string(), theme::DANGER)
    } else if !app.monitor.db_latency_us.is_empty() {
        let color = if db_ms >= 25.0 {
            theme::DANGER
        } else if db_ms >= 5.0 {
            theme::WARN
        } else {
            theme::OK
        };
        (format!("DB {db_ms:.1}ms"), color)
    } else {
        ("DB OK".to_string(), theme::OK)
    };

    let left_title = Line::from(vec![
        Span::styled(
            format!(" Rigel Admin v{} ", env!("CARGO_PKG_VERSION")),
            Style::default()
                .fg(theme::ACCENT)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("· {} ", app.settings.branding.name),
            Style::default().fg(theme::TEXT_MUTED),
        ),
    ]);

    let mut right_spans = vec![
        Span::styled(
            format!(" {live_label} "),
            Style::default().fg(live_color).add_modifier(Modifier::BOLD),
        ),
        Span::styled("│", Style::default().fg(theme::BORDER_MUTED)),
        Span::styled(
            format!(" {db_label} "),
            Style::default().fg(db_color).add_modifier(Modifier::BOLD),
        ),
    ];
    if app.is_busy() {
        right_spans.push(Span::styled("│", Style::default().fg(theme::BORDER_MUTED)));
        right_spans.push(Span::styled(
            format!(" {} Sync ", app.spinner_char()),
            Style::default().fg(theme::ACCENT_SOFT),
        ));
    }
    let right_title = Line::from(right_spans).right_aligned();

    let header_block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme::BORDER_ACTIVE))
        .padding(Padding::horizontal(1))
        .title(left_title)
        .title_top(right_title);

    let inner = header_block.inner(area);
    frame.render_widget(header_block, area);

    if inner.is_empty() {
        return;
    }

    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut cur_x = inner.x;
    for (idx, tab) in ActiveTab::ALL.into_iter().enumerate() {
        if idx > 0 {
            spans.push(Span::styled(
                " │ ",
                Style::default().fg(theme::BORDER_MUTED),
            ));
            cur_x = cur_x.saturating_add(3);
        }

        let badge = if tab == ActiveTab::Guilds && app.stats.pending_discovery_apps > 0 {
            Some((
                format!(" ({})", app.stats.pending_discovery_apps),
                theme::WARN,
            ))
        } else if tab == ActiveTab::System
            && app
                .update_check
                .as_ref()
                .is_some_and(|c| c.update_available)
        {
            Some((" ↑".to_string(), theme::OK))
        } else {
            None
        };

        let is_selected = app.tab == tab;
        let text_w = theme::display_width(tab.label())
            + badge.as_ref().map_or(0, |(b, _)| theme::display_width(b));
        let pill_w = (text_w + 2) as u16;
        if cur_x < inner.right() {
            let hit_w = pill_w.min(inner.right() - cur_x);
            app.hit_map
                .tab_rects
                .push((Rect::new(cur_x, inner.y, hit_w, 1), tab));
        }
        cur_x = cur_x.saturating_add(pill_w);

        let base_style = if is_selected {
            Style::default()
                .bg(theme::SEL_ACTIVE_BG)
                .fg(Color::White)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme::TEXT_MUTED)
        };

        spans.push(Span::styled(format!(" {} ", tab.label()), base_style));
        if let Some((b_text, b_color)) = badge {
            let mut b_style = Style::default().fg(b_color).add_modifier(Modifier::BOLD);
            if is_selected {
                b_style = b_style.bg(theme::SEL_ACTIVE_BG);
            }
            spans.pop();
            spans.push(Span::styled(format!(" {}", tab.label()), base_style));
            spans.push(Span::styled(b_text, b_style));
            spans.push(Span::styled(" ", base_style));
        }
    }

    frame.render_widget(Paragraph::new(Line::from(spans)), inner);
}

fn append_guild_discovery_hints(
    hints: &mut Vec<(&'static str, &'static str)>,
    guild: Option<&AdminGuildItem>,
) {
    let Some(g) = guild else {
        return;
    };
    match g.discovery_status.as_deref() {
        Some("pending") => hints.extend_from_slice(&[("a", "Approve"), ("d", "Deny")]),
        Some("approved") => hints.push(("u", "Unlist")),
        Some("rejected" | "removed") => hints.push(("a", "Approve")),
        _ if g.discoverable => hints.push(("u", "Unlist")),
        _ => {}
    }
}

fn footer_hints(app: &App) -> Vec<(&'static str, &'static str)> {
    if app.is_inline_search_active() {
        return vec![
            ("Type", "Filter"),
            ("Enter", "Apply"),
            ("Ctrl+U", "Clear"),
            ("Esc", "Cancel"),
        ];
    }

    match app.tab {
        ActiveTab::Overview => vec![
            ("←/→", "Pane"),
            ("↑/↓", "Select"),
            ("Enter", "Act/Open"),
            ("p", "Pending Guilds"),
            ("u", "Users"),
            ("s", "Settings"),
            ("m", "Maintenance"),
            ("r", "Refresh"),
        ],
        ActiveTab::Monitor => vec![
            ("Space", "Pause/Resume"),
            ("r", "Refresh"),
            ("Tab", "Next Tab"),
            ("1-6", "Switch Tab"),
        ],
        ActiveTab::Settings => match app.settings_focus {
            SettingsFocus::Categories => vec![
                ("↑/↓", "Category"),
                ("→", "Settings"),
                ("Enter", "Open"),
                ("/", "Search"),
                ("r", "Refresh"),
            ],
            SettingsFocus::Items => vec![
                ("←", "Categories"),
                ("↑/↓", "Select"),
                ("Enter", "Edit"),
                ("d", "Reset Default"),
                ("/", "Search"),
                ("Esc", "Back"),
            ],
        },
        ActiveTab::Users => match app.users_focus {
            UsersFocus::List => vec![
                ("→", "Inspect"),
                ("/", "Search"),
                ("t", "Filter Type"),
                ("s", "Sort"),
                ("PgUp/Dn", "Page"),
                ("n", "New User"),
                ("x", "Delete"),
            ],
            UsersFocus::Detail => match app.user_detail_tab {
                UserDetailTab::Profile => {
                    let is_bot = app.users.get(app.users_idx).is_some_and(|u| u.bot);
                    let mut hints = vec![
                        ("←", "List"),
                        ("< >", "Sub-tab"),
                        ("f", "Flags"),
                        ("P", "Premium"),
                        ("p", if is_bot { "Bot Token" } else { "Password" }),
                    ];
                    if is_bot {
                        hints.push(("b", "Public"));
                    } else {
                        hints.push(("v", "Verify"));
                    }
                    hints.extend_from_slice(&[
                        ("c", "Clear Profile"),
                        ("o", "Logout All"),
                        ("x", "Delete"),
                    ]);
                    hints
                }
                UserDetailTab::Sessions => vec![
                    ("←", "List"),
                    ("< >", "Sub-tab"),
                    ("↑/↓", "Select"),
                    ("x", "Revoke Session"),
                    ("o", "Logout All"),
                ],
                UserDetailTab::Guilds => vec![
                    ("←", "List"),
                    ("< >", "Sub-tab"),
                    ("↑/↓", "Select"),
                    ("Enter", "Open Community"),
                ],
                UserDetailTab::Apps => vec![
                    ("←", "List"),
                    ("< >", "Sub-tab"),
                    ("↑/↓", "Select"),
                    ("Enter", "Open"),
                    ("b", "Public"),
                    ("x", "Delete App"),
                ],
            },
        },
        ActiveTab::Guilds => {
            let selected_guild = app.guilds.get(app.guilds_idx);
            match app.guilds_focus {
                GuildsFocus::List => {
                    let mut hints = vec![
                        ("→", "Inspect"),
                        ("/", "Search"),
                        ("t", "Filter Type"),
                        ("p", "Pending"),
                        ("s", "Sort"),
                    ];
                    append_guild_discovery_hints(&mut hints, selected_guild);
                    hints.extend_from_slice(&[("f", "Features"), ("n", "NSFW"), ("x", "Delete")]);
                    hints
                }
                GuildsFocus::Detail => match app.guild_detail_tab {
                    GuildDetailTab::Info => {
                        let mut hints = vec![
                            ("←", "List"),
                            ("< >", "Sub-tab"),
                            ("f", "Features"),
                            ("n", "Toggle NSFW"),
                        ];
                        append_guild_discovery_hints(&mut hints, selected_guild);
                        hints.push(("x", "Delete Guild"));
                        hints
                    }
                    GuildDetailTab::Discovery => vec![
                        ("←", "List"),
                        ("< >", "Sub-tab"),
                        ("a", "Approve"),
                        ("d", "Deny"),
                        ("u", "Unlist"),
                    ],
                    GuildDetailTab::Channels => vec![
                        ("←", "List"),
                        ("< >", "Sub-tab"),
                        ("↑/↓", "Select"),
                        ("x", "Delete Channel"),
                    ],
                    GuildDetailTab::Members => vec![
                        ("←", "List"),
                        ("< >", "Sub-tab"),
                        ("n", "Add"),
                        ("N", "Nick"),
                        ("R", "Roles"),
                        ("T", "Timeout"),
                        ("B", "Ban ID"),
                        ("o", "Owner"),
                        ("b", "Ban"),
                        ("x", "Kick"),
                    ],
                    GuildDetailTab::Roles => {
                        vec![("←", "List"), ("< >", "Sub-tab"), ("↑/↓", "Browse Roles")]
                    }
                    GuildDetailTab::Invites => vec![
                        ("←", "List"),
                        ("< >", "Sub-tab"),
                        ("↑/↓", "Select"),
                        ("n", "New Invite"),
                        ("x", "Revoke Invite"),
                    ],
                    GuildDetailTab::Bans => vec![
                        ("←", "List"),
                        ("< >", "Sub-tab"),
                        ("↑/↓", "Select"),
                        ("B", "Ban ID"),
                        ("x", "Unban User"),
                    ],
                    GuildDetailTab::AuditLogs => vec![
                        ("←", "List"),
                        ("< >", "Sub-tab"),
                        ("↑/↓", "Browse Audit Logs"),
                    ],
                },
            }
        }
        ActiveTab::System => match app.system_section {
            SystemSection::Updates => vec![
                ("←/→", "Pane"),
                ("< >", "Section"),
                ("c", "Check Releases"),
                ("p", "Pre-releases"),
                ("a", "Auto-Install"),
                ("u", "Install Update"),
                ("PgUp/Dn", "Scroll"),
            ],
            SystemSection::Database => vec![
                ("←/→", "Pane"),
                ("< >", "Table"),
                ("↑/↓", "Scroll"),
                ("s", "Purge Sessions"),
                ("i", "Purge Invites"),
                ("e", "Reset Emoji"),
            ],
            SystemSection::Storage => vec![
                ("←/→", "Pane"),
                ("< >", "Table"),
                ("t", "Guilds/Users"),
                ("p", "Purge Old"),
                ("w", "Clean Tmp"),
                ("x", "Purge Selected"),
                ("Enter", "Inspect"),
            ],
            SystemSection::Environment => vec![
                ("←/→", "Pane"),
                ("< >", "Section"),
                ("↑/↓", "Scroll"),
                ("r", "Refresh"),
            ],
            SystemSection::Service => vec![
                ("←/→", "Pane"),
                ("< >", "Section"),
                ("c", "Status"),
                ("i", "Install"),
                ("u", "Uninstall"),
                ("s", "Start"),
                ("t", "Stop"),
                ("x", "Restart"),
            ],
        },
    }
}

fn render_footer(frame: &mut Frame, area: Rect, app: &App) {
    let hints = footer_hints(app);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme::BORDER_MUTED))
        .padding(Padding::horizontal(1));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.is_empty() {
        return;
    }

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Length(1)])
        .split(inner);

    let (status_text, status_color) = match &app.status {
        Some(s) if s.is_error => (s.text.as_str(), theme::DANGER),
        Some(s) => (s.text.as_str(), theme::OK),
        None => ("Ready", theme::TEXT_MUTED),
    };
    let global_cue = " ? Help  │  q Quit";
    let cue_w = theme::display_width(global_cue) as u16;
    let status_budget = rows[0].width.saturating_sub(cue_w) as usize;
    let clipped_status: String = status_text.chars().take(status_budget).collect();

    let top_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(10), Constraint::Length(cue_w)])
        .split(rows[0]);

    frame.render_widget(
        Paragraph::new(Span::styled(
            clipped_status,
            Style::default().fg(status_color),
        )),
        top_cols[0],
    );
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                "?",
                Style::default()
                    .fg(theme::ACCENT)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" Help  │  ", Style::default().fg(theme::TEXT_DIM)),
            Span::styled(
                "q",
                Style::default()
                    .fg(theme::ACCENT)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" Quit", Style::default().fg(theme::TEXT_DIM)),
        ]))
        .right_aligned(),
        top_cols[1],
    );

    frame.render_widget(
        Paragraph::new(theme::build_keycap_line(&hints, rows[1].width)),
        rows[1],
    );
}
