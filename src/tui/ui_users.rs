use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Cell, Paragraph, Row, Table, TableState, Wrap},
};

use crate::tui::app::{App, USERS_PAGE_SIZE, UserDetailTab, UsersFocus};
use crate::tui::ui_tabs::short_iso;

pub fn render_users(frame: &mut Frame, area: Rect, app: &App) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(46), Constraint::Percentage(54)])
        .split(area);

    render_users_list(frame, cols[0], app);
    render_user_detail(frame, cols[1], app);
}

fn render_users_list(frame: &mut Frame, area: Rect, app: &App) {
    let total_pages = app.users_total.max(1).div_ceil(u64::from(USERS_PAGE_SIZE));
    let start_num = if app.users.is_empty() {
        0
    } else {
        u64::from(app.users_page) * u64::from(USERS_PAGE_SIZE) + 1
    };
    let end_num = if app.users.is_empty() {
        0
    } else {
        start_num + app.users.len() as u64 - 1
    };

    let mut title = format!(
        " Users ({start_num}-{end_num} / {}) [{} │ {}] ",
        app.users_total,
        app.users_filter.label(),
        app.users_sort.label(),
    );
    if !app.users_search.is_empty() {
        title.push_str(&format!("[search: \"{}\"] ", app.users_search));
    }

    let rows: Vec<Row> = app
        .users
        .iter()
        .map(|u| {
            let (role_label, role_style) = if u.bot {
                ("BOT", Style::default().fg(Color::Magenta))
            } else if u.is_staff() {
                (
                    "STAFF",
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                )
            } else {
                ("USER", Style::default().fg(Color::Gray))
            };
            Row::new([
                Cell::from(format!("{}#{}", u.username, u.discriminator)),
                Cell::from(role_label).style(role_style),
                Cell::from(u.guild_count.to_string()),
                Cell::from(u.session_count.to_string()),
            ])
        })
        .collect();

    let border_style = if app.users_focus == UsersFocus::List {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    };

    let bottom_title = format!(
        " Page {}/{} (PgUp/PgDn) ",
        u64::from(app.users_page) + 1,
        total_pages
    );

    let table = Table::new(
        rows,
        [
            Constraint::Percentage(52),
            Constraint::Length(7),
            Constraint::Length(7),
            Constraint::Min(6),
        ],
    )
    .header(
        Row::new(["Username", "Role", "Guilds", "Sess."]).style(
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

    let mut state = TableState::default().with_selected(if app.users.is_empty() {
        None
    } else {
        Some(app.users_idx)
    });
    frame.render_stateful_widget(table, area, &mut state);
}

fn render_user_detail(frame: &mut Frame, area: Rect, app: &App) {
    let border_style = if app.users_focus == UsersFocus::Detail {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    };

    let Some(user) = app.users.get(app.users_idx) else {
        let empty = Paragraph::new("No users match the current filter.").block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(border_style)
                .title(" User Inspector "),
        );
        frame.render_widget(empty, area);
        return;
    };

    let snap = app.user_snapshot.as_ref().filter(|s| s.user_id == user.id);

    let outer = Block::default()
        .borders(Borders::ALL)
        .border_style(border_style)
        .title(format!(
            " {}#{} ({}) ",
            user.username, user.discriminator, user.id
        ));
    let inner = outer.inner(area);
    frame.render_widget(outer, area);

    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(2), Constraint::Min(4)])
        .split(inner);

    let sess_cnt = snap.map_or(user.session_count as usize, |s| s.sessions.len());
    let guild_cnt = snap.map_or(user.guild_count as usize, |s| s.guilds.len());

    let sub_spans: Vec<Span> = [
        (UserDetailTab::Profile, "Profile".to_string()),
        (UserDetailTab::Sessions, format!("Sessions ({sess_cnt})")),
        (UserDetailTab::Guilds, format!("Guilds ({guild_cnt})")),
    ]
    .into_iter()
    .enumerate()
    .flat_map(|(idx, (tab, label))| {
        let mut items = Vec::new();
        if idx > 0 {
            items.push(Span::styled("  │  ", Style::default().fg(Color::DarkGray)));
        }
        if app.user_detail_tab == tab {
            items.push(Span::styled(
                format!("[{label}]"),
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ));
        } else {
            items.push(Span::styled(label, Style::default().fg(Color::Gray)));
        }
        items
    })
    .collect();

    let mut tab_line = sub_spans;
    tab_line.push(Span::styled(
        "   ([ / ] switch)",
        Style::default().fg(Color::DarkGray),
    ));
    frame.render_widget(Paragraph::new(Line::from(tab_line)), layout[0]);

    match app.user_detail_tab {
        UserDetailTab::Profile => render_user_profile_subtab(frame, layout[1], user, snap),
        UserDetailTab::Sessions => render_user_sessions_subtab(frame, layout[1], app, snap),
        UserDetailTab::Guilds => render_user_guilds_subtab(frame, layout[1], app, snap),
    }
}

fn render_user_profile_subtab(
    frame: &mut Frame,
    area: Rect,
    user: &crate::services::admin::users::AdminUserItem,
    snap: Option<&crate::services::admin::users::UserSnapshot>,
) {
    let verif_span = if user.verified {
        Span::styled("verified", Style::default().fg(Color::Green))
    } else {
        Span::styled("unverified", Style::default().fg(Color::Yellow))
    };

    let mut lines = vec![
        Line::from(vec![
            Span::styled("Display  : ", Style::default().fg(Color::DarkGray)),
            Span::raw(user.global_name.as_deref().unwrap_or("(none)")),
        ]),
        Line::from(vec![
            Span::styled("Email    : ", Style::default().fg(Color::DarkGray)),
            Span::raw(user.email.as_deref().unwrap_or("(none)")),
            Span::raw("  ["),
            verif_span,
            Span::raw("]"),
        ]),
        Line::from(vec![
            Span::styled("Account  : ", Style::default().fg(Color::DarkGray)),
            Span::raw(if user.bot { "Bot" } else { "Human" }),
            Span::styled("  │  Created: ", Style::default().fg(Color::DarkGray)),
            Span::raw(short_iso(user.created_at)),
        ]),
        Line::from(vec![
            Span::styled("Flags    : ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                user.flag_summary(),
                Style::default().fg(if user.is_staff() {
                    Color::Yellow
                } else {
                    Color::White
                }),
            ),
        ]),
    ];

    match snap {
        Some(s) => {
            lines.push(Line::from(vec![
                Span::styled("Password : ", Style::default().fg(Color::DarkGray)),
                Span::raw(if s.has_password { "set" } else { "none" }),
                Span::styled("  │  Pronouns: ", Style::default().fg(Color::DarkGray)),
                Span::raw(s.pronouns.as_deref().unwrap_or("-")),
            ]));
            lines.push(Line::from(vec![
                Span::styled("Avatar   : ", Style::default().fg(Color::DarkGray)),
                Span::raw(s.avatar.as_deref().unwrap_or("(none)")),
                Span::styled("  │  Banner: ", Style::default().fg(Color::DarkGray)),
                Span::raw(s.banner.as_deref().unwrap_or("(none)")),
            ]));
            lines.push(Line::from(vec![
                Span::styled("Bio      : ", Style::default().fg(Color::DarkGray)),
                Span::raw(s.bio.as_deref().unwrap_or("(none)")),
            ]));
            let owned_count = s.guilds.iter().filter(|g| g.is_owner).count();
            if owned_count > 0 {
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(
                    format!(
                        "Note: Owns {owned_count} community(ies) — see Guilds sub-tab before deletion."
                    ),
                    Style::default().fg(Color::Yellow),
                )));
            }
        }
        None => {
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                "Loading profile details...",
                Style::default().fg(Color::DarkGray),
            )));
        }
    }

    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "Actions: [f] Flags  [p] Reset PW  [v] Toggle Verified  [m] Clear Profile  [o] Revoke All  [x] Delete",
        Style::default().fg(Color::DarkGray),
    )));

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), area);
}

fn render_user_sessions_subtab(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    snap: Option<&crate::services::admin::users::UserSnapshot>,
) {
    let Some(s) = snap else {
        frame.render_widget(
            Paragraph::new(Span::styled(
                "Loading sessions...",
                Style::default().fg(Color::DarkGray),
            )),
            area,
        );
        return;
    };
    if s.sessions.is_empty() {
        frame.render_widget(
            Paragraph::new(Span::styled(
                "No active sessions for this user.",
                Style::default().fg(Color::DarkGray),
            )),
            area,
        );
        return;
    }

    let rows: Vec<Row> = s
        .sessions
        .iter()
        .map(|sess| {
            let short_id: String = sess.id.chars().take(10).collect();
            let last_ts = sess.last_used_at.unwrap_or(sess.created_at);
            Row::new([
                Cell::from(short_id),
                Cell::from(sess.os.as_deref().unwrap_or("-").to_string()),
                Cell::from(sess.platform.as_deref().unwrap_or("-").to_string()),
                Cell::from(short_iso(last_ts)),
            ])
        })
        .collect();

    let table = Table::new(
        rows,
        [
            Constraint::Length(12),
            Constraint::Percentage(26),
            Constraint::Percentage(26),
            Constraint::Min(16),
        ],
    )
    .header(
        Row::new(["Session", "OS", "Platform", "Last Active"]).style(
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

    let selected = (app.users_focus == UsersFocus::Detail)
        .then(|| app.user_detail_idx.min(s.sessions.len().saturating_sub(1)));
    let mut state = TableState::default().with_selected(selected);
    frame.render_stateful_widget(table, area, &mut state);
}

fn render_user_guilds_subtab(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    snap: Option<&crate::services::admin::users::UserSnapshot>,
) {
    let Some(s) = snap else {
        frame.render_widget(
            Paragraph::new(Span::styled(
                "Loading communities...",
                Style::default().fg(Color::DarkGray),
            )),
            area,
        );
        return;
    };
    if s.guilds.is_empty() {
        frame.render_widget(
            Paragraph::new(Span::styled(
                "User is not a member of any community.",
                Style::default().fg(Color::DarkGray),
            )),
            area,
        );
        return;
    }

    let rows: Vec<Row> = s
        .guilds
        .iter()
        .map(|g| {
            let (role_lbl, role_style) = if g.is_owner {
                (
                    "OWNER",
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                )
            } else {
                ("Member", Style::default().fg(Color::Gray))
            };
            Row::new([
                Cell::from(g.guild_name.clone()),
                Cell::from(role_lbl).style(role_style),
                Cell::from(g.nick.as_deref().unwrap_or("-").to_string()),
                Cell::from(short_iso(g.joined_at)),
            ])
        })
        .collect();

    let table = Table::new(
        rows,
        [
            Constraint::Percentage(38),
            Constraint::Length(8),
            Constraint::Percentage(24),
            Constraint::Min(16),
        ],
    )
    .header(
        Row::new(["Community", "Role", "Nickname", "Joined"]).style(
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

    let selected = (app.users_focus == UsersFocus::Detail)
        .then(|| app.user_detail_idx.min(s.guilds.len().saturating_sub(1)));
    let mut state = TableState::default().with_selected(selected);
    frame.render_stateful_widget(table, area, &mut state);
}
