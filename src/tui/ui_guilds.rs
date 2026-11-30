use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Cell, Paragraph, Row, Table, TableState, Wrap},
};

use crate::services::admin::guild_detail::GuildSnapshot;
use crate::services::admin::guilds::AdminGuildItem;
use crate::tui::app::{App, GUILDS_PAGE_SIZE, GuildDetailTab, GuildsFocus};
use crate::tui::ui_tabs::short_iso;

pub fn render_guilds(frame: &mut Frame, area: Rect, app: &App) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(42), Constraint::Percentage(58)])
        .split(area);

    render_guilds_list(frame, cols[0], app);
    render_guild_detail(frame, cols[1], app);
}

fn render_guilds_list(frame: &mut Frame, area: Rect, app: &App) {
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

    let mut title = format!(
        " Guilds ({start_num}-{end_num} / {}) [{} │ {}] ",
        app.guilds_total,
        app.guilds_filter.label(),
        app.guilds_sort.label(),
    );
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

    let border_style = if app.guilds_focus == GuildsFocus::List {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    };

    let bottom_title = format!(
        " Page {}/{} (PgUp/PgDn) ",
        u64::from(app.guilds_page) + 1,
        total_pages
    );

    let table = Table::new(
        rows,
        [
            Constraint::Percentage(42),
            Constraint::Percentage(26),
            Constraint::Length(7),
            Constraint::Min(9),
        ],
    )
    .header(
        Row::new(["Name", "Owner", "Mbrs", "Discovery"]).style(
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ),
    )
    .block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(border_style)
            .title(title)
            .title_bottom(bottom_title),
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
    frame.render_stateful_widget(table, area, &mut state);
}

fn render_guild_detail(frame: &mut Frame, area: Rect, app: &App) {
    let border_style = if app.guilds_focus == GuildsFocus::Detail {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    };

    let Some(guild) = app.guilds.get(app.guilds_idx) else {
        let empty = Paragraph::new("No communities match the current filter.").block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(border_style)
                .title(" Community Inspector "),
        );
        frame.render_widget(empty, area);
        return;
    };

    let snap = app
        .guild_snapshot
        .as_ref()
        .filter(|s| s.guild_id == guild.id);

    let outer = Block::default()
        .borders(Borders::ALL)
        .border_style(border_style)
        .title(format!(" {} ({}) ", guild.name, guild.id));
    let inner = outer.inner(area);
    frame.render_widget(outer, area);

    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(2), Constraint::Min(4)])
        .split(inner);

    let disc_lbl = if guild.discovery_status.as_deref() == Some("pending") {
        "Disc(!)".to_string()
    } else {
        "Disc".to_string()
    };
    let tabs = [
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
    ];

    let mut sub_spans: Vec<Span> = Vec::new();
    for (idx, (tab, label)) in tabs.into_iter().enumerate() {
        if idx > 0 {
            sub_spans.push(Span::styled("│", Style::default().fg(Color::DarkGray)));
        }
        if app.guild_detail_tab == tab {
            sub_spans.push(Span::styled(
                format!("[{label}]"),
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ));
        } else {
            sub_spans.push(Span::styled(label, Style::default().fg(Color::Gray)));
        }
    }
    frame.render_widget(Paragraph::new(Line::from(sub_spans)), layout[0]);

    match app.guild_detail_tab {
        GuildDetailTab::Info => render_info_subtab(frame, layout[1], guild, snap),
        GuildDetailTab::Discovery => render_discovery_subtab(frame, layout[1], guild),
        GuildDetailTab::Channels => render_channels_subtab(frame, layout[1], app, snap),
        GuildDetailTab::Members => render_members_subtab(frame, layout[1], app, guild, snap),
        GuildDetailTab::Roles => render_roles_subtab(frame, layout[1], app, snap),
        GuildDetailTab::Invites => render_invites_subtab(frame, layout[1], app, snap),
        GuildDetailTab::Bans => render_bans_subtab(frame, layout[1], app, snap),
    }
}

fn render_info_subtab(
    frame: &mut Frame,
    area: Rect,
    g: &AdminGuildItem,
    snap: Option<&GuildSnapshot>,
) {
    let mut lines = vec![
        Line::from(vec![
            Span::styled("Owner   : ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                &g.owner_username,
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(" ({})", g.owner_id),
                Style::default().fg(Color::DarkGray),
            ),
        ]),
        Line::from(vec![
            Span::styled("Created : ", Style::default().fg(Color::DarkGray)),
            Span::raw(short_iso(g.created_at)),
            Span::styled("  │  Vanity: ", Style::default().fg(Color::DarkGray)),
            Span::raw(g.vanity_url_code.as_deref().unwrap_or("-")),
        ]),
        Line::from(vec![
            Span::styled("Verif   : ", Style::default().fg(Color::DarkGray)),
            Span::raw(g.verification_label()),
            Span::styled("  │  NSFW: ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                if g.nsfw { "yes" } else { "no" },
                Style::default().fg(if g.nsfw { Color::Red } else { Color::Green }),
            ),
            Span::styled("  │  Listed: ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                if g.discoverable { "yes" } else { "no" },
                Style::default().fg(if g.discoverable {
                    Color::Green
                } else {
                    Color::Gray
                }),
            ),
        ]),
    ];

    if let Some(s) = snap {
        lines.push(Line::from(vec![
            Span::styled("Filter  : ", Style::default().fg(Color::DarkGray)),
            Span::raw(s.explicit_filter_label()),
            Span::styled("  │  Notifs: ", Style::default().fg(Color::DarkGray)),
            Span::raw(s.notifications_label()),
            Span::styled("  │  AFK: ", Style::default().fg(Color::DarkGray)),
            Span::raw(format!(
                "{} ({}s)",
                s.afk_channel_name.as_deref().unwrap_or("-"),
                s.afk_timeout
            )),
        ]));
        lines.push(Line::from(vec![
            Span::styled("System  : ", Style::default().fg(Color::DarkGray)),
            Span::raw(
                s.system_channel_name
                    .as_deref()
                    .map(|n| format!("#{n}"))
                    .unwrap_or_else(|| "-".to_string()),
            ),
            Span::styled("  │  Rules: ", Style::default().fg(Color::DarkGray)),
            Span::raw(
                s.rules_channel_name
                    .as_deref()
                    .map(|n| format!("#{n}"))
                    .unwrap_or_else(|| "-".to_string()),
            ),
        ]));
    }

    if let Some(ref desc) = g.guild_description {
        lines.push(Line::from(vec![
            Span::styled("Desc    : ", Style::default().fg(Color::DarkGray)),
            Span::raw(desc.as_str()),
        ]));
    }

    lines.push(Line::from(""));
    let msg_text = snap
        .map(|s| s.message_count.to_string())
        .unwrap_or_else(|| "...".to_string());
    lines.push(Line::from(vec![
        Span::styled(
            "Counts  : ",
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(format!(
            "{} mbrs │ {} ch │ {} roles │ {} msgs │ {} inv │ {} bans",
            g.member_count, g.channel_count, g.role_count, msg_text, g.invite_count, g.ban_count
        )),
    ]));

    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "Actions: [n] Toggle NSFW  [a/d/u] Discovery  [x] Delete Guild  [[/]] Sub-tabs",
        Style::default().fg(Color::DarkGray),
    )));

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), area);
}

fn render_discovery_subtab(frame: &mut Frame, area: Rect, g: &AdminGuildItem) {
    let mut lines: Vec<Line> = Vec::new();
    match g.discovery_status.as_deref() {
        Some(status) => {
            let status_color = match status {
                "pending" => Color::Yellow,
                "approved" => Color::Green,
                _ => Color::Red,
            };
            lines.push(Line::from(vec![
                Span::styled("Status   : ", Style::default().fg(Color::DarkGray)),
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
                Span::styled("Category : ", Style::default().fg(Color::DarkGray)),
                Span::raw(g.discovery_category_name().unwrap_or("-")),
                Span::styled("  │  Lang: ", Style::default().fg(Color::DarkGray)),
                Span::raw(g.discovery_language.as_deref().unwrap_or("-")),
            ]));
            if let Some(ts) = g.discovery_applied_at {
                lines.push(Line::from(vec![
                    Span::styled("Applied  : ", Style::default().fg(Color::DarkGray)),
                    Span::raw(short_iso(ts)),
                ]));
            }
            if !g.discovery_tags.is_empty() {
                lines.push(Line::from(vec![
                    Span::styled("Tags     : ", Style::default().fg(Color::DarkGray)),
                    Span::styled(
                        g.discovery_tags.join(", "),
                        Style::default().fg(Color::Cyan),
                    ),
                ]));
            }
            if let Some(ref desc) = g.discovery_description {
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(
                    "Listing Description:",
                    Style::default().fg(Color::Yellow),
                )));
                lines.push(Line::from(desc.as_str()));
            }
            if let Some(ref reason) = g.discovery_review_reason {
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(
                    format!("Review reason: {reason}"),
                    Style::default().fg(Color::Yellow),
                )));
            }
            if let Some(ref reason) = g.discovery_removal_reason {
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(
                    format!("Removal reason: {reason}"),
                    Style::default().fg(Color::Red),
                )));
            }
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                "Actions: [a] Approve  [d] Reject  [u] Unlist (approved only)",
                Style::default().fg(Color::DarkGray),
            )));
        }
        None => {
            lines.push(Line::from(Span::styled(
                "This community has not applied for discovery.",
                Style::default().fg(Color::DarkGray),
            )));
        }
    }

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), area);
}

fn render_channels_subtab(frame: &mut Frame, area: Rect, app: &App, snap: Option<&GuildSnapshot>) {
    let Some(s) = snap else {
        frame.render_widget(Paragraph::new("Loading channels..."), area);
        return;
    };
    if s.channels.is_empty() {
        frame.render_widget(Paragraph::new("No channels in this community."), area);
        return;
    }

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
                    Style::default().fg(Color::Red)
                } else {
                    Style::default().fg(Color::DarkGray)
                }),
                Cell::from(slow),
                Cell::from(c.message_count.to_string()),
            ])
        })
        .collect();

    let table = Table::new(
        rows,
        [
            Constraint::Percentage(62),
            Constraint::Length(6),
            Constraint::Length(7),
            Constraint::Min(7),
        ],
    )
    .header(
        Row::new(["Channel ([x] Delete)", "NSFW", "Slow", "Msgs"]).style(
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ),
    )
    .row_highlight_style(
        Style::default()
            .bg(Color::Blue)
            .fg(Color::White)
            .add_modifier(Modifier::BOLD),
    );

    let selected = (app.guilds_focus == GuildsFocus::Detail)
        .then(|| app.guild_detail_idx.min(s.channels.len().saturating_sub(1)));
    let mut state = TableState::default().with_selected(selected);
    frame.render_stateful_widget(table, area, &mut state);
}

fn render_members_subtab(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    g: &AdminGuildItem,
    snap: Option<&GuildSnapshot>,
) {
    let Some(s) = snap else {
        frame.render_widget(Paragraph::new("Loading members..."), area);
        return;
    };
    if s.members.is_empty() {
        frame.render_widget(Paragraph::new("No members found."), area);
        return;
    }

    let rows: Vec<Row> = s
        .members
        .iter()
        .map(|m| {
            let (tag, style) = if m.user_id == g.owner_id {
                (
                    format!("{} [OWNER]", m.username),
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                )
            } else if m.bot {
                (
                    format!("{} [BOT]", m.username),
                    Style::default().fg(Color::Magenta),
                )
            } else {
                (m.username.clone(), Style::default())
            };
            Row::new([
                Cell::from(tag).style(style),
                Cell::from(m.nick.as_deref().unwrap_or("-").to_string()),
                Cell::from(m.role_count.to_string()),
                Cell::from(short_iso(m.joined_at)),
            ])
        })
        .collect();

    let table = Table::new(
        rows,
        [
            Constraint::Percentage(38),
            Constraint::Percentage(24),
            Constraint::Length(6),
            Constraint::Min(16),
        ],
    )
    .header(
        Row::new([
            "User ([Enter] Open [o] Owner [x] Kick [b] Ban)",
            "Nick",
            "Roles",
            "Joined",
        ])
        .style(
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ),
    )
    .row_highlight_style(
        Style::default()
            .bg(Color::Blue)
            .fg(Color::White)
            .add_modifier(Modifier::BOLD),
    );

    let selected = (app.guilds_focus == GuildsFocus::Detail)
        .then(|| app.guild_detail_idx.min(s.members.len().saturating_sub(1)));
    let mut state = TableState::default().with_selected(selected);
    frame.render_stateful_widget(table, area, &mut state);
}

fn render_roles_subtab(frame: &mut Frame, area: Rect, app: &App, snap: Option<&GuildSnapshot>) {
    let Some(s) = snap else {
        frame.render_widget(Paragraph::new("Loading roles..."), area);
        return;
    };
    if s.roles.is_empty() {
        frame.render_widget(Paragraph::new("No roles found."), area);
        return;
    }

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
                Color::DarkGray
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
                    Style::default().fg(Color::Yellow)
                } else {
                    Style::default().fg(Color::Gray)
                }),
                Cell::from(r.member_count.to_string()),
            ])
        })
        .collect();

    let table = Table::new(
        rows,
        [
            Constraint::Percentage(46),
            Constraint::Length(6),
            Constraint::Percentage(26),
            Constraint::Min(6),
        ],
    )
    .header(
        Row::new(["Role", "Pos", "Flags", "Mbrs"]).style(
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ),
    )
    .row_highlight_style(
        Style::default()
            .bg(Color::Blue)
            .fg(Color::White)
            .add_modifier(Modifier::BOLD),
    );

    let selected = (app.guilds_focus == GuildsFocus::Detail)
        .then(|| app.guild_detail_idx.min(s.roles.len().saturating_sub(1)));
    let mut state = TableState::default().with_selected(selected);
    frame.render_stateful_widget(table, area, &mut state);
}

fn render_invites_subtab(frame: &mut Frame, area: Rect, app: &App, snap: Option<&GuildSnapshot>) {
    let Some(s) = snap else {
        frame.render_widget(Paragraph::new("Loading invites..."), area);
        return;
    };
    if s.invites.is_empty() {
        frame.render_widget(Paragraph::new("No active invites."), area);
        return;
    }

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
                .map(short_iso)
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
        Row::new(["Code ([x] Revoke)", "Channel", "Inviter", "Uses", "Expires"]).style(
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ),
    )
    .row_highlight_style(
        Style::default()
            .bg(Color::Blue)
            .fg(Color::White)
            .add_modifier(Modifier::BOLD),
    );

    let selected = (app.guilds_focus == GuildsFocus::Detail)
        .then(|| app.guild_detail_idx.min(s.invites.len().saturating_sub(1)));
    let mut state = TableState::default().with_selected(selected);
    frame.render_stateful_widget(table, area, &mut state);
}

fn render_bans_subtab(frame: &mut Frame, area: Rect, app: &App, snap: Option<&GuildSnapshot>) {
    let Some(s) = snap else {
        frame.render_widget(Paragraph::new("Loading bans..."), area);
        return;
    };
    if s.bans.is_empty() {
        frame.render_widget(Paragraph::new("No banned users."), area);
        return;
    }

    let rows: Vec<Row> = s
        .bans
        .iter()
        .map(|b| {
            Row::new([
                Cell::from(b.username.clone()),
                Cell::from(b.reason.as_deref().unwrap_or("-").to_string()),
                Cell::from(short_iso(b.banned_at)),
            ])
        })
        .collect();

    let table = Table::new(
        rows,
        [
            Constraint::Percentage(28),
            Constraint::Percentage(46),
            Constraint::Min(16),
        ],
    )
    .header(
        Row::new(["User ([x] Unban)", "Reason", "Banned At"]).style(
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ),
    )
    .row_highlight_style(
        Style::default()
            .bg(Color::Blue)
            .fg(Color::White)
            .add_modifier(Modifier::BOLD),
    );

    let selected = (app.guilds_focus == GuildsFocus::Detail)
        .then(|| app.guild_detail_idx.min(s.bans.len().saturating_sub(1)));
    let mut state = TableState::default().with_selected(selected);
    frame.render_stateful_widget(table, area, &mut state);
}
