use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Cell, Paragraph, Row, Table, TableState, Wrap},
};

use crate::services::admin::system::{format_bytes, mask_database_url};
use crate::services::updater_service;
use crate::tui::app::{App, SystemFocus, SystemSection};
use crate::tui::ui_tabs::short_iso;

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

pub fn render_system(frame: &mut Frame, area: Rect, app: &App) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(24), Constraint::Min(36)])
        .split(area);

    let left_border = if app.system_focus == SystemFocus::Sections {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    };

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

    let menu = Table::new(rows, [Constraint::Percentage(100)])
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(left_border)
                .title(" System "),
        )
        .row_highlight_style(
            Style::default()
                .bg(Color::DarkGray)
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        );
    let mut state = TableState::default().with_selected(Some(app.system_section.index()));
    frame.render_stateful_widget(menu, cols[0], &mut state);

    match app.system_section {
        SystemSection::Updates => render_updates_section(frame, cols[1], app),
        SystemSection::Database => render_database_section(frame, cols[1], app),
        SystemSection::Environment => render_environment_section(frame, cols[1], app),
    }
}

fn render_updates_section(frame: &mut Frame, area: Rect, app: &App) {
    let border = if app.system_focus == SystemFocus::Content {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    };

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(44), Constraint::Percentage(56)])
        .split(area);

    let target = updater_service::current_target_triple().unwrap_or("unsupported");
    let latest_tag = app
        .update_check
        .as_ref()
        .map(|c| c.release.tag_name.as_str())
        .unwrap_or("(not checked — press [c])");
    let status_text = if app.update_installing {
        "Downloading & verifying...".to_string()
    } else if app.update_checking {
        "Checking GitHub Releases...".to_string()
    } else {
        match &app.update_check {
            None => "Not checked yet".to_string(),
            Some(c) if c.update_available => format!("Update available: {}", c.release.tag_name),
            Some(_) => "Up to date".to_string(),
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
            Cell::from(app.include_prerelease.to_string()),
        ]),
        Row::new([Cell::from("Latest Release"), Cell::from(latest_tag)]),
        Row::new([Cell::from("Status"), Cell::from(status_text)]),
        Row::new([Cell::from("Binary Asset"), Cell::from(asset_text)]),
    ];

    let info_table = Table::new(
        rows,
        [Constraint::Percentage(42), Constraint::Percentage(58)],
    )
    .header(
        Row::new(["Release Info", "Value"]).style(
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ),
    )
    .block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(border)
            .title(" Software Updates "),
    );
    frame.render_widget(info_table, cols[0]);

    let notes_lines: Vec<Line> = match &app.update_check {
        Some(check) => {
            let mut out = vec![
                Line::from(vec![
                    Span::styled(
                        &check.release.tag_name,
                        Style::default()
                            .fg(Color::Cyan)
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
                    Style::default().fg(Color::DarkGray),
                )),
                Line::from(""),
            ];
            for line in format_release_notes(&check.release.body) {
                out.push(Line::from(line));
            }
            out
        }
        None => vec![
            Line::from("Press [c] to check GitHub Releases (rigelchat/server)."),
            Line::from("Press [p] to toggle pre-release builds."),
            Line::from("Press [u] to download, SHA-256 verify, and install."),
        ],
    };

    let notes_box = Paragraph::new(notes_lines)
        .wrap(Wrap { trim: false })
        .scroll((app.release_notes_scroll, 0))
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(border)
                .title(" Release Notes (PgUp/PgDn to scroll) "),
        );
    frame.render_widget(notes_box, cols[1]);
}

fn render_database_section(frame: &mut Frame, area: Rect, app: &App) {
    let border = if app.system_focus == SystemFocus::Content {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    };

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(52), Constraint::Percentage(48)])
        .split(area);

    let Some(ref snap) = app.system_snapshot else {
        frame.render_widget(
            Paragraph::new("Loading database & maintenance info...").block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_style(border)
                    .title(" Database & Maintenance "),
            ),
            area,
        );
        return;
    };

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

    let storage_table = Table::new(
        table_rows,
        [
            Constraint::Percentage(54),
            Constraint::Percentage(23),
            Constraint::Percentage(23),
        ],
    )
    .header(
        Row::new(["Table", "Est. Rows", "Size"]).style(
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ),
    )
    .block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(border)
            .title(format!(" MySQL Storage ({}) ", format_bytes(total_bytes))),
    );
    frame.render_widget(storage_table, cols[0]);

    let right_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Percentage(46), Constraint::Percentage(54)])
        .split(cols[1]);

    let mig_rows: Vec<Row> = snap
        .migrations
        .iter()
        .map(|m| {
            Row::new([
                Cell::from(format!("v{}", m.version)),
                Cell::from(m.name.clone()),
                Cell::from(short_iso(m.applied_at)),
            ])
        })
        .collect();
    let mig_table = Table::new(
        mig_rows,
        [
            Constraint::Length(6),
            Constraint::Percentage(50),
            Constraint::Min(16),
        ],
    )
    .header(
        Row::new(["Ver", "Migration", "Applied"]).style(
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ),
    )
    .block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(border)
            .title(" Schema Migrations "),
    );
    frame.render_widget(mig_table, right_rows[0]);

    let emoji_status = if snap.emoji_ready {
        format!("Ready ({} SVGs)", snap.emoji_svg_count)
    } else {
        format!("Pending ({} SVGs)", snap.emoji_svg_count)
    };
    let maint_lines = vec![
        Line::from(vec![
            Span::styled("Active Sessions  : ", Style::default().fg(Color::DarkGray)),
            Span::raw(app.stats.active_sessions.to_string()),
        ]),
        Line::from(vec![
            Span::styled("Expired Sessions : ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                app.stats.expired_sessions.to_string(),
                Style::default().fg(if app.stats.expired_sessions > 0 {
                    Color::Yellow
                } else {
                    Color::Green
                }),
            ),
            Span::styled("   [m] Purge", Style::default().fg(Color::Cyan)),
        ]),
        Line::from(vec![
            Span::styled("Expired Invites  : ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                snap.expired_invites.to_string(),
                Style::default().fg(if snap.expired_invites > 0 {
                    Color::Yellow
                } else {
                    Color::Green
                }),
            ),
            Span::styled("   [i] Purge", Style::default().fg(Color::Cyan)),
        ]),
        Line::from(vec![
            Span::styled("Twemoji Cache    : ", Style::default().fg(Color::DarkGray)),
            Span::raw(emoji_status),
            Span::styled("   [e] Reset", Style::default().fg(Color::Cyan)),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            "Resetting Twemoji removes static/emoji/.ready so SVGs re-sync on next server start.",
            Style::default().fg(Color::DarkGray),
        )),
    ];
    let maint_box = Paragraph::new(maint_lines).wrap(Wrap { trim: true }).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(border)
            .title(" Maintenance Tasks "),
    );
    frame.render_widget(maint_box, right_rows[1]);
}

fn render_environment_section(frame: &mut Frame, area: Rect, app: &App) {
    let border = if app.system_focus == SystemFocus::Content {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    };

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
                Style::default().fg(Color::Yellow)
            } else {
                Style::default().fg(Color::Green)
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
            Cell::from("AUTH_SECRET"),
            Cell::from(format!(
                "Configured ({} chars, hidden)",
                app.config.auth_secret.len()
            ))
            .style(Style::default().fg(Color::Green)),
        ]),
    ];

    let table = Table::new(
        rows,
        [Constraint::Percentage(30), Constraint::Percentage(70)],
    )
    .header(
        Row::new(["Parameter (read-only .env)", "Effective Value"]).style(
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ),
    )
    .block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(border)
            .title(" Environment & Runtime "),
    );
    frame.render_widget(table, area);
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
