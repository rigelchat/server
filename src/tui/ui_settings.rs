use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Cell, Paragraph, Row, Table, Wrap},
};

use crate::tui::app::{App, SettingsFocus, TableHitArea};
use crate::tui::settings_catalog::{
    SettingCategory, SettingKind, default_display_value, format_display_value, specs_for_category,
    value_for_key,
};
use crate::tui::theme;

pub fn render_settings(frame: &mut Frame, area: Rect, app: &mut App) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(26), Constraint::Min(34)])
        .split(area);

    render_categories(frame, cols[0], app);

    let right = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(6),
            Constraint::Length(7),
        ])
        .split(cols[1]);

    app.hit_map.settings_search_bar = right[0];
    theme::render_inline_search(
        frame,
        right[0],
        "Press [/] to filter settings across all categories",
        &app.settings_search,
        app.settings_search_active,
    );

    render_items_table(frame, right[1], app);
    render_setting_details(frame, right[2], app);
}

fn render_categories(frame: &mut Frame, area: Rect, app: &mut App) {
    let focused = app.settings_focus == SettingsFocus::Categories;
    let cat_rows: Vec<Row> = SettingCategory::ALL
        .iter()
        .map(|cat| {
            let modified = specs_for_category(*cat)
                .into_iter()
                .filter(|spec| {
                    let cur =
                        format_display_value(value_for_key(&app.settings, spec.key).as_deref());
                    cur != default_display_value(spec.key)
                })
                .count();
            let label = if modified > 0 {
                format!("{} ({modified}*)", cat.label())
            } else {
                cat.label().to_string()
            };
            Row::new([Cell::from(label)])
        })
        .collect();

    let block = theme::panel_block(" Categories ", focused);
    let inner = block.inner(area);
    app.hit_map.settings_cats = TableHitArea {
        outer: area,
        body: inner,
    };

    let cat_table = Table::new(cat_rows, [Constraint::Percentage(100)])
        .block(block)
        .highlight_symbol(theme::HIGHLIGHT_SYMBOL)
        .row_highlight_style(theme::table_highlight_style(focused));
    app.settings_cat_state.select(Some(app.category_idx));
    frame.render_stateful_widget(cat_table, area, &mut app.settings_cat_state);
}

fn render_items_table(frame: &mut Frame, area: Rect, app: &mut App) {
    let focused = app.settings_focus == SettingsFocus::Items && !app.settings_search_active;
    let specs = app.current_specs();
    let login_locked = app.stats.human_users > 0;

    let item_rows: Vec<Row> = specs
        .iter()
        .map(|spec| {
            let cur = format_display_value(value_for_key(&app.settings, spec.key).as_deref());
            let def = default_display_value(spec.key);
            let is_locked = spec.key == "auth.login_mode" && login_locked;
            let is_modified = cur != def;
            let display_val = if is_locked {
                format!("{cur} [LOCKED]")
            } else if is_modified {
                format!("● {cur}")
            } else {
                cur
            };
            let value_style = if is_locked {
                Style::default().fg(theme::WARN)
            } else if is_modified {
                Style::default().fg(theme::OK)
            } else {
                Style::default()
            };
            Row::new([
                Cell::from(spec.label),
                Cell::from(display_val).style(value_style),
                Cell::from(def).style(Style::default().fg(theme::TEXT_MUTED)),
            ])
        })
        .collect();

    let items_title = if app.settings_search.is_empty() {
        format!(" {} ({}) ", app.active_category().label(), specs.len())
    } else {
        format!(
            " Matches for \"{}\" ({}) ",
            app.settings_search,
            specs.len()
        )
    };

    let block = theme::panel_block(items_title, focused);
    let inner = block.inner(area);
    let body = Rect::new(
        inner.x,
        inner.y.saturating_add(1),
        inner.width,
        inner.height.saturating_sub(1),
    );
    app.hit_map.settings_items = TableHitArea { outer: area, body };

    let total_specs = specs.len();
    let selected_idx = if total_specs == 0 {
        None
    } else {
        Some(app.item_idx.min(total_specs - 1))
    };
    app.settings_item_state.select(selected_idx);

    let items_table = Table::new(
        item_rows,
        [
            Constraint::Percentage(34),
            Constraint::Percentage(40),
            Constraint::Percentage(26),
        ],
    )
    .header(Row::new(["Setting", "Value", "Default"]).style(theme::table_header_style()))
    .block(block)
    .highlight_symbol(theme::HIGHLIGHT_SYMBOL)
    .row_highlight_style(theme::table_highlight_style(focused));
    frame.render_stateful_widget(items_table, area, &mut app.settings_item_state);

    if total_specs > body.height as usize {
        theme::render_scrollbar(frame, area, total_specs, selected_idx.unwrap_or(0));
    }
}

fn render_setting_details(frame: &mut Frame, area: Rect, app: &App) {
    let login_locked = app.stats.human_users > 0;
    let desc_lines = match app.selected_spec() {
        Some(spec) => {
            let kind_tag = match spec.kind {
                SettingKind::Bool => "boolean",
                SettingKind::Enum(_) => "enum",
                SettingKind::U64 => "integer",
                SettingKind::Text { nullable: true } => "text (nullable)",
                SettingKind::Text { nullable: false } => "text (required)",
            };
            let cur = format_display_value(value_for_key(&app.settings, spec.key).as_deref());
            let def = default_display_value(spec.key);
            let mut extra = String::new();
            if spec.key == "auth.login_mode" && login_locked {
                extra.push_str("  [LOCKED: human accounts exist]");
            } else if spec.key == "branding.owner_id"
                && let Some(ref uname) = app.branding_owner_username
            {
                extra.push_str(&format!("  (resolved: @{uname})"));
            }

            vec![
                Line::from(vec![
                    Span::styled(
                        spec.key,
                        Style::default()
                            .fg(theme::ACCENT)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!("  [{kind_tag}]"),
                        Style::default().fg(theme::TEXT_DIM),
                    ),
                    Span::styled(extra, Style::default().fg(theme::WARN)),
                ]),
                Line::from(vec![
                    Span::styled("Current : ", Style::default().fg(theme::TEXT_MUTED)),
                    Span::raw(cur),
                    Span::styled("   │   Default: ", Style::default().fg(theme::TEXT_MUTED)),
                    Span::styled(def, Style::default().fg(theme::TEXT_MUTED)),
                ]),
                Line::from(""),
                Line::from(spec.description),
            ]
        }
        None => vec![Line::from(Span::styled(
            "No settings match the current filter.",
            Style::default().fg(theme::TEXT_MUTED),
        ))],
    };

    let desc_box = Paragraph::new(desc_lines)
        .wrap(Wrap { trim: true })
        .block(theme::status_block(" Inspector ", theme::BORDER_MUTED));
    frame.render_widget(desc_box, area);
}
