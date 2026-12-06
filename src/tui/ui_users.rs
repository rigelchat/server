use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Cell, Paragraph, Row, Table, Wrap},
};

use crate::tui::app::{App, TableHitArea, USERS_PAGE_SIZE, UserDetailTab, UsersFocus};
use crate::tui::theme;

pub fn render_users(frame: &mut Frame, area: Rect, app: &mut App) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(45), Constraint::Percentage(55)])
        .split(area);

    render_users_list(frame, cols[0], app);
    render_user_detail(frame, cols[1], app);
}

fn render_users_list(frame: &mut Frame, area: Rect, app: &mut App) {
    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Min(6)])
        .split(area);

    app.hit_map.users_search_bar = layout[0];
    let shown_query = if app.users_search_active {
        &app.users_search_buf
    } else {
        &app.users_search
    };
    theme::render_inline_search(
        frame,
        layout[0],
        "Press / to search user, display name, email, or ID",
        shown_query,
        app.users_search_active,
    );

    let list_area = layout[1];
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

    let title = format!(
        " Users ({start_num}-{end_num} / {}) [{} · {}] ",
        app.users_total,
        app.users_filter.label(),
        app.users_sort.label(),
    );
    let bottom_title = format!(" Page {}/{} ", u64::from(app.users_page) + 1, total_pages);

    let focused = app.users_focus == UsersFocus::List && !app.users_search_active;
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
    app.hit_map.users_list = TableHitArea {
        outer: list_area,
        body,
    };

    let rows: Vec<Row> = app
        .users
        .iter()
        .map(|u| {
            let (role_label, role_style) = if u.bot {
                ("BOT", Style::default().fg(theme::VIOLET))
            } else if u.is_staff() {
                (
                    "STAFF",
                    Style::default()
                        .fg(theme::WARN)
                        .add_modifier(Modifier::BOLD),
                )
            } else if u.has_premium_override() {
                (
                    "PREM",
                    Style::default()
                        .fg(theme::ACCENT)
                        .add_modifier(Modifier::BOLD),
                )
            } else {
                ("USER", Style::default().fg(theme::TEXT_MUTED))
            };
            Row::new([
                Cell::from(format!("{}#{}", u.username, u.discriminator)),
                Cell::from(role_label).style(role_style),
                Cell::from(u.guild_count.to_string()),
                Cell::from(u.session_count.to_string()),
            ])
        })
        .collect();

    let selected = (!app.users.is_empty()).then_some(app.users_idx);
    app.users_list_state.select(selected);

    let table = Table::new(
        rows,
        [
            Constraint::Percentage(48),
            Constraint::Length(7),
            Constraint::Length(8),
            Constraint::Min(8),
        ],
    )
    .header(Row::new(["Username", "Role", "Guilds", "Sessions"]).style(theme::table_header_style()))
    .block(block)
    .highlight_symbol(theme::HIGHLIGHT_SYMBOL)
    .row_highlight_style(theme::table_highlight_style(focused));

    frame.render_stateful_widget(table, list_area, &mut app.users_list_state);
    if app.users.len() > body.height as usize {
        theme::render_scrollbar(frame, list_area, app.users.len(), selected.unwrap_or(0));
    }
}

fn render_user_detail(frame: &mut Frame, area: Rect, app: &mut App) {
    let focused = app.users_focus == UsersFocus::Detail;
    app.hit_map.users_detail_area = area;

    let Some(user) = app.users.get(app.users_idx).cloned() else {
        let empty = Paragraph::new(Span::styled(
            "No users match the current filter.",
            Style::default().fg(theme::TEXT_MUTED),
        ))
        .block(theme::panel_block(" User Inspector ", focused));
        frame.render_widget(empty, area);
        return;
    };

    let snap = app
        .user_snapshot
        .as_ref()
        .filter(|s| s.user_id == user.id)
        .cloned();
    let outer = theme::panel_block(
        format!(" {}#{} ({}) ", user.username, user.discriminator, user.id),
        focused,
    );
    let inner = outer.inner(area);
    frame.render_widget(outer, area);
    if inner.is_empty() {
        return;
    }

    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(2), Constraint::Min(4)])
        .split(inner);

    let sess_cnt = snap
        .as_ref()
        .map_or(user.session_count as usize, |s| s.sessions.len());
    let guild_cnt = snap
        .as_ref()
        .map_or(user.guild_count as usize, |s| s.guilds.len());

    let app_cnt = snap.as_ref().map_or(0, |s| {
        if !s.owned_applications.is_empty() {
            s.owned_applications.len()
        } else {
            usize::from(s.bot_application.is_some())
        }
    });

    let tabs = [
        (UserDetailTab::Profile, "Profile".to_string()),
        (UserDetailTab::Sessions, format!("Sessions ({sess_cnt})")),
        (UserDetailTab::Guilds, format!("Guilds ({guild_cnt})")),
        (UserDetailTab::Apps, format!("Apps ({app_cnt})")),
    ];

    let mut sub_spans: Vec<Span<'static>> = Vec::new();
    let mut cur_x = layout[0].x;
    for (idx, (tab, label)) in tabs.into_iter().enumerate() {
        if idx > 0 {
            sub_spans.push(Span::styled(
                "  │  ",
                Style::default().fg(theme::BORDER_MUTED),
            ));
            cur_x = cur_x.saturating_add(5);
        }
        let is_active = app.user_detail_tab == tab;
        let text = format!(" {label} ");
        let pill_w = theme::display_width(&text) as u16;
        if cur_x < layout[0].right() {
            app.hit_map.users_subtabs.push((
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
    match app.user_detail_tab {
        UserDetailTab::Profile => {
            app.hit_map.users_detail_rows = TableHitArea::default();
            render_user_profile_subtab(frame, layout[1], &user, snap.as_ref(), premium_everyone);
        }
        UserDetailTab::Sessions => {
            render_user_sessions_subtab(frame, layout[1], app, snap.as_ref())
        }
        UserDetailTab::Guilds => render_user_guilds_subtab(frame, layout[1], app, snap.as_ref()),
        UserDetailTab::Apps => render_user_apps_subtab(frame, layout[1], app, &user, snap.as_ref()),
    }
}

fn render_user_profile_subtab(
    frame: &mut Frame,
    area: Rect,
    user: &crate::services::admin::users::AdminUserItem,
    snap: Option<&crate::services::admin::users::UserSnapshot>,
    premium_everyone: bool,
) {
    let verif_span = if user.verified {
        Span::styled("verified", Style::default().fg(theme::OK))
    } else {
        Span::styled("unverified", Style::default().fg(theme::WARN))
    };

    let mut lines = vec![
        theme::kv_line(
            "Display",
            11,
            Span::raw(user.global_name.as_deref().unwrap_or("(none)").to_string()),
        ),
        Line::from(vec![
            Span::styled(
                format!("{:<11}", "Email"),
                Style::default().fg(theme::TEXT_MUTED),
            ),
            Span::raw(user.email.as_deref().unwrap_or("(none)").to_string()),
            Span::raw("  ["),
            verif_span,
            Span::raw("]"),
        ]),
        Line::from(vec![
            Span::styled(
                format!("{:<11}", "Account"),
                Style::default().fg(theme::TEXT_MUTED),
            ),
            Span::raw(if user.bot { "Bot" } else { "Human" }),
            Span::styled("  │  Created: ", Style::default().fg(theme::TEXT_MUTED)),
            Span::raw(theme::short_iso(user.created_at)),
        ]),
        theme::kv_line(
            "Flags",
            11,
            Span::styled(
                user.flag_summary(),
                Style::default().fg(if user.is_staff() {
                    theme::WARN
                } else {
                    Color::Reset
                }),
            ),
        ),
        theme::kv_line(
            "Premium",
            11,
            Span::styled(
                match user.premium_since {
                    Some(ts) => format!(
                        "{} · since {}",
                        user.premium_summary(premium_everyone),
                        theme::short_iso(ts)
                    ),
                    None => user.premium_summary(premium_everyone),
                },
                Style::default().fg(if user.has_premium_override() || premium_everyone {
                    theme::ACCENT
                } else {
                    Color::Reset
                }),
            ),
        ),
    ];

    match snap {
        Some(s) => {
            lines.push(Line::from(vec![
                Span::styled(
                    format!("{:<11}", "Password"),
                    Style::default().fg(theme::TEXT_MUTED),
                ),
                Span::raw(if s.has_password { "set" } else { "none" }),
                Span::styled("  │  Pronouns: ", Style::default().fg(theme::TEXT_MUTED)),
                Span::raw(s.pronouns.as_deref().unwrap_or("-").to_string()),
            ]));
            lines.push(Line::from(vec![
                Span::styled(
                    format!("{:<11}", "Avatar"),
                    Style::default().fg(theme::TEXT_MUTED),
                ),
                Span::raw(s.avatar.as_deref().unwrap_or("(none)").to_string()),
                Span::styled("  │  Banner: ", Style::default().fg(theme::TEXT_MUTED)),
                Span::raw(s.banner.as_deref().unwrap_or("(none)").to_string()),
            ]));
            lines.push(theme::kv_line(
                "Bio",
                11,
                Span::raw(s.bio.as_deref().unwrap_or("(none)").to_string()),
            ));
            let owned_count = s.guilds.iter().filter(|g| g.is_owner).count();
            if owned_count > 0 {
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(
                    format!(
                        "Note: Owns {owned_count} community(ies) — see Guilds sub-tab before deletion."
                    ),
                    Style::default().fg(theme::WARN),
                )));
            }
            if user.bot {
                if let Some(ref bot_app) = s.bot_application {
                    lines.push(Line::from(""));
                    lines.push(theme::kv_line(
                        "Application",
                        11,
                        Span::raw(format!(
                            "{} ({}) · owner: {} · public: {}",
                            bot_app.name,
                            bot_app.id,
                            bot_app.owner_username,
                            if bot_app.bot_public { "yes" } else { "no" }
                        )),
                    ));
                }
            } else if !s.owned_applications.is_empty() {
                lines.push(Line::from(""));
                lines.push(theme::kv_line(
                    "Apps",
                    11,
                    Span::raw(format!(
                        "{} application(s) — see Apps sub-tab.",
                        s.owned_applications.len()
                    )),
                ));
            }
        }
        None => {
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                "Loading profile details...",
                Style::default().fg(theme::TEXT_DIM),
            )));
        }
    }

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), area);
}

fn render_user_sessions_subtab(
    frame: &mut Frame,
    area: Rect,
    app: &mut App,
    snap: Option<&crate::services::admin::users::UserSnapshot>,
) {
    let Some(s) = snap else {
        app.hit_map.users_detail_rows = TableHitArea::default();
        frame.render_widget(
            Paragraph::new(Span::styled(
                "Loading sessions...",
                Style::default().fg(theme::TEXT_DIM),
            )),
            area,
        );
        return;
    };
    if s.sessions.is_empty() {
        app.hit_map.users_detail_rows = TableHitArea::default();
        frame.render_widget(
            Paragraph::new(Span::styled(
                "No active sessions for this user.",
                Style::default().fg(theme::TEXT_DIM),
            )),
            area,
        );
        return;
    }

    let focused = app.users_focus == UsersFocus::Detail;
    let body = Rect::new(
        area.x,
        area.y.saturating_add(1),
        area.width,
        area.height.saturating_sub(1),
    );
    app.hit_map.users_detail_rows = TableHitArea { outer: area, body };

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
                Cell::from(theme::short_iso(last_ts)),
            ])
        })
        .collect();

    let selected = focused.then(|| app.user_detail_idx.min(s.sessions.len() - 1));
    app.users_detail_state.select(selected);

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
        Row::new(["Session", "OS", "Platform", "Last Active"]).style(theme::table_header_style()),
    )
    .highlight_symbol(theme::HIGHLIGHT_SYMBOL)
    .row_highlight_style(theme::table_highlight_style(focused));

    frame.render_stateful_widget(table, area, &mut app.users_detail_state);
}

fn render_user_guilds_subtab(
    frame: &mut Frame,
    area: Rect,
    app: &mut App,
    snap: Option<&crate::services::admin::users::UserSnapshot>,
) {
    let Some(s) = snap else {
        app.hit_map.users_detail_rows = TableHitArea::default();
        frame.render_widget(
            Paragraph::new(Span::styled(
                "Loading communities...",
                Style::default().fg(theme::TEXT_DIM),
            )),
            area,
        );
        return;
    };
    if s.guilds.is_empty() {
        app.hit_map.users_detail_rows = TableHitArea::default();
        frame.render_widget(
            Paragraph::new(Span::styled(
                "User is not a member of any community.",
                Style::default().fg(theme::TEXT_DIM),
            )),
            area,
        );
        return;
    }

    let focused = app.users_focus == UsersFocus::Detail;
    let body = Rect::new(
        area.x,
        area.y.saturating_add(1),
        area.width,
        area.height.saturating_sub(1),
    );
    app.hit_map.users_detail_rows = TableHitArea { outer: area, body };

    let rows: Vec<Row> = s
        .guilds
        .iter()
        .map(|g| {
            let (role_lbl, role_style) = if g.is_owner {
                (
                    "OWNER",
                    Style::default()
                        .fg(theme::WARN)
                        .add_modifier(Modifier::BOLD),
                )
            } else {
                ("Member", Style::default().fg(theme::TEXT_MUTED))
            };
            Row::new([
                Cell::from(g.guild_name.clone()),
                Cell::from(role_lbl).style(role_style),
                Cell::from(g.nick.as_deref().unwrap_or("-").to_string()),
                Cell::from(theme::short_iso(g.joined_at)),
            ])
        })
        .collect();

    let selected = focused.then(|| app.user_detail_idx.min(s.guilds.len() - 1));
    app.users_detail_state.select(selected);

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
        Row::new(["Community", "Role", "Nickname", "Joined"]).style(theme::table_header_style()),
    )
    .highlight_symbol(theme::HIGHLIGHT_SYMBOL)
    .row_highlight_style(theme::table_highlight_style(focused));

    frame.render_stateful_widget(table, area, &mut app.users_detail_state);
}

fn render_user_apps_subtab(
    frame: &mut Frame,
    area: Rect,
    app: &mut App,
    user: &crate::services::admin::users::AdminUserItem,
    snap: Option<&crate::services::admin::users::UserSnapshot>,
) {
    let Some(s) = snap else {
        app.hit_map.users_detail_rows = TableHitArea::default();
        frame.render_widget(
            Paragraph::new(Span::styled(
                "Loading applications...",
                Style::default().fg(theme::TEXT_DIM),
            )),
            area,
        );
        return;
    };

    let apps: Vec<&crate::services::admin::users::AdminApplicationPreview> = if user.bot {
        s.bot_application.iter().collect()
    } else {
        s.owned_applications.iter().collect()
    };

    if apps.is_empty() {
        app.hit_map.users_detail_rows = TableHitArea::default();
        let empty_msg = if user.bot {
            "Standalone bot account (no linked OAuth2 application)."
        } else {
            "This user does not own any applications."
        };
        frame.render_widget(
            Paragraph::new(Span::styled(
                empty_msg,
                Style::default().fg(theme::TEXT_DIM),
            )),
            area,
        );
        return;
    }

    let focused = app.users_focus == UsersFocus::Detail;
    let body = Rect::new(
        area.x,
        area.y.saturating_add(1),
        area.width,
        area.height.saturating_sub(1),
    );
    app.hit_map.users_detail_rows = TableHitArea { outer: area, body };

    let rows: Vec<Row> = apps
        .iter()
        .map(|a| {
            let related = if user.bot {
                a.owner_username.clone()
            } else if let (Some(bname), Some(bdisc)) = (&a.bot_username, &a.bot_discriminator) {
                format!("{bname}#{bdisc}")
            } else {
                "(no bot)".to_string()
            };
            let public_cell = if a.bot_public {
                Cell::from("yes").style(Style::default().fg(theme::OK))
            } else {
                Cell::from("private").style(Style::default().fg(theme::WARN))
            };
            Row::new([
                Cell::from(a.name.clone()),
                Cell::from(related),
                public_cell,
                Cell::from(a.guild_count.to_string()),
                Cell::from(theme::short_iso(a.created_at)),
            ])
        })
        .collect();

    let selected = focused.then(|| app.user_detail_idx.min(apps.len() - 1));
    app.users_detail_state.select(selected);

    let related_col = if user.bot { "Owner" } else { "Bot Account" };
    let table = Table::new(
        rows,
        [
            Constraint::Percentage(28),
            Constraint::Percentage(28),
            Constraint::Length(9),
            Constraint::Length(8),
            Constraint::Min(15),
        ],
    )
    .header(
        Row::new(["Application", related_col, "Public", "Guilds", "Created"])
            .style(theme::table_header_style()),
    )
    .highlight_symbol(theme::HIGHLIGHT_SYMBOL)
    .row_highlight_style(theme::table_highlight_style(focused));

    frame.render_stateful_widget(table, area, &mut app.users_detail_state);
    if apps.len() > body.height as usize {
        theme::render_scrollbar(frame, area, apps.len(), selected.unwrap_or(0));
    }
}
