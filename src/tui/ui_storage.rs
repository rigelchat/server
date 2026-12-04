use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Cell, Paragraph, Row, Table, Wrap},
};

use crate::services::admin::system::format_bytes;
use crate::tui::app::{App, ConsumerScope, StorageFocus, SystemFocus, TableHitArea};
use crate::tui::theme;

pub fn render_storage_section(frame: &mut Frame, area: Rect, app: &mut App) {
    let content_focused = app.system_focus == SystemFocus::Content;
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(7), Constraint::Min(8)])
        .split(area);

    render_storage_summary(frame, rows[0], app);

    let Some(report) = app.storage_report.clone() else {
        let msg = if app.storage_scanning {
            format!(
                "{} Scanning media directory & attachment usage...",
                app.spinner_char()
            )
        } else {
            "No storage scan loaded yet. Press [r] to scan.".to_string()
        };
        frame.render_widget(
            Paragraph::new(msg).block(theme::panel_block(" Media Storage ", content_focused)),
            rows[1],
        );
        return;
    };

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(46), Constraint::Percentage(54)])
        .split(rows[1]);

    render_categories_table(frame, cols[0], app, &report, content_focused);
    render_consumers_table(frame, cols[1], app, &report, content_focused);
}

fn render_storage_summary(frame: &mut Frame, area: Rect, app: &App) {
    let media = &app.settings.media;
    let (used_bytes, used_files, db_label) = match (&app.storage_report, &app.monitor.live) {
        (Some(r), _) => (
            r.total_bytes,
            r.total_files,
            format!(
                "{} attachment rows ({})",
                r.attachment_db_count,
                format_bytes(r.attachment_db_bytes)
            ),
        ),
        (None, Some(m)) => (
            m.media_used_bytes,
            m.media_used_files,
            "scanning DB...".to_string(),
        ),
        (None, None) => (0, 0, "scanning...".to_string()),
    };

    let disk_opt = app
        .storage_report
        .as_ref()
        .and_then(|r| r.disk)
        .or_else(|| {
            app.monitor.live.as_ref().and_then(|m| {
                Some(crate::services::storage_service::VolumeDiskStats {
                    total_bytes: m.disk_total_bytes?,
                    available_bytes: m.disk_available_bytes?,
                    used_bytes: m.disk_total_bytes?.saturating_sub(m.disk_available_bytes?),
                })
            })
        });

    let (quota_span, disk_span) = {
        let q = match media.max_storage_bytes() {
            Some(limit) => {
                let pct = if limit > 0 {
                    (used_bytes as f64 / limit as f64) * 100.0
                } else {
                    0.0
                };
                let color = if used_bytes >= limit {
                    theme::DANGER
                } else if pct >= 85.0 {
                    theme::WARN
                } else {
                    theme::OK
                };
                Span::styled(
                    format!(
                        "{} / {} ({pct:.1}%)",
                        format_bytes(used_bytes),
                        format_bytes(limit)
                    ),
                    Style::default().fg(color).add_modifier(Modifier::BOLD),
                )
            }
            None => Span::styled(
                format!("{}  (no quota)", format_bytes(used_bytes)),
                Style::default()
                    .fg(theme::ACCENT)
                    .add_modifier(Modifier::BOLD),
            ),
        };

        let d = match disk_opt {
            Some(d) if d.total_bytes > 0 => {
                let min_free = media.min_free_disk_bytes();
                let color = if min_free > 0 && d.available_bytes <= min_free {
                    theme::DANGER
                } else if min_free > 0 && d.available_bytes <= min_free.saturating_mul(2) {
                    theme::WARN
                } else {
                    theme::OK
                };
                let reserve = if min_free > 0 {
                    format!("min {} reserve", format_bytes(min_free))
                } else {
                    "no reserve".to_string()
                };
                Span::styled(
                    format!(
                        "{} free / {} total  ({reserve})",
                        format_bytes(d.available_bytes),
                        format_bytes(d.total_bytes)
                    ),
                    Style::default().fg(color),
                )
            }
            _ => Span::styled("unavailable", Style::default().fg(theme::TEXT_DIM)),
        };
        (q, d)
    };

    let scan_suffix = if app.storage_scanning {
        format!("  ·  {} Scanning...", app.spinner_char())
    } else if let Some(ref r) = app.storage_report {
        format!("  ·  Scanned {}", theme::short_iso(r.scanned_at_ms))
    } else {
        String::new()
    };

    let retention = if media.attachment_retention_days > 0 {
        format!("{}d auto-purge", media.attachment_retention_days)
    } else {
        "retention off".to_string()
    };

    let uploads_span = if media.uploads_enabled {
        Span::styled(
            "ENABLED",
            Style::default().fg(theme::OK).add_modifier(Modifier::BOLD),
        )
    } else {
        Span::styled(
            "DISABLED",
            Style::default()
                .fg(theme::WARN)
                .add_modifier(Modifier::BOLD),
        )
    };

    let lines = vec![
        theme::kv_line(
            "Media Path",
            15,
            Span::raw(format!("{}{scan_suffix}", app.config.media_dir)),
        ),
        Line::from(vec![
            Span::styled(
                format!("{:<15}", "Quota & Usage"),
                Style::default().fg(theme::TEXT_MUTED),
            ),
            quota_span,
            Span::raw(format!("  ·  {used_files} files")),
        ]),
        Line::from(vec![
            Span::styled(
                format!("{:<15}", "Volume Disk"),
                Style::default().fg(theme::TEXT_MUTED),
            ),
            disk_span,
        ]),
        Line::from(vec![
            Span::styled(
                format!("{:<15}", "Upload Policy"),
                Style::default().fg(theme::TEXT_MUTED),
            ),
            uploads_span,
            Span::raw(format!(
                "  ·  File cap {} MiB (Prem {} MiB)  ·  {retention}",
                media.attachment_max_size_mib, media.attachment_premium_max_size_mib
            )),
        ]),
        theme::kv_line("DB Tracked", 15, Span::raw(db_label)),
    ];

    let widget = Paragraph::new(lines)
        .wrap(Wrap { trim: true })
        .block(theme::status_block(
            " Media Storage & Quotas ",
            theme::BORDER_MUTED,
        ));
    frame.render_widget(widget, area);
}

fn render_categories_table(
    frame: &mut Frame,
    area: Rect,
    app: &mut App,
    report: &crate::services::storage_service::MediaStorageReport,
    content_focused: bool,
) {
    let focused = content_focused && app.storage_focus == StorageFocus::Categories;
    let total = report.total_bytes.max(1) as f64;
    let table_rows: Vec<Row> = report
        .categories
        .iter()
        .map(|cat| {
            let pct = if report.total_bytes > 0 {
                (cat.bytes as f64 / total) * 100.0
            } else {
                0.0
            };
            Row::new([
                Cell::from(format!("{} ({})", cat.label, cat.folder)),
                Cell::from(cat.files.to_string()),
                Cell::from(format_bytes(cat.bytes)),
                Cell::from(format!("{pct:.1}%")),
            ])
        })
        .collect();

    let block = theme::panel_block(
        format!(
            " Directories ({}, {} files) ",
            format_bytes(report.total_bytes),
            report.total_files
        ),
        focused,
    );
    let inner = block.inner(area);
    let body = Rect::new(
        inner.x,
        inner.y.saturating_add(1),
        inner.width,
        inner.height.saturating_sub(1),
    );
    app.hit_map.system_storage_cats = TableHitArea { outer: area, body };

    let selected = (!report.categories.is_empty())
        .then(|| app.storage_cat_idx.min(report.categories.len() - 1));
    app.storage_cat_state.select(selected);

    let table = Table::new(
        table_rows,
        [
            Constraint::Percentage(48),
            Constraint::Percentage(15),
            Constraint::Percentage(23),
            Constraint::Percentage(14),
        ],
    )
    .header(Row::new(["Category", "Files", "Size", "Share"]).style(theme::table_header_style()))
    .block(block)
    .highlight_symbol(theme::HIGHLIGHT_SYMBOL)
    .row_highlight_style(theme::table_highlight_style(focused));
    frame.render_stateful_widget(table, area, &mut app.storage_cat_state);
    if report.categories.len() > body.height as usize {
        theme::render_scrollbar(frame, area, report.categories.len(), selected.unwrap_or(0));
    }
}

fn render_consumers_table(
    frame: &mut Frame,
    area: Rect,
    app: &mut App,
    report: &crate::services::storage_service::MediaStorageReport,
    content_focused: bool,
) {
    let focused = content_focused && app.storage_focus == StorageFocus::Consumers;
    let (title, table_rows, len): (&str, Vec<Row>, usize) = match app.storage_consumer_scope {
        ConsumerScope::Guilds => {
            let rows = report
                .top_guilds
                .iter()
                .map(|g| {
                    Row::new([
                        Cell::from(g.guild_name.clone()),
                        Cell::from(g.attachment_count.to_string()),
                        Cell::from(format_bytes(g.total_bytes)),
                    ])
                })
                .collect::<Vec<_>>();
            let n = rows.len();
            (" Top Communities [t: Users] ", rows, n)
        }
        ConsumerScope::Users => {
            let rows = report
                .top_users
                .iter()
                .map(|u| {
                    Row::new([
                        Cell::from(u.username.clone()),
                        Cell::from(u.attachment_count.to_string()),
                        Cell::from(format_bytes(u.total_bytes)),
                    ])
                })
                .collect::<Vec<_>>();
            let n = rows.len();
            (" Top Users [t: Communities] ", rows, n)
        }
    };

    let block = theme::panel_block(title, focused);
    let inner = block.inner(area);
    let body = Rect::new(
        inner.x,
        inner.y.saturating_add(1),
        inner.width,
        inner.height.saturating_sub(1),
    );
    app.hit_map.system_storage_consumers = TableHitArea { outer: area, body };

    let selected = (len > 0).then(|| app.storage_consumer_idx.min(len - 1));
    app.storage_consumer_state.select(selected);

    let col_label = match app.storage_consumer_scope {
        ConsumerScope::Guilds => "Community",
        ConsumerScope::Users => "Username",
    };

    let table = Table::new(
        table_rows,
        [
            Constraint::Percentage(52),
            Constraint::Percentage(20),
            Constraint::Percentage(28),
        ],
    )
    .header(Row::new([col_label, "Files", "Attachments"]).style(theme::table_header_style()))
    .block(block)
    .highlight_symbol(theme::HIGHLIGHT_SYMBOL)
    .row_highlight_style(theme::table_highlight_style(focused));
    frame.render_stateful_widget(table, area, &mut app.storage_consumer_state);
    if len > body.height as usize {
        theme::render_scrollbar(frame, area, len, selected.unwrap_or(0));
    }
}
