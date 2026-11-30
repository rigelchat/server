use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph, Tabs, Wrap},
};

use crate::tui::app::{ActiveTab, App};
use crate::tui::modals::{
    CreateUserModal, EnumSelectModal, FlagsModal, ModalState, TextInputModal, USER_FLAG_ITEMS,
};
use crate::tui::{ui_guilds, ui_system, ui_tabs, ui_users};

pub fn render(frame: &mut Frame, app: &App) {
    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(8),
            Constraint::Length(4),
        ])
        .split(frame.area());

    render_header(frame, outer[0], app);

    match app.tab {
        ActiveTab::Overview => ui_tabs::render_overview(frame, outer[1], app),
        ActiveTab::Monitor => ui_tabs::render_monitor(frame, outer[1], app),
        ActiveTab::Settings => ui_tabs::render_settings(frame, outer[1], app),
        ActiveTab::Users => ui_users::render_users(frame, outer[1], app),
        ActiveTab::Guilds => ui_guilds::render_guilds(frame, outer[1], app),
        ActiveTab::System => ui_system::render_system(frame, outer[1], app),
    }

    render_footer(frame, outer[2], app);

    if let Some(ref modal) = app.modal {
        match modal {
            ModalState::Input(input) => render_input_modal(frame, frame.area(), input),
            ModalState::Flags(flags) => render_flags_modal(frame, frame.area(), flags),
            ModalState::EnumSelect(select) => {
                render_enum_select_modal(frame, frame.area(), select);
            }
            ModalState::CreateUser(create) => render_create_user_modal(frame, frame.area(), create),
            ModalState::Confirm { title, message, .. } => {
                render_confirm_modal(frame, frame.area(), title, message);
            }
            ModalState::Notice { title, lines } => {
                render_notice_modal(frame, frame.area(), title, lines);
            }
            ModalState::Help => {
                render_help_modal(frame, frame.area());
            }
        }
    }
}

fn render_header(frame: &mut Frame, area: Rect, app: &App) {
    let titles: Vec<Line> = ActiveTab::ALL
        .iter()
        .map(|tab| {
            if *tab == ActiveTab::Guilds && app.stats.pending_discovery_apps > 0 {
                Line::from(vec![
                    Span::raw(tab.label()),
                    Span::styled(
                        format!(" ({})", app.stats.pending_discovery_apps),
                        Style::default()
                            .fg(Color::Yellow)
                            .add_modifier(Modifier::BOLD),
                    ),
                ])
            } else if *tab == ActiveTab::System
                && app
                    .update_check
                    .as_ref()
                    .is_some_and(|c| c.update_available)
            {
                Line::from(vec![
                    Span::raw(tab.label()),
                    Span::styled(
                        " (↑)",
                        Style::default()
                            .fg(Color::Green)
                            .add_modifier(Modifier::BOLD),
                    ),
                ])
            } else {
                Line::from(tab.label())
            }
        })
        .collect();

    let live_tag = if app.monitor.server_online {
        "Server: ONLINE"
    } else {
        "Server: OFFLINE"
    };
    let busy_tag = if app.is_busy() {
        format!(" │ {} Working...", app.spinner_char())
    } else {
        String::new()
    };
    let title = format!(
        " Rigel Admin v{} — {} ({live_tag} │ MySQL OK{busy_tag}) ",
        env!("CARGO_PKG_VERSION"),
        app.settings.branding.name,
    );

    let tabs = Tabs::new(titles)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(title)
                .border_style(Style::default().fg(Color::Cyan)),
        )
        .select(app.tab.index())
        .style(Style::default().fg(Color::Gray))
        .highlight_style(
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        )
        .divider(" │ ");

    frame.render_widget(tabs, area);
}

fn render_footer(frame: &mut Frame, area: Rect, app: &App) {
    let hints = match app.tab {
        ActiveTab::Overview => {
            "[1-6/Tab] Tabs  [p] Pending Guilds  [u] Users  [s] Settings  [r] Refresh  [?] Help  [q] Quit"
        }
        ActiveTab::Monitor => {
            "[1-6/Tab] Tabs  [Space] Pause/Resume  [r] Refresh  [?] Help  [q] Quit"
        }
        ActiveTab::Settings => {
            "[←/→] Pane  [↑/↓] Move  [/] Search  [Enter/Space] Edit  [d] Reset  [r] Refresh  [?] Help"
        }
        ActiveTab::Users => {
            "[←/→] Pane  [[/]] Sub-tab  [/] Search  [t] Filter  [s] Sort  [n] New  [f] Flags  [p] Reset PW  [x] Del/Revoke  [?] Help"
        }
        ActiveTab::Guilds => {
            "[←/→] Pane  [[/]] Sub-tab  [/] Search  [t/p] Filter  [s] Sort  [a/d/u] Disc  [n] NSFW  [o/b/x] Actions  [?] Help"
        }
        ActiveTab::System => {
            "[←/→] Pane  [[/]] Section  [c] Check  [p] Pre-rel  [u] Install  [m] Sessions  [i] Invites  [e] Emoji  [?] Help"
        }
    };

    let status_line = match &app.status {
        Some(status) => {
            let (prefix, color) = if status.is_error {
                ("✗ ", Color::Red)
            } else {
                ("✓ ", Color::Green)
            };
            Line::from(vec![
                Span::styled(
                    prefix,
                    Style::default().fg(color).add_modifier(Modifier::BOLD),
                ),
                Span::styled(&status.text, Style::default().fg(color)),
            ])
        }
        None => Line::from(Span::styled("Ready", Style::default().fg(Color::DarkGray))),
    };

    let hints_line = Line::from(Span::styled(hints, Style::default().fg(Color::DarkGray)));
    let footer =
        Paragraph::new(vec![status_line, hints_line]).block(Block::default().borders(Borders::ALL));
    frame.render_widget(footer, area);
}

fn render_input_modal(frame: &mut Frame, full_area: Rect, modal: &TextInputModal) {
    let est_w = ((u32::from(full_area.width) * 72 / 100) as u16)
        .saturating_sub(2)
        .max(24) as usize;
    let desc_rows = modal.description.chars().count().max(1).div_ceil(est_w) as u16;
    let err_rows = u16::from(modal.error.is_some()) * 2;
    let popup = centered_rect(72, (desc_rows + err_rows + 6).clamp(9, 16), full_area);
    frame.render_widget(Clear, popup);

    let mut hint = "Enter: Confirm  │  Esc: Cancel  │  Ctrl+U: Clear".to_string();
    if modal.nullable {
        hint.push_str(" (empty = clear)");
    }

    let input_w = (popup.width.saturating_sub(7) as usize).max(8);
    let chars: Vec<char> = modal.input.chars().collect();
    let start = if modal.cursor_char >= input_w {
        modal.cursor_char + 1 - input_w
    } else {
        0
    };
    let end = (start + input_w).min(chars.len());
    let local_cursor = modal.cursor_char.saturating_sub(start).min(end - start);
    let before_cursor: String = chars[start..start + local_cursor].iter().collect();
    let after_cursor: String = chars[start + local_cursor..end].iter().collect();
    let left_marker = if start > 0 { "‹ " } else { "> " };
    let right_marker = if end < chars.len() { " ›" } else { "" };

    let mut lines = vec![
        Line::from(Span::styled(
            modal.description.as_str(),
            Style::default().fg(Color::Gray),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled(left_marker, Style::default().fg(Color::Cyan)),
            Span::styled(before_cursor, Style::default().fg(Color::White)),
            Span::styled("█", Style::default().fg(Color::Cyan)),
            Span::styled(after_cursor, Style::default().fg(Color::White)),
            Span::styled(right_marker, Style::default().fg(Color::Cyan)),
        ]),
    ];

    if let Some(ref err) = modal.error {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            err.as_str(),
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        )));
    }

    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        hint,
        Style::default().fg(Color::DarkGray),
    )));

    let border_color = if modal.error.is_some() {
        Color::Red
    } else {
        Color::Cyan
    };
    let widget = Paragraph::new(lines).wrap(Wrap { trim: false }).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(border_color))
            .title(format!(" {} ", modal.title)),
    );
    frame.render_widget(widget, popup);
}

fn render_flags_modal(frame: &mut Frame, full_area: Rect, modal: &FlagsModal) {
    let err_rows = u16::from(modal.error.is_some()) * 2;
    let height = (USER_FLAG_ITEMS.len() as u16 + err_rows + 5).clamp(9, 18);
    let popup = centered_rect(72, height, full_area);
    frame.render_widget(Clear, popup);

    let mut lines: Vec<Line> = USER_FLAG_ITEMS
        .iter()
        .enumerate()
        .map(|(idx, (flag, name, desc))| {
            let checked = modal.flags.contains(*flag);
            let is_selected = idx == modal.selected;
            let box_str = if checked { "[x] " } else { "[ ] " };
            let row_style = if is_selected {
                Style::default()
                    .bg(Color::Blue)
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD)
            } else if checked {
                Style::default().fg(Color::Green)
            } else {
                Style::default().fg(Color::Gray)
            };
            Line::from(Span::styled(
                format!(" {box_str}{name} — {desc} "),
                row_style,
            ))
        })
        .collect();

    if let Some(ref err) = modal.error {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            err.as_str(),
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        )));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "[↑/↓] Move  │  [Space] Toggle  │  [Enter] Save  │  [Esc] Cancel",
        Style::default().fg(Color::DarkGray),
    )));

    let widget = Paragraph::new(lines).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::Cyan))
            .title(format!(
                " Edit Flags: {} ({}) ",
                modal.username, modal.user_id
            )),
    );
    frame.render_widget(widget, popup);
}

fn render_confirm_modal(frame: &mut Frame, full_area: Rect, title: &str, message: &str) {
    let popup = centered_rect(64, 8, full_area);
    frame.render_widget(Clear, popup);

    let lines = vec![
        Line::from(Span::styled(message, Style::default().fg(Color::White))),
        Line::from(""),
        Line::from(Span::styled(
            "[y / Enter] Confirm   │   [n / Esc] Cancel",
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )),
    ];

    let widget = Paragraph::new(lines).wrap(Wrap { trim: true }).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::Red))
            .title(format!(" Confirm: {title} ")),
    );
    frame.render_widget(widget, popup);
}

fn render_notice_modal(frame: &mut Frame, full_area: Rect, title: &str, notice_lines: &[String]) {
    let height = (notice_lines.len() as u16 + 5).clamp(7, 16);
    let popup = centered_rect(76, height, full_area);
    frame.render_widget(Clear, popup);

    let mut lines: Vec<Line> = notice_lines
        .iter()
        .map(|l| Line::from(Span::styled(l.as_str(), Style::default().fg(Color::White))))
        .collect();
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "[Enter / Esc] Close",
        Style::default().fg(Color::DarkGray),
    )));

    let widget = Paragraph::new(lines).wrap(Wrap { trim: false }).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::Green))
            .title(format!(" {title} ")),
    );
    frame.render_widget(widget, popup);
}

fn render_create_user_modal(frame: &mut Frame, full_area: Rect, modal: &CreateUserModal) {
    let err_rows = u16::from(modal.error.is_some()) * 2;
    let popup = centered_rect(72, (12 + err_rows).clamp(12, 18), full_area);
    frame.render_widget(Clear, popup);

    let email_label = if modal.email_required && !modal.is_bot {
        "Email *  "
    } else {
        "Email    "
    };
    let pw_display = if modal.is_bot {
        "(disabled for bot)".to_string()
    } else if modal.password.is_empty() {
        "(empty = auto-generate)".to_string()
    } else {
        modal.password.clone()
    };

    let rows: [(usize, &str, String, bool); 5] = [
        (0, "Username*", modal.username.clone(), true),
        (1, email_label, modal.email.clone(), true),
        (2, "Password ", pw_display, true),
        (
            3,
            "Bot      ",
            if modal.is_bot {
                "[x] Bot account".to_string()
            } else {
                "[ ] Human account".to_string()
            },
            false,
        ),
        (
            4,
            "Staff    ",
            if modal.is_bot {
                "[ ] (human accounts only)".to_string()
            } else if modal.is_staff {
                "[x] STAFF flag".to_string()
            } else {
                "[ ] Regular user".to_string()
            },
            false,
        ),
    ];

    let mut lines: Vec<Line> = rows
        .into_iter()
        .map(|(idx, label, value, is_text)| {
            let active = modal.selected == idx;
            let cursor = if active && is_text && !(idx == 2 && modal.is_bot) {
                "█"
            } else {
                ""
            };
            let style = if active {
                Style::default()
                    .bg(Color::Blue)
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::White)
            };
            Line::from(Span::styled(format!(" {label} : {value}{cursor} "), style))
        })
        .collect();

    if let Some(ref err) = modal.error {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            err.as_str(),
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        )));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "[↑/↓/Tab] Field  │  [Space] Toggle  │  [Ctrl+U] Clear  │  [Enter] Create  │  [Esc] Cancel",
        Style::default().fg(Color::DarkGray),
    )));

    let border_color = if modal.error.is_some() {
        Color::Red
    } else {
        Color::Cyan
    };
    let widget = Paragraph::new(lines).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(border_color))
            .title(" Create User Account "),
    );
    frame.render_widget(widget, popup);
}

fn render_enum_select_modal(frame: &mut Frame, full_area: Rect, modal: &EnumSelectModal) {
    let err_rows = u16::from(modal.error.is_some()) * 2;
    let height = (modal.options.len() as u16 + err_rows + 8).clamp(9, 18);
    let popup = centered_rect(68, height, full_area);
    frame.render_widget(Clear, popup);

    let mut lines: Vec<Line> = vec![
        Line::from(Span::styled(
            modal.description,
            Style::default().fg(Color::Gray),
        )),
        Line::from(""),
    ];

    for (idx, opt) in modal.options.iter().enumerate() {
        let is_selected = idx == modal.selected;
        let bullet = if is_selected { "(●) " } else { "( ) " };
        let style = if is_selected {
            Style::default()
                .bg(Color::Blue)
                .fg(Color::White)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::White)
        };
        lines.push(Line::from(Span::styled(format!(" {bullet}{opt} "), style)));
    }

    if let Some(ref err) = modal.error {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            err.as_str(),
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        )));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "[↑/↓] Choose  │  [Enter/Space] Apply  │  [Esc] Cancel",
        Style::default().fg(Color::DarkGray),
    )));

    let border_color = if modal.error.is_some() {
        Color::Red
    } else {
        Color::Cyan
    };
    let widget = Paragraph::new(lines).wrap(Wrap { trim: false }).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(border_color))
            .title(format!(" Select {} ({}) ", modal.label, modal.key)),
    );
    frame.render_widget(widget, popup);
}

fn render_help_modal(frame: &mut Frame, full_area: Rect) {
    let lines = vec![
        Line::from(Span::styled(
            "Global",
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from("  1..6 / Tab / Shift+Tab : Switch tabs"),
        Line::from("  r                      : Refresh all data"),
        Line::from("  ?                      : Toggle this help"),
        Line::from("  q / Ctrl+C             : Quit"),
        Line::from(""),
        Line::from(Span::styled(
            "Tabs",
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from("  Overview : [p] Pending Guilds  [u] Users  [s] Settings  [m] Maintenance"),
        Line::from("  Monitor  : [Space] Pause / Resume live sampling"),
        Line::from("  Settings : ←/→ pane, / search, Enter/Space edit, d reset default"),
        Line::from("  Users    : ←/→ pane, [/] sub-tab, / search, t filter, s sort, PgUp/PgDn"),
        Line::from(
            "             n new user, f flags, p reset pw, v verify, m clear, o/x revoke/del",
        ),
        Line::from("  Guilds   : ←/→ pane, [/] sub-tab, / search, t/p filter, s sort, PgUp/PgDn"),
        Line::from("             a/d/u discovery, n NSFW, o owner, b ban, x kick/unban/revoke/del"),
        Line::from("  System   : ←/→ pane, [/] section, c check, p pre-rel, u install, PgUp/PgDn"),
        Line::from("             m purge sessions, i purge invites, e reset Twemoji cache"),
        Line::from(""),
        Line::from(Span::styled(
            "[Esc / Enter / ?] Close",
            Style::default().fg(Color::DarkGray),
        )),
    ];
    let popup = centered_rect(
        80,
        (lines.len() as u16 + 2).min(full_area.height),
        full_area,
    );
    frame.render_widget(Clear, popup);
    let widget = Paragraph::new(lines).wrap(Wrap { trim: false }).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::Cyan))
            .title(" Keyboard Shortcuts "),
    );
    frame.render_widget(widget, popup);
}

fn centered_rect(percent_x: u16, height: u16, area: Rect) -> Rect {
    let clamped_height = height.min(area.height);
    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(area.height.saturating_sub(clamped_height) / 2),
            Constraint::Length(clamped_height),
            Constraint::Min(0),
        ])
        .split(area);

    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100u16.saturating_sub(percent_x)) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100u16.saturating_sub(percent_x)) / 2),
        ])
        .split(vertical[1])[1]
}
