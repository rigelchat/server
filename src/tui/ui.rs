use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph, Tabs, Wrap},
};

use crate::tui::app::{ActiveTab, App};
use crate::tui::modals::{FlagsModal, ModalState, TextInputModal, USER_FLAG_ITEMS};
use crate::tui::ui_tabs;

pub fn render(frame: &mut Frame, app: &App) {
    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(8),
            Constraint::Length(3),
        ])
        .split(frame.area());

    render_header(frame, outer[0], app);

    match app.tab {
        ActiveTab::Overview => ui_tabs::render_overview(frame, outer[1], app),
        ActiveTab::Monitor => ui_tabs::render_monitor(frame, outer[1], app),
        ActiveTab::Settings => ui_tabs::render_settings(frame, outer[1], app),
        ActiveTab::Users => ui_tabs::render_users(frame, outer[1], app),
        ActiveTab::Guilds => ui_tabs::render_guilds(frame, outer[1], app),
        ActiveTab::Updates => ui_tabs::render_updates(frame, outer[1], app),
    }

    render_footer(frame, outer[2], app);

    if let Some(ref modal) = app.modal {
        match modal {
            ModalState::Input(input) => render_input_modal(frame, frame.area(), input),
            ModalState::Flags(flags) => render_flags_modal(frame, frame.area(), flags),
            ModalState::Confirm { title, message, .. } => {
                render_confirm_modal(frame, frame.area(), title, message);
            }
            ModalState::Notice { title, lines } => {
                render_notice_modal(frame, frame.area(), title, lines);
            }
        }
    }
}

fn render_header(frame: &mut Frame, area: Rect, app: &App) {
    let titles: Vec<Line> = ActiveTab::ALL
        .iter()
        .map(|tab| Line::from(tab.label()))
        .collect();

    let live_tag = if app.monitor.server_online {
        "Server: ONLINE"
    } else {
        "Server: OFFLINE"
    };
    let title = format!(
        " Rigel Admin v{} — {} ({} │ MySQL OK) ",
        env!("CARGO_PKG_VERSION"),
        app.settings.branding.name,
        live_tag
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
        ActiveTab::Overview => "[1-6/Tab] Tabs  [r] Refresh  [q] Quit",
        ActiveTab::Monitor => "[1-6/Tab] Tabs  [Space] Pause/Resume  [r] Refresh  [q] Quit",
        ActiveTab::Settings => {
            "[←/→] Pane  [↑/↓] Move  [Enter/Space] Edit  [d] Default  [r] Refresh  [q] Quit"
        }
        ActiveTab::Users => {
            "[/] Search  [f/Enter] Edit Flags  [o] Revoke sessions  [x] Delete  [r] Refresh"
        }
        ActiveTab::Guilds => {
            "[/] Search  [p] Pending  [a] Approve  [d] Reject  [u] Unlist  [x] Delete  [PgUp/PgDn] Scroll"
        }
        ActiveTab::Updates => {
            "[c] Check GitHub  [p] Toggle Pre-releases  [u] Install Update  [m] Purge Sessions"
        }
    };

    let content = match &app.status {
        Some(status) => {
            let color = if status.is_error {
                Color::Red
            } else {
                Color::Green
            };
            Line::from(vec![
                Span::styled(&status.text, Style::default().fg(color)),
                Span::raw("  │  "),
                Span::styled(hints, Style::default().fg(Color::DarkGray)),
            ])
        }
        None => Line::from(Span::styled(hints, Style::default().fg(Color::DarkGray))),
    };

    let footer = Paragraph::new(content).block(Block::default().borders(Borders::ALL));
    frame.render_widget(footer, area);
}

fn render_input_modal(frame: &mut Frame, full_area: Rect, modal: &TextInputModal) {
    let popup = centered_rect(72, 9, full_area);
    frame.render_widget(Clear, popup);

    let mut hint = "Enter: Confirm  │  Esc: Cancel  │  Ctrl+U: Clear".to_string();
    if modal.nullable {
        hint.push_str(" (empty = clear)");
    }

    let before_cursor: String = modal.input.chars().take(modal.cursor_char).collect();
    let after_cursor: String = modal.input.chars().skip(modal.cursor_char).collect();

    let lines = vec![
        Line::from(Span::styled(
            modal.description.as_str(),
            Style::default().fg(Color::Gray),
        )),
        Line::from(""),
        Line::from(vec![
            Span::raw("> "),
            Span::styled(before_cursor, Style::default().fg(Color::White)),
            Span::styled("█", Style::default().fg(Color::Cyan)),
            Span::styled(after_cursor, Style::default().fg(Color::White)),
        ]),
        Line::from(""),
        Line::from(Span::styled(hint, Style::default().fg(Color::DarkGray))),
    ];

    let widget = Paragraph::new(lines).wrap(Wrap { trim: false }).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::Cyan))
            .title(format!(" {} ", modal.title)),
    );
    frame.render_widget(widget, popup);
}

fn render_flags_modal(frame: &mut Frame, full_area: Rect, modal: &FlagsModal) {
    let height = (USER_FLAG_ITEMS.len() as u16 + 5).clamp(9, 16);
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
