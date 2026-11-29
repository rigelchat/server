use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Cell, Clear, Paragraph, Row, Table, TableState, Tabs, Wrap},
};

use crate::tui::app::{ActiveTab, App, EditModal, SettingsFocus};
use crate::tui::settings_catalog::{
    SettingCategory, default_display_value, format_display_value, value_for_key,
};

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
        ActiveTab::Overview => render_overview(frame, outer[1], app),
        ActiveTab::Settings => render_settings(frame, outer[1], app),
    }

    render_footer(frame, outer[2], app);

    if let Some(ref modal) = app.edit_modal {
        render_edit_modal(frame, frame.area(), modal);
    }
}

fn render_header(frame: &mut Frame, area: Rect, app: &App) {
    let titles: Vec<Line> = ActiveTab::ALL
        .iter()
        .map(|tab| Line::from(tab.label()))
        .collect();

    let title = format!(
        " Rigel Admin v{} — {} (MySQL OK) ",
        env!("CARGO_PKG_VERSION"),
        app.settings.branding.name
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

fn render_overview(frame: &mut Frame, area: Rect, app: &App) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(area);

    let stats_rows = vec![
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
        Row::new(vec!["Metric", "Count"]).style(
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
        Row::new(vec!["Instance Name".to_string(), s.branding.name.clone()]),
        Row::new(vec![
            "Public HTTP URL".to_string(),
            app.config.public_http_url.clone(),
        ]),
        Row::new(vec![
            "Public WS URL".to_string(),
            app.config.public_ws_url.clone(),
        ]),
        Row::new(vec![
            "Login Mode".to_string(),
            s.auth.login_mode.as_str().to_string(),
        ]),
        Row::new(vec![
            "Tag Style".to_string(),
            s.auth.tag_style.as_str().to_string(),
        ]),
        Row::new(vec![
            "Registration".to_string(),
            s.auth.registration_mode.as_str().to_string(),
        ]),
        Row::new(vec![
            "Guild Creation".to_string(),
            s.community.guild_creation_policy.as_str().to_string(),
        ]),
        Row::new(vec![
            "Discovery Enabled".to_string(),
            s.discovery.enabled.to_string(),
        ]),
        Row::new(vec![
            "Discovery Min Members".to_string(),
            s.discovery.min_member_count.to_string(),
        ]),
        Row::new(vec![
            "Discovery Auto-Approve".to_string(),
            s.discovery.auto_approve.to_string(),
        ]),
    ];

    let info_table = Table::new(
        info_rows,
        [Constraint::Percentage(45), Constraint::Percentage(55)],
    )
    .header(
        Row::new(vec!["Policy / Endpoint", "Active Value"]).style(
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

fn render_settings(frame: &mut Frame, area: Rect, app: &App) {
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
        .map(|cat| Row::new(vec![Cell::from(cat.label())]))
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
            Row::new(vec![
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
        Row::new(vec!["Setting", "Value", "Default"]).style(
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

fn render_footer(frame: &mut Frame, area: Rect, app: &App) {
    let hints = match app.tab {
        ActiveTab::Overview => "[1-2/Tab] Tabs  [r] Refresh  [q] Quit",
        ActiveTab::Settings => {
            "[1-2/Tab] Tabs  [←/→] Pane  [↑/↓] Move  [Enter/Space] Edit/Toggle  [d] Reset default  [r] Refresh  [q] Quit"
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

fn render_edit_modal(frame: &mut Frame, full_area: Rect, modal: &EditModal) {
    let popup = centered_rect(70, 9, full_area);
    frame.render_widget(Clear, popup);

    let mut hint = "Enter: Save  │  Esc: Cancel  │  Ctrl+U: Clear".to_string();
    if modal.nullable {
        hint.push_str(" (empty = unset)");
    }

    let before_cursor: String = modal.input.chars().take(modal.cursor_char).collect();
    let after_cursor: String = modal.input.chars().skip(modal.cursor_char).collect();

    let lines = vec![
        Line::from(Span::styled(
            modal.description,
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
            .title(format!(" Edit {} ({}) ", modal.label, modal.key)),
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
