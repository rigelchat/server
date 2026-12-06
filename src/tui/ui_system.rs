use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Cell, Paragraph, Row, Table, Wrap},
};

use crate::services::admin::system::{format_bytes, mask_database_url};
use crate::services::updater_service;
use crate::tui::app::{
    App, DatabaseFocus, ENV_PARAM_COUNT, SystemFocus, SystemSection, TableHitArea,
};
use crate::tui::theme;

pub fn format_release_notes(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut in_downloads_table = false;

    for raw_line in body.lines() {
        let trimmed = raw_line.trim();
        if trimmed.eq_ignore_ascii_case("## Downloads") {
            in_downloads_table = true;
            continue;
        }
        if in_downloads_table {
            if trimmed.starts_with("## ") {
                in_downloads_table = false;
            } else {
                continue;
            }
        }
        let cleaned = trimmed
            .replace("<code>", "`")
            .replace("</code>", "`")
            .replace("> [!WARNING]", "[WARNING]")
            .replace("> [!NOTE]", "[NOTE]");
        out.push(cleaned);
    }

    while out.first().is_some_and(|l| l.is_empty()) {
        out.remove(0);
    }
    if out.is_empty() {
        out.push("(No release notes provided.)".to_string());
    }
    out
}

pub fn render_system(frame: &mut Frame, area: Rect, app: &mut App) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(24), Constraint::Min(36)])
        .split(area);

    let left_focused = app.system_focus == SystemFocus::Sections;
    let rows: Vec<Row> = SystemSection::ALL
        .iter()
        .map(|sec| {
            let mut label = sec.label().to_string();
            if *sec == SystemSection::Updates
                && app
                    .update_check
                    .as_ref()
                    .is_some_and(|c| c.update_available)
            {
                label.push_str(" (↑)");
            }
            Row::new([Cell::from(label)])
        })
        .collect();

    let block = theme::panel_block(" System ", left_focused);
    let inner = block.inner(cols[0]);
    app.hit_map.system_menu = TableHitArea {
        outer: cols[0],
        body: inner,
    };

    let menu = Table::new(rows, [Constraint::Percentage(100)])
        .block(block)
        .highlight_symbol(theme::HIGHLIGHT_SYMBOL)
        .row_highlight_style(theme::table_highlight_style(left_focused));
    app.system_menu_state
        .select(Some(app.system_section.index()));
    frame.render_stateful_widget(menu, cols[0], &mut app.system_menu_state);

    app.hit_map.system_content_area = cols[1];

    match app.system_section {
        SystemSection::Updates => render_updates_section(frame, cols[1], app),
        SystemSection::Database => render_database_section(frame, cols[1], app),
        SystemSection::Storage => {
            crate::tui::ui_storage::render_storage_section(frame, cols[1], app)
        }
        SystemSection::Environment => render_environment_section(frame, cols[1], app),
        SystemSection::Service => render_service_section(frame, cols[1], app),
    }
}

fn render_updates_section(frame: &mut Frame, area: Rect, app: &App) {
    let focused = app.system_focus == SystemFocus::Content;

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(44), Constraint::Percentage(56)])
        .split(area);

    let target = updater_service::current_target_triple().unwrap_or("unsupported");
    let latest_tag = app
        .update_check
        .as_ref()
        .map(|c| c.release.tag_name.as_str())
        .unwrap_or("(not checked)");
    let (status_text, status_color) = if app.update_installing {
        ("Downloading & verifying...".to_string(), theme::ACCENT)
    } else if app.update_checking {
        ("Checking GitHub Releases...".to_string(), theme::ACCENT)
    } else {
        match &app.update_check {
            None => ("Not checked yet".to_string(), theme::TEXT_MUTED),
            Some(c) if c.update_available => (
                format!("Update available: {}", c.release.tag_name),
                theme::OK,
            ),
            Some(_) => ("Up to date".to_string(), theme::OK),
        }
    };
    let asset_text = match app
        .update_check
        .as_ref()
        .and_then(|c| c.release.archive_asset.as_ref())
    {
        Some(a) if a.name.ends_with(".tar.gz") => {
            format!("{} ({:.1} MiB)", a.name, a.size as f64 / (1024.0 * 1024.0))
        }
        Some(a) => format!(
            "{} ({:.1} MiB, manual)",
            a.name,
            a.size as f64 / (1024.0 * 1024.0)
        ),
        None => "-".to_string(),
    };

    let rows = vec![
        Row::new([
            Cell::from("Current Version"),
            Cell::from(format!("v{}", env!("CARGO_PKG_VERSION"))),
        ]),
        Row::new([Cell::from("Target Platform"), Cell::from(target)]),
        Row::new([
            Cell::from("DB Schema"),
            Cell::from(format!("v{}", app.stats.schema_version)),
        ]),
        Row::new([
            Cell::from("Pre-releases"),
            Cell::from(app.settings.updates.include_prerelease.to_string()),
        ]),
        Row::new([
            Cell::from("Auto-Check"),
            Cell::from(format!(
                "{} (every {}h)",
                app.settings.updates.auto_check, app.settings.updates.check_interval_hours
            )),
        ]),
        Row::new([
            Cell::from("Auto-Install"),
            Cell::from(app.settings.updates.auto_update.to_string()).style(
                if app.settings.updates.auto_update {
                    Style::default().fg(theme::OK)
                } else {
                    Style::default().fg(theme::TEXT_MUTED)
                },
            ),
        ]),
        Row::new([Cell::from("Latest Release"), Cell::from(latest_tag)]),
        Row::new([
            Cell::from("Status"),
            Cell::from(status_text).style(Style::default().fg(status_color)),
        ]),
        Row::new([Cell::from("Binary Asset"), Cell::from(asset_text)]),
    ];

    let info_table = Table::new(
        rows,
        [Constraint::Percentage(42), Constraint::Percentage(58)],
    )
    .header(Row::new(["Release Info", "Value"]).style(theme::table_header_style()))
    .block(theme::panel_block(" Software Updates ", focused));
    frame.render_widget(info_table, cols[0]);

    let notes_lines: Vec<Line> = match &app.update_check {
        Some(check) => {
            let mut out = vec![
                Line::from(vec![
                    Span::styled(
                        &check.release.tag_name,
                        Style::default()
                            .fg(theme::ACCENT)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(if check.release.prerelease {
                        " (pre-release)"
                    } else {
                        " (stable)"
                    }),
                ]),
                Line::from(Span::styled(
                    &check.release.html_url,
                    Style::default().fg(theme::TEXT_DIM),
                )),
                Line::from(""),
            ];
            for line in format_release_notes(&check.release.body) {
                out.push(Line::from(line));
            }
            out
        }
        None => vec![
            Line::from("No release metadata fetched yet."),
            Line::from(Span::styled(
                "Checks rigelchat/server on GitHub Releases and verifies SHA-256 before installing.",
                Style::default().fg(theme::TEXT_MUTED),
            )),
        ],
    };

    let notes_count = notes_lines.len();
    let notes_box = Paragraph::new(notes_lines)
        .wrap(Wrap { trim: false })
        .scroll((app.release_notes_scroll, 0))
        .block(theme::panel_block(" Release Notes ", focused));
    frame.render_widget(notes_box, cols[1]);
    if notes_count > cols[1].height.saturating_sub(2) as usize {
        theme::render_scrollbar(
            frame,
            cols[1],
            notes_count,
            app.release_notes_scroll as usize,
        );
    }
}

fn render_database_section(frame: &mut Frame, area: Rect, app: &mut App) {
    let content_focused = app.system_focus == SystemFocus::Content;

    let Some(snap) = app.system_snapshot.clone() else {
        frame.render_widget(
            Paragraph::new("Loading database & maintenance info...").block(theme::panel_block(
                " Database & Maintenance ",
                content_focused,
            )),
            area,
        );
        return;
    };

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(52), Constraint::Percentage(48)])
        .split(area);

    // Storage table (left)
    let st_focused = content_focused && app.database_focus == DatabaseFocus::Storage;
    let total_bytes: u64 = snap.tables.iter().map(|t| t.total_bytes).sum();
    let table_rows: Vec<Row> = snap
        .tables
        .iter()
        .map(|t| {
            Row::new([
                Cell::from(t.table_name.clone()),
                Cell::from(t.row_estimate.to_string()),
                Cell::from(format_bytes(t.total_bytes)),
            ])
        })
        .collect();

    let st_block = theme::panel_block(
        format!(
            " MySQL Storage ({}, {} tables) ",
            format_bytes(total_bytes),
            snap.tables.len()
        ),
        st_focused,
    );
    let st_inner = st_block.inner(cols[0]);
    let st_body = Rect::new(
        st_inner.x,
        st_inner.y.saturating_add(1),
        st_inner.width,
        st_inner.height.saturating_sub(1),
    );
    app.hit_map.system_storage = TableHitArea {
        outer: cols[0],
        body: st_body,
    };

    let st_selected = (!snap.tables.is_empty()).then(|| app.storage_idx.min(snap.tables.len() - 1));
    app.storage_table_state.select(st_selected);

    let table = Table::new(
        table_rows,
        [
            Constraint::Percentage(52),
            Constraint::Percentage(24),
            Constraint::Percentage(24),
        ],
    );
    let storage_table = table
        .header(Row::new(["Table", "Rows (est.)", "Size"]).style(theme::table_header_style()))
        .block(st_block)
        .highlight_symbol(theme::HIGHLIGHT_SYMBOL)
        .row_highlight_style(theme::table_highlight_style(st_focused));
    frame.render_stateful_widget(storage_table, cols[0], &mut app.storage_table_state);
    if snap.tables.len() > st_body.height as usize {
        theme::render_scrollbar(frame, cols[0], snap.tables.len(), st_selected.unwrap_or(0));
    }

    // Right column: Migrations + Maintenance
    let right_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Percentage(48), Constraint::Percentage(52)])
        .split(cols[1]);

    let mig_focused = content_focused && app.database_focus == DatabaseFocus::Migrations;
    let mig_rows: Vec<Row> = snap
        .migrations
        .iter()
        .map(|m| {
            let status_cell = if m.status == "applied" {
                Cell::from(format!("ok ({}ms)", m.execution_ms))
                    .style(Style::default().fg(theme::OK))
            } else {
                Cell::from(m.status.clone()).style(
                    Style::default()
                        .fg(theme::DANGER)
                        .add_modifier(Modifier::BOLD),
                )
            };
            Row::new([
                Cell::from(format!("v{}", m.version)),
                Cell::from(m.name.clone()),
                status_cell,
                Cell::from(theme::short_iso(m.applied_at)),
            ])
        })
        .collect();

    let mig_block = theme::panel_block(" Schema Migrations ", mig_focused);
    let mig_inner = mig_block.inner(right_rows[0]);
    let mig_body = Rect::new(
        mig_inner.x,
        mig_inner.y.saturating_add(1),
        mig_inner.width,
        mig_inner.height.saturating_sub(1),
    );
    app.hit_map.system_migrations = TableHitArea {
        outer: right_rows[0],
        body: mig_body,
    };

    let mig_selected =
        (!snap.migrations.is_empty()).then(|| app.migrations_idx.min(snap.migrations.len() - 1));
    app.migrations_table_state.select(mig_selected);

    let mig_table = Table::new(
        mig_rows,
        [
            Constraint::Length(6),
            Constraint::Percentage(40),
            Constraint::Length(13),
            Constraint::Min(14),
        ],
    )
    .header(Row::new(["Ver", "Migration", "Status", "Applied"]).style(theme::table_header_style()))
    .block(mig_block)
    .highlight_symbol(theme::HIGHLIGHT_SYMBOL)
    .row_highlight_style(theme::table_highlight_style(mig_focused));
    frame.render_stateful_widget(mig_table, right_rows[0], &mut app.migrations_table_state);
    if snap.migrations.len() > mig_body.height as usize {
        theme::render_scrollbar(
            frame,
            right_rows[0],
            snap.migrations.len(),
            mig_selected.unwrap_or(0),
        );
    }

    let emoji_status = if snap.emoji_ready {
        format!("Ready ({} SVGs)", snap.emoji_svg_count)
    } else {
        format!("Pending ({} SVGs)", snap.emoji_svg_count)
    };
    let maint_lines = vec![
        theme::kv_line(
            "Active Sessions",
            19,
            Span::raw(app.stats.active_sessions.to_string()),
        ),
        theme::kv_line(
            "Expired Sessions",
            19,
            Span::styled(
                app.stats.expired_sessions.to_string(),
                Style::default().fg(if app.stats.expired_sessions > 0 {
                    theme::WARN
                } else {
                    theme::OK
                }),
            ),
        ),
        theme::kv_line(
            "Expired Invites",
            19,
            Span::styled(
                snap.expired_invites.to_string(),
                Style::default().fg(if snap.expired_invites > 0 {
                    theme::WARN
                } else {
                    theme::OK
                }),
            ),
        ),
        theme::kv_line("Twemoji Cache", 19, Span::raw(emoji_status)),
        theme::kv_line(
            "Deleted Accounts",
            19,
            Span::styled(
                app.stats.deleted_users.to_string(),
                Style::default().fg(if app.stats.deleted_users > 0 {
                    theme::TEXT_MUTED
                } else {
                    theme::TEXT_DIM
                }),
            ),
        ),
        Line::from(""),
        Line::from(Span::styled(
            "Click Storage or Schema Migrations to focus either table.",
            Style::default().fg(theme::TEXT_DIM),
        )),
    ];
    let maint_box =
        Paragraph::new(maint_lines)
            .wrap(Wrap { trim: true })
            .block(theme::status_block(
                " Maintenance Tasks ",
                theme::BORDER_MUTED,
            ));
    frame.render_widget(maint_box, right_rows[1]);
}

fn render_environment_section(frame: &mut Frame, area: Rect, app: &mut App) {
    let focused = app.system_focus == SystemFocus::Content;

    let exe_str = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "(unknown)".to_string());
    let cwd_str = std::env::current_dir()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "(unknown)".to_string());
    let cors_str = if app.config.cors_allowed_origins.is_empty() {
        "* (all origins)".to_string()
    } else {
        app.config.cors_allowed_origins.join(", ")
    };
    let cors_is_wild = app.config.cors_allowed_origins.is_empty()
        || app.config.cors_allowed_origins.iter().any(|o| o == "*");

    let rows = vec![
        Row::new([
            Cell::from("Version"),
            Cell::from(format!("v{}", env!("CARGO_PKG_VERSION"))),
        ]),
        Row::new([
            Cell::from("Target Triple"),
            Cell::from(updater_service::current_target_triple().unwrap_or("unsupported")),
        ]),
        Row::new([Cell::from("Binary Path"), Cell::from(exe_str)]),
        Row::new([Cell::from("Working Directory"), Cell::from(cwd_str)]),
        Row::new([
            Cell::from("Bind Address"),
            Cell::from(format!("{}:{}", app.config.host, app.config.port)),
        ]),
        Row::new([
            Cell::from("PUBLIC_HTTP_URL"),
            Cell::from(app.config.public_http_url.clone()),
        ]),
        Row::new([
            Cell::from("PUBLIC_WS_URL"),
            Cell::from(app.config.public_ws_url.clone()),
        ]),
        Row::new([
            Cell::from("CORS_ALLOWED_ORIGINS"),
            Cell::from(cors_str).style(if cors_is_wild {
                Style::default().fg(theme::WARN)
            } else {
                Style::default().fg(theme::OK)
            }),
        ]),
        Row::new([
            Cell::from("DATABASE_URL"),
            Cell::from(mask_database_url(&app.config.database_url)),
        ]),
        Row::new([
            Cell::from("DB_MAX_CONNECTIONS"),
            Cell::from(app.config.db_max_connections.to_string()),
        ]),
        Row::new([
            Cell::from("MEDIA_DIR"),
            Cell::from(app.config.media_dir.clone()),
        ]),
        Row::new([
            Cell::from("AUTH_SECRET"),
            Cell::from(format!(
                "Configured ({} chars, hidden)",
                app.config.auth_secret.len()
            ))
            .style(Style::default().fg(theme::OK)),
        ]),
    ];

    let block = theme::panel_block(" Environment & Runtime (.env read-only) ", focused);
    let inner = block.inner(area);
    let body = Rect::new(
        inner.x,
        inner.y.saturating_add(1),
        inner.width,
        inner.height.saturating_sub(1),
    );
    app.hit_map.system_env = TableHitArea { outer: area, body };

    let selected = focused.then(|| app.env_idx.min(ENV_PARAM_COUNT - 1));
    app.env_table_state.select(selected);

    let table = Table::new(
        rows,
        [Constraint::Percentage(30), Constraint::Percentage(70)],
    )
    .header(Row::new(["Parameter", "Effective Value"]).style(theme::table_header_style()))
    .block(block)
    .highlight_symbol(theme::HIGHLIGHT_SYMBOL)
    .row_highlight_style(theme::table_highlight_style(focused));
    frame.render_stateful_widget(table, area, &mut app.env_table_state);
    if ENV_PARAM_COUNT > body.height as usize {
        theme::render_scrollbar(frame, area, ENV_PARAM_COUNT, app.env_idx);
    }
}

fn render_service_section(frame: &mut Frame, area: Rect, app: &App) {
    let focused = app.system_focus == SystemFocus::Content;

    let mut lines: Vec<Line> = Vec::new();
    if app.service_in_flight {
        lines.push(Line::from(Span::styled(
            format!("{} Querying OS service manager...", app.spinner_char()),
            Style::default().fg(theme::ACCENT),
        )));
    } else {
        match &app.service_status {
            None => {
                lines.push(Line::from(Span::styled(
                    "No OS service status fetched yet.",
                    Style::default().fg(theme::TEXT_MUTED),
                )));
            }
            Some(Ok(outcome)) => {
                lines.push(Line::from(Span::styled(
                    "Service Output",
                    Style::default().fg(theme::OK).add_modifier(Modifier::BOLD),
                )));
                lines.push(Line::from(""));
                for l in outcome.summary.lines() {
                    lines.push(Line::from(l.to_string()));
                }
                if !outcome.notes.is_empty() {
                    lines.push(Line::from(""));
                    for note in &outcome.notes {
                        lines.push(Line::from(Span::styled(
                            note.as_str(),
                            Style::default().fg(theme::TEXT_MUTED),
                        )));
                    }
                }
            }
            Some(Err(err)) => {
                lines.push(Line::from(Span::styled(
                    "Service Manager Status",
                    Style::default()
                        .fg(theme::WARN)
                        .add_modifier(Modifier::BOLD),
                )));
                lines.push(Line::from(""));
                lines.push(Line::from(err.as_str()));
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(
                    "Tip: register a startup service from the shell with: rigel-server service install",
                    Style::default().fg(theme::TEXT_DIM),
                )));
            }
        }
    }

    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "Actions: [i] Install · [u] Uninstall · [c] Status · [s] Start · [t] Stop · [x] Restart",
        Style::default().fg(theme::TEXT_DIM),
    )));

    let status_panel = Paragraph::new(lines)
        .wrap(Wrap { trim: true })
        .block(theme::panel_block(" OS Service Control ", focused));
    frame.render_widget(status_panel, area);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_github_release_notes_markdown_and_skips_download_table() {
        let raw = r#"
> [!WARNING]
> Preview build

## Downloads

| OS | Package |
| --- | --- |
| Linux | <code>tar.gz</code> |

## What's Changed

- Added <code>rigel-server admin</code>
"#;
        let lines = format_release_notes(raw);
        assert!(lines.iter().any(|l| l.contains("[WARNING]")));
        assert!(!lines.iter().any(|l| l.contains("| Linux |")));
        assert!(
            lines
                .iter()
                .any(|l| l.contains("- Added `rigel-server admin`"))
        );
    }
}
