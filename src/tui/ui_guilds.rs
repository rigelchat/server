use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Cell, Paragraph, Row, Table, Wrap},
};

use crate::constants::audit_log::AuditLogActionType;
use crate::services::admin::guild_detail::GuildSnapshot;
use crate::services::admin::guilds::AdminGuildItem;
use crate::tui::app::{App, GUILDS_PAGE_SIZE, GuildDetailTab, GuildsFocus, TableHitArea};
use crate::tui::theme;

pub fn render_guilds(frame: &mut Frame, area: Rect, app: &mut App) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(42), Constraint::Percentage(58)])
        .split(area);

    render_guilds_list(frame, cols[0], app);
    render_guild_detail(frame, cols[1], app);
}

fn render_guilds_list(frame: &mut Frame, area: Rect, app: &mut App) {
    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Min(6)])
        .split(area);

    app.hit_map.guilds_search_bar = layout[0];
    let shown_query = if app.guilds_search_active {
        &app.guilds_search_buf
    } else {
        &app.guilds_search
    };
    theme::render_inline_search(
        frame,
        layout[0],
        "Press / to search community name or exact ID",
        shown_query,
        app.guilds_search_active,
    );

    let list_area = layout[1];
    let total_pages = app
        .guilds_total
        .max(1)
        .div_ceil(u64::from(GUILDS_PAGE_SIZE));
    let start_num = if app.guilds.is_empty() {
        0
    } else {
        u64::from(app.guilds_page) * u64::from(GUILDS_PAGE_SIZE) + 1
    };
    let end_num = if app.guilds.is_empty() {
        0
    } else {
        start_num + app.guilds.len() as u64 - 1
    };

    let title = format!(
        " Guilds ({start_num}-{end_num} / {}) [{} · {}] ",
        app.guilds_total,
        app.guilds_filter.label(),
        app.guilds_sort.label(),
    );
    let bottom_title = format!(" Page {}/{} ", u64::from(app.guilds_page) + 1, total_pages);

    let focused = app.guilds_focus == GuildsFocus::List && !app.guilds_search_active;
    let block = theme::panel_block(title, focused).title_bottom(
        Line::from(Span::styled(
            bottom_title,
            Style::default().fg(theme::TEXT_DIM),
        ))
        .right_aligned(),
    );

    let inner = block.inner(list_area);
    let body = Rect::new(
        inner.x,
        inner.y.saturating_add(1),
        inner.width,
        inner.height.saturating_sub(1),
    );
    app.hit_map.guilds_list = TableHitArea {
        outer: list_area,
        body,
    };

    let rows: Vec<Row> = app
        .guilds
        .iter()
        .map(|g| {
            let (disc_text, disc_style) = match g.discovery_status.as_deref() {
                Some("pending") => (
                    "pending",
                    Style::default()
                        .fg(theme::WARN)
                        .add_modifier(Modifier::BOLD),
                ),
                Some("approved") => ("approved", Style::default().fg(theme::OK)),
                Some("rejected") => ("rejected", Style::default().fg(theme::DANGER)),
                Some("removed") => ("removed", Style::default().fg(theme::DANGER)),
                Some(other) => (other, Style::default()),
                None if g.discoverable => ("listed", Style::default().fg(theme::OK)),
                None => ("-", Style::default().fg(theme::TEXT_DIM)),
            };
            Row::new([
                Cell::from(g.name.clone()),
                Cell::from(g.owner_username.clone()),
                Cell::from(g.member_count.to_string()),
                Cell::from(disc_text).style(disc_style),
            ])
        })
        .collect();

    let selected = (!app.guilds.is_empty()).then_some(app.guilds_idx);
    app.guilds_list_state.select(selected);

    let table = Table::new(
        rows,
        [
            Constraint::Percentage(40),
            Constraint::Percentage(24),
            Constraint::Length(9),
            Constraint::Min(9),
        ],
    )
    .header(Row::new(["Name", "Owner", "Members", "Discovery"]).style(theme::table_header_style()))
    .block(block)
    .highlight_symbol(theme::HIGHLIGHT_SYMBOL)
    .row_highlight_style(theme::table_highlight_style(focused));

    frame.render_stateful_widget(table, list_area, &mut app.guilds_list_state);
    if app.guilds.len() > body.height as usize {
        theme::render_scrollbar(frame, list_area, app.guilds.len(), selected.unwrap_or(0));
    }
}

fn render_guild_detail(frame: &mut Frame, area: Rect, app: &mut App) {
    let focused = app.guilds_focus == GuildsFocus::Detail;
    app.hit_map.guilds_detail_area = area;

    let Some(guild) = app.guilds.get(app.guilds_idx).cloned() else {
        let empty = Paragraph::new(Span::styled(
            "No communities match the current filter.",
            Style::default().fg(theme::TEXT_MUTED),
        ))
        .block(theme::panel_block(" Community Inspector ", focused));
        frame.render_widget(empty, area);
        return;
    };

    let snap = app
        .guild_snapshot
        .as_ref()
        .filter(|s| s.guild_id == guild.id)
        .cloned();

    let outer = theme::panel_block(format!(" {} ({}) ", guild.name, guild.id), focused);
    let inner = outer.inner(area);
    frame.render_widget(outer, area);
    if inner.is_empty() {
        return;
    }

    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(2), Constraint::Min(4)])
        .split(inner);

    let compact_tabs = layout[0].width < 68;
    let disc_lbl = if guild.discovery_status.as_deref() == Some("pending") {
        if compact_tabs {
            "Disc(!)".to_string()
        } else {
            "Discovery(!)".to_string()
        }
    } else if compact_tabs {
        "Disc".to_string()
    } else {
        "Discovery".to_string()
    };

    let audit_cnt = snap.as_ref().map_or(0, |s| s.audit_logs.len());
    let tabs = if compact_tabs {
        [
            (GuildDetailTab::Info, "Info".to_string()),
            (GuildDetailTab::Discovery, disc_lbl),
            (
                GuildDetailTab::Channels,
                format!("Ch({})", guild.channel_count),
            ),
            (
                GuildDetailTab::Members,
                format!("Mbr({})", guild.member_count),
            ),
            (GuildDetailTab::Roles, format!("Role({})", guild.role_count)),
            (
                GuildDetailTab::Invites,
                format!("Inv({})", guild.invite_count),
            ),
            (GuildDetailTab::Bans, format!("Ban({})", guild.ban_count)),
            (GuildDetailTab::AuditLogs, format!("Log({audit_cnt})")),
        ]
    } else {
        [
            (GuildDetailTab::Info, "Info".to_string()),
            (GuildDetailTab::Discovery, disc_lbl),
            (
                GuildDetailTab::Channels,
                format!("Channels ({})", guild.channel_count),
            ),
            (
                GuildDetailTab::Members,
                format!("Members ({})", guild.member_count),
            ),
            (
                GuildDetailTab::Roles,
                format!("Roles ({})", guild.role_count),
            ),
            (
                GuildDetailTab::Invites,
                format!("Invites ({})", guild.invite_count),
            ),
            (GuildDetailTab::Bans, format!("Bans ({})", guild.ban_count)),
            (GuildDetailTab::AuditLogs, format!("Audit ({audit_cnt})")),
        ]
    };

    let mut sub_spans: Vec<Span<'static>> = Vec::new();
    let mut cur_x = layout[0].x;
    for (idx, (tab, label)) in tabs.into_iter().enumerate() {
        if idx > 0 {
            let sep = if compact_tabs { "│" } else { " │ " };
            sub_spans.push(Span::styled(sep, Style::default().fg(theme::BORDER_MUTED)));
            cur_x = cur_x.saturating_add(theme::display_width(sep) as u16);
        }
        let is_active = app.guild_detail_tab == tab;
        let text = if compact_tabs {
            label
        } else {
            format!(" {label} ")
        };
        let pill_w = theme::display_width(&text) as u16;
        if cur_x < layout[0].right() {
            app.hit_map.guilds_subtabs.push((
                Rect::new(cur_x, layout[0].y, pill_w.min(layout[0].right() - cur_x), 1),
                tab,
            ));
        }
        cur_x = cur_x.saturating_add(pill_w);
        let style = if is_active {
            Style::default()
                .bg(theme::SEL_ACTIVE_BG)
                .fg(Color::White)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme::TEXT_MUTED)
        };
        sub_spans.push(Span::styled(text, style));
    }
    frame.render_widget(Paragraph::new(Line::from(sub_spans)), layout[0]);

    let premium_everyone = app.settings.community.premium_everyone;
    match app.guild_detail_tab {
        GuildDetailTab::Info => {
            app.hit_map.guilds_detail_rows = TableHitArea::default();
            render_info_subtab(frame, layout[1], &guild, snap.as_ref(), premium_everyone);
        }
        GuildDetailTab::Discovery => {
            app.hit_map.guilds_detail_rows = TableHitArea::default();
            render_discovery_subtab(frame, layout[1], &guild);
        }
        GuildDetailTab::Channels => {
            render_channels_subtab(frame, layout[1], app, snap.as_ref());
        }
        GuildDetailTab::Members => {
            render_members_subtab(frame, layout[1], app, &guild, snap.as_ref());
        }
        GuildDetailTab::Roles => render_roles_subtab(frame, layout[1], app, snap.as_ref()),
        GuildDetailTab::Invites => render_invites_subtab(frame, layout[1], app, snap.as_ref()),
        GuildDetailTab::Bans => render_bans_subtab(frame, layout[1], app, snap.as_ref()),
        GuildDetailTab::AuditLogs => render_audit_logs_subtab(frame, layout[1], app, snap.as_ref()),
    }
}

fn render_info_subtab(
    frame: &mut Frame,
    area: Rect,
    g: &AdminGuildItem,
    snap: Option<&GuildSnapshot>,
    premium_everyone: bool,
) {
    let kw = 16usize;
    let mut lines = vec![
        Line::from(vec![
            Span::styled(
                format!("{:<kw$}", "Owner"),
                Style::default().fg(theme::TEXT_MUTED),
            ),
            Span::styled(
                &g.owner_username,
                Style::default()
                    .fg(theme::WARN)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(" ({})", g.owner_id),
                Style::default().fg(theme::TEXT_DIM),
            ),
        ]),
        theme::kv_line("Created", kw, Span::raw(theme::short_iso(g.created_at))),
        theme::kv_line(
            "Vanity URL",
            kw,
            Span::raw(g.vanity_url_code.as_deref().unwrap_or("-")),
        ),
        theme::kv_line("Verification", kw, Span::raw(g.verification_label())),
        Line::from(vec![
            Span::styled(
                format!("{:<kw$}", "Visibility"),
                Style::default().fg(theme::TEXT_MUTED),
            ),
            Span::raw("NSFW: "),
            Span::styled(
                if g.nsfw { "yes" } else { "no" },
                Style::default().fg(if g.nsfw { theme::DANGER } else { theme::OK }),
            ),
            Span::raw("  ·  Listed: "),
            Span::styled(
                if g.discoverable { "yes" } else { "no" },
                Style::default().fg(if g.discoverable {
                    theme::OK
                } else {
                    theme::TEXT_MUTED
                }),
            ),
        ]),
        theme::kv_line(
            "Perks",
            kw,
            Span::styled(
                g.feature_summary(premium_everyone),
                Style::default().fg(if g.feature_flags != 0 || premium_everyone {
                    theme::ACCENT
                } else {
                    Color::Reset
                }),
            ),
        ),
    ];

    if let Some(s) = snap {
        lines.push(theme::kv_line(
            "Content Filter",
            kw,
            Span::raw(s.explicit_filter_label()),
        ));
        lines.push(theme::kv_line(
            "Notifications",
            kw,
            Span::raw(s.notifications_label()),
        ));
        lines.push(theme::kv_line(
            "System Channel",
            kw,
            Span::raw(
                s.system_channel_name
                    .as_deref()
                    .map(|n| format!("#{n}"))
                    .unwrap_or_else(|| "-".to_string()),
            ),
        ));
        lines.push(theme::kv_line(
            "Rules Channel",
            kw,
            Span::raw(
                s.rules_channel_name
                    .as_deref()
                    .map(|n| format!("#{n}"))
                    .unwrap_or_else(|| "-".to_string()),
            ),
        ));
        lines.push(theme::kv_line(
            "AFK Channel",
            kw,
            Span::raw(format!(
                "{} ({}s)",
                s.afk_channel_name.as_deref().unwrap_or("-"),
                s.afk_timeout
            )),
        ));
    }

    if let Some(ref desc) = g.guild_description {
        lines.push(theme::kv_line("Description", kw, Span::raw(desc.as_str())));
    }

    lines.push(Line::from(""));
    let msg_text = snap
        .map(|s| s.message_count.to_string())
        .unwrap_or_else(|| "...".to_string());
    lines.push(Line::from(vec![
        Span::styled(
            format!("{:<kw$}", "Totals"),
            Style::default()
                .fg(theme::ACCENT_SOFT)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(format!(
            "{} members · {} channels · {} roles",
            g.member_count, g.channel_count, g.role_count
        )),
    ]));
    lines.push(Line::from(vec![
        Span::raw(" ".repeat(kw)),
        Span::raw(format!(
            "{msg_text} messages · {} invites · {} bans",
            g.invite_count, g.ban_count
        )),
    ]));

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), area);
}

fn render_discovery_subtab(frame: &mut Frame, area: Rect, g: &AdminGuildItem) {
    let mut lines: Vec<Line> = Vec::new();
    match g.discovery_status.as_deref() {
        Some(status) => {
            let status_color = match status {
                "pending" => theme::WARN,
                "approved" => theme::OK,
                _ => theme::DANGER,
            };
            lines.push(Line::from(vec![
                Span::styled(
                    format!("{:<10}", "Status"),
                    Style::default().fg(theme::TEXT_MUTED),
                ),
                Span::styled(
                    status,
                    Style::default()
                        .fg(status_color)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw(format!(
                    "  (listed: {})",
                    if g.discoverable { "yes" } else { "no" }
                )),
            ]));
            lines.push(Line::from(vec![
                Span::styled(
                    format!("{:<10}", "Category"),
                    Style::default().fg(theme::TEXT_MUTED),
                ),
                Span::raw(g.discovery_category_name().unwrap_or("-")),
                Span::styled("  │  Lang: ", Style::default().fg(theme::TEXT_MUTED)),
                Span::raw(g.discovery_language.as_deref().unwrap_or("-")),
            ]));
            if let Some(ts) = g.discovery_applied_at {
                lines.push(theme::kv_line(
                    "Applied",
                    10,
                    Span::raw(theme::short_iso(ts)),
                ));
            }
            if !g.discovery_tags.is_empty() {
                lines.push(theme::kv_line(
                    "Tags",
                    10,
                    Span::styled(
                        g.discovery_tags.join(", "),
                        Style::default().fg(theme::ACCENT),
                    ),
                ));
            }
            if let Some(ref desc) = g.discovery_description {
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(
                    "Listing Description",
                    Style::default()
                        .fg(theme::ACCENT_SOFT)
                        .add_modifier(Modifier::BOLD),
                )));
                lines.push(Line::from(desc.as_str()));
            }
            if let Some(ref reason) = g.discovery_review_reason {
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(
                    format!("Review reason: {reason}"),
                    Style::default().fg(theme::WARN),
                )));
            }
            if let Some(ref reason) = g.discovery_removal_reason {
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(
                    format!("Removal reason: {reason}"),
                    Style::default().fg(theme::DANGER),
                )));
            }
        }
        None => {
            lines.push(Line::from(Span::styled(
                "This community has not applied for discovery.",
                Style::default().fg(theme::TEXT_DIM),
            )));
        }
    }

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), area);
}

fn render_channels_subtab(
    frame: &mut Frame,
    area: Rect,
    app: &mut App,
    snap: Option<&GuildSnapshot>,
) {
    let Some(s) = snap else {
        app.hit_map.guilds_detail_rows = TableHitArea::default();
        frame.render_widget(
            Paragraph::new(Span::styled(
                "Loading channels...",
                Style::default().fg(theme::TEXT_DIM),
            )),
            area,
        );
        return;
    };
    if s.channels.is_empty() {
        app.hit_map.guilds_detail_rows = TableHitArea::default();
        frame.render_widget(
            Paragraph::new(Span::styled(
                "No channels in this community.",
                Style::default().fg(theme::TEXT_DIM),
            )),
            area,
        );
        return;
    }

    let focused = app.guilds_focus == GuildsFocus::Detail;
    let body = Rect::new(
        area.x,
        area.y.saturating_add(1),
        area.width,
        area.height.saturating_sub(1),
    );
    app.hit_map.guilds_detail_rows = TableHitArea { outer: area, body };

    let rows: Vec<Row> = s
        .channels
        .iter()
        .map(|c| {
            let indent = "  ".repeat(usize::from(c.depth));
            let label = format!("{indent}{} {}", c.prefix(), c.name);
            let nsfw = if c.nsfw { "NSFW" } else { "-" };
            let slow = if c.rate_limit_per_user > 0 {
                format!("{}s", c.rate_limit_per_user)
            } else {
                "-".to_string()
            };
            Row::new([
                Cell::from(label),
                Cell::from(nsfw).style(if c.nsfw {
                    Style::default().fg(theme::DANGER)
                } else {
                    Style::default().fg(theme::TEXT_DIM)
                }),
                Cell::from(slow),
                Cell::from(c.message_count.to_string()),
            ])
        })
        .collect();

    let selected = focused.then(|| app.guild_detail_idx.min(s.channels.len() - 1));
    app.guilds_detail_state.select(selected);

    let table = Table::new(
        rows,
        [
            Constraint::Percentage(56),
            Constraint::Length(6),
            Constraint::Length(9),
            Constraint::Min(9),
        ],
    )
    .header(
        Row::new(["Channel", "NSFW", "Slowmode", "Messages"]).style(theme::table_header_style()),
    )
    .highlight_symbol(theme::HIGHLIGHT_SYMBOL)
    .row_highlight_style(theme::table_highlight_style(focused));

    frame.render_stateful_widget(table, area, &mut app.guilds_detail_state);
}

fn render_members_subtab(
    frame: &mut Frame,
    area: Rect,
    app: &mut App,
    g: &AdminGuildItem,
    snap: Option<&GuildSnapshot>,
) {
    let Some(s) = snap else {
        app.hit_map.guilds_detail_rows = TableHitArea::default();
        frame.render_widget(
            Paragraph::new(Span::styled(
                "Loading members...",
                Style::default().fg(theme::TEXT_DIM),
            )),
            area,
        );
        return;
    };
    if s.members.is_empty() {
        app.hit_map.guilds_detail_rows = TableHitArea::default();
        frame.render_widget(
            Paragraph::new(Span::styled(
                "No members found.",
                Style::default().fg(theme::TEXT_DIM),
            )),
            area,
        );
        return;
    }

    let focused = app.guilds_focus == GuildsFocus::Detail;
    let body = Rect::new(
        area.x,
        area.y.saturating_add(1),
        area.width,
        area.height.saturating_sub(1),
    );
    app.hit_map.guilds_detail_rows = TableHitArea { outer: area, body };

    let now_ms = chrono::Utc::now().timestamp_millis().max(0) as u64;
    let rows: Vec<Row> = s
        .members
        .iter()
        .map(|m| {
            let mut spans = if m.user_id == g.owner_id {
                vec![Span::styled(
                    format!("{} [OWNER]", m.username),
                    Style::default()
                        .fg(theme::WARN)
                        .add_modifier(Modifier::BOLD),
                )]
            } else if m.bot {
                vec![Span::styled(
                    format!("{} [BOT]", m.username),
                    Style::default().fg(theme::VIOLET),
                )]
            } else {
                vec![Span::raw(m.username.clone())]
            };
            if m.is_timed_out(now_ms) {
                spans.push(Span::styled(
                    " [MUTED]",
                    Style::default()
                        .fg(theme::DANGER)
                        .add_modifier(Modifier::BOLD),
                ));
            }
            Row::new([
                Cell::from(Line::from(spans)),
                Cell::from(m.nick.as_deref().unwrap_or("-").to_string()),
                Cell::from(m.role_count.to_string()),
                Cell::from(theme::short_iso(m.joined_at)),
            ])
        })
        .collect();

    let selected = focused.then(|| app.guild_detail_idx.min(s.members.len() - 1));
    app.guilds_detail_state.select(selected);

    let table = Table::new(
        rows,
        [
            Constraint::Percentage(38),
            Constraint::Percentage(24),
            Constraint::Length(6),
            Constraint::Min(16),
        ],
    )
    .header(Row::new(["User", "Nickname", "Roles", "Joined"]).style(theme::table_header_style()))
    .highlight_symbol(theme::HIGHLIGHT_SYMBOL)
    .row_highlight_style(theme::table_highlight_style(focused));

    frame.render_stateful_widget(table, area, &mut app.guilds_detail_state);
}

fn render_roles_subtab(frame: &mut Frame, area: Rect, app: &mut App, snap: Option<&GuildSnapshot>) {
    let Some(s) = snap else {
        app.hit_map.guilds_detail_rows = TableHitArea::default();
        frame.render_widget(
            Paragraph::new(Span::styled(
                "Loading roles...",
                Style::default().fg(theme::TEXT_DIM),
            )),
            area,
        );
        return;
    };
    if s.roles.is_empty() {
        app.hit_map.guilds_detail_rows = TableHitArea::default();
        frame.render_widget(
            Paragraph::new(Span::styled(
                "No roles found.",
                Style::default().fg(theme::TEXT_DIM),
            )),
            area,
        );
        return;
    }

    let focused = app.guilds_focus == GuildsFocus::Detail;
    let body = Rect::new(
        area.x,
        area.y.saturating_add(1),
        area.width,
        area.height.saturating_sub(1),
    );
    app.hit_map.guilds_detail_rows = TableHitArea { outer: area, body };

    let rows: Vec<Row> = s
        .roles
        .iter()
        .map(|r| {
            let dot_color = if r.color > 0 {
                Color::Rgb(
                    ((r.color >> 16) & 0xFF) as u8,
                    ((r.color >> 8) & 0xFF) as u8,
                    (r.color & 0xFF) as u8,
                )
            } else {
                theme::TEXT_DIM
            };
            let mut flags = Vec::new();
            if r.is_admin() {
                flags.push("ADMIN");
            }
            if r.hoist {
                flags.push("Hoist");
            }
            let flags_str = if flags.is_empty() {
                "-".to_string()
            } else {
                flags.join(", ")
            };
            Row::new([
                Cell::from(Line::from(vec![
                    Span::styled("● ", Style::default().fg(dot_color)),
                    Span::raw(r.name.clone()),
                ])),
                Cell::from(r.position.to_string()),
                Cell::from(flags_str).style(if r.is_admin() {
                    Style::default().fg(theme::WARN)
                } else {
                    Style::default().fg(theme::TEXT_MUTED)
                }),
                Cell::from(r.member_count.to_string()),
            ])
        })
        .collect();

    let selected = focused.then(|| app.guild_detail_idx.min(s.roles.len() - 1));
    app.guilds_detail_state.select(selected);

    let table = Table::new(
        rows,
        [
            Constraint::Percentage(42),
            Constraint::Length(9),
            Constraint::Percentage(25),
            Constraint::Min(8),
        ],
    )
    .header(Row::new(["Role", "Position", "Flags", "Members"]).style(theme::table_header_style()))
    .highlight_symbol(theme::HIGHLIGHT_SYMBOL)
    .row_highlight_style(theme::table_highlight_style(focused));

    frame.render_stateful_widget(table, area, &mut app.guilds_detail_state);
}

fn render_invites_subtab(
    frame: &mut Frame,
    area: Rect,
    app: &mut App,
    snap: Option<&GuildSnapshot>,
) {
    let Some(s) = snap else {
        app.hit_map.guilds_detail_rows = TableHitArea::default();
        frame.render_widget(
            Paragraph::new(Span::styled(
                "Loading invites...",
                Style::default().fg(theme::TEXT_DIM),
            )),
            area,
        );
        return;
    };
    if s.invites.is_empty() {
        app.hit_map.guilds_detail_rows = TableHitArea::default();
        frame.render_widget(
            Paragraph::new(Span::styled(
                "No active invites.",
                Style::default().fg(theme::TEXT_DIM),
            )),
            area,
        );
        return;
    }

    let focused = app.guilds_focus == GuildsFocus::Detail;
    let body = Rect::new(
        area.x,
        area.y.saturating_add(1),
        area.width,
        area.height.saturating_sub(1),
    );
    app.hit_map.guilds_detail_rows = TableHitArea { outer: area, body };

    let rows: Vec<Row> = s
        .invites
        .iter()
        .map(|i| {
            let uses = if i.max_uses == 0 {
                format!("{}/∞", i.uses)
            } else {
                format!("{}/{}", i.uses, i.max_uses)
            };
            let exp = i
                .expires_at
                .map(theme::short_iso)
                .unwrap_or_else(|| "never".to_string());
            Row::new([
                Cell::from(i.code.clone()),
                Cell::from(format!("#{}", i.channel_name)),
                Cell::from(i.inviter_username.clone()),
                Cell::from(uses),
                Cell::from(exp),
            ])
        })
        .collect();

    let selected = focused.then(|| app.guild_detail_idx.min(s.invites.len() - 1));
    app.guilds_detail_state.select(selected);

    let table = Table::new(
        rows,
        [
            Constraint::Length(10),
            Constraint::Percentage(24),
            Constraint::Percentage(22),
            Constraint::Length(8),
            Constraint::Min(14),
        ],
    )
    .header(
        Row::new(["Code", "Channel", "Inviter", "Uses", "Expires"])
            .style(theme::table_header_style()),
    )
    .highlight_symbol(theme::HIGHLIGHT_SYMBOL)
    .row_highlight_style(theme::table_highlight_style(focused));

    frame.render_stateful_widget(table, area, &mut app.guilds_detail_state);
}

fn render_bans_subtab(frame: &mut Frame, area: Rect, app: &mut App, snap: Option<&GuildSnapshot>) {
    let Some(s) = snap else {
        app.hit_map.guilds_detail_rows = TableHitArea::default();
        frame.render_widget(
            Paragraph::new(Span::styled(
                "Loading bans...",
                Style::default().fg(theme::TEXT_DIM),
            )),
            area,
        );
        return;
    };
    if s.bans.is_empty() {
        app.hit_map.guilds_detail_rows = TableHitArea::default();
        frame.render_widget(
            Paragraph::new(Span::styled(
                "No banned users.",
                Style::default().fg(theme::TEXT_DIM),
            )),
            area,
        );
        return;
    }

    let focused = app.guilds_focus == GuildsFocus::Detail;
    let body = Rect::new(
        area.x,
        area.y.saturating_add(1),
        area.width,
        area.height.saturating_sub(1),
    );
    app.hit_map.guilds_detail_rows = TableHitArea { outer: area, body };

    let rows: Vec<Row> = s
        .bans
        .iter()
        .map(|b| {
            Row::new([
                Cell::from(b.username.clone()),
                Cell::from(b.reason.as_deref().unwrap_or("-").to_string()),
                Cell::from(theme::short_iso(b.banned_at)),
            ])
        })
        .collect();

    let selected = focused.then(|| app.guild_detail_idx.min(s.bans.len() - 1));
    app.guilds_detail_state.select(selected);

    let table = Table::new(
        rows,
        [
            Constraint::Percentage(28),
            Constraint::Percentage(46),
            Constraint::Min(16),
        ],
    )
    .header(Row::new(["User", "Reason", "Banned At"]).style(theme::table_header_style()))
    .highlight_symbol(theme::HIGHLIGHT_SYMBOL)
    .row_highlight_style(theme::table_highlight_style(focused));

    frame.render_stateful_widget(table, area, &mut app.guilds_detail_state);
}

fn render_audit_logs_subtab(
    frame: &mut Frame,
    area: Rect,
    app: &mut App,
    snap: Option<&GuildSnapshot>,
) {
    let Some(s) = snap else {
        app.hit_map.guilds_detail_rows = TableHitArea::default();
        frame.render_widget(
            Paragraph::new(Span::styled(
                "Loading audit logs...",
                Style::default().fg(theme::TEXT_DIM),
            )),
            area,
        );
        return;
    };
    if s.audit_logs.is_empty() {
        app.hit_map.guilds_detail_rows = TableHitArea::default();
        frame.render_widget(
            Paragraph::new(Span::styled(
                "No audit log entries recorded.",
                Style::default().fg(theme::TEXT_DIM),
            )),
            area,
        );
        return;
    }

    let focused = app.guilds_focus == GuildsFocus::Detail;
    let body = Rect::new(
        area.x,
        area.y.saturating_add(1),
        area.width,
        area.height.saturating_sub(1),
    );
    app.hit_map.guilds_detail_rows = TableHitArea { outer: area, body };

    let rows: Vec<Row> = s
        .audit_logs
        .iter()
        .map(|entry| {
            let action_color = match AuditLogActionType::try_from_u32(entry.action_type) {
                Some(
                    AuditLogActionType::MemberKick
                    | AuditLogActionType::MemberBanAdd
                    | AuditLogActionType::ChannelDelete
                    | AuditLogActionType::RoleDelete
                    | AuditLogActionType::InviteDelete
                    | AuditLogActionType::EmojiDelete
                    | AuditLogActionType::StickerDelete
                    | AuditLogActionType::MessageDelete
                    | AuditLogActionType::MessageBulkDelete
                    | AuditLogActionType::WebhookDelete
                    | AuditLogActionType::ThreadDelete,
                ) => theme::DANGER,
                Some(
                    AuditLogActionType::BotAdd
                    | AuditLogActionType::MemberBanRemove
                    | AuditLogActionType::ChannelCreate
                    | AuditLogActionType::RoleCreate
                    | AuditLogActionType::InviteCreate
                    | AuditLogActionType::EmojiCreate
                    | AuditLogActionType::StickerCreate
                    | AuditLogActionType::WebhookCreate
                    | AuditLogActionType::ThreadCreate,
                ) => theme::OK,
                Some(_) => theme::ACCENT_SOFT,
                None => theme::TEXT_MUTED,
            };

            let details = match (&entry.reason, &entry.changes_summary) {
                (Some(r), Some(c)) => format!("{r} ({c})"),
                (Some(r), None) => r.clone(),
                (None, Some(c)) => c.clone(),
                (None, None) => "-".to_string(),
            };

            Row::new([
                Cell::from(entry.action_label()).style(Style::default().fg(action_color)),
                Cell::from(entry.actor_username.clone()),
                Cell::from(entry.target_label.as_deref().unwrap_or("-").to_string()),
                Cell::from(details),
                Cell::from(theme::short_iso(entry.created_at)),
            ])
        })
        .collect();

    let selected = focused.then(|| app.guild_detail_idx.min(s.audit_logs.len() - 1));
    app.guilds_detail_state.select(selected);

    let table = Table::new(
        rows,
        [
            Constraint::Length(16),
            Constraint::Percentage(18),
            Constraint::Percentage(20),
            Constraint::Percentage(28),
            Constraint::Min(15),
        ],
    )
    .header(
        Row::new(["Action", "Actor", "Target", "Details", "When"])
            .style(theme::table_header_style()),
    )
    .highlight_symbol(theme::HIGHLIGHT_SYMBOL)
    .row_highlight_style(theme::table_highlight_style(focused));

    frame.render_stateful_widget(table, area, &mut app.guilds_detail_state);
    if s.audit_logs.len() > body.height as usize {
        theme::render_scrollbar(frame, area, s.audit_logs.len(), selected.unwrap_or(0));
    }
}
