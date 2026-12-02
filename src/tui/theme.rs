use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Margin, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{
        Block, BorderType, Borders, Padding, Paragraph, Scrollbar, ScrollbarOrientation,
        ScrollbarState,
    },
};

use crate::models::serde_helpers::millis_to_iso;

pub const ACCENT: Color = Color::Rgb(56, 189, 248);
pub const ACCENT_SOFT: Color = Color::Rgb(125, 211, 252);
pub const VIOLET: Color = Color::Rgb(167, 139, 250);
pub const OK: Color = Color::Rgb(63, 185, 80);
pub const WARN: Color = Color::Rgb(210, 153, 34);
pub const DANGER: Color = Color::Rgb(248, 81, 73);

pub const TEXT_MUTED: Color = Color::Rgb(139, 148, 158);
pub const TEXT_DIM: Color = Color::Rgb(99, 108, 118);

pub const BORDER_ACTIVE: Color = ACCENT;
pub const BORDER_MUTED: Color = Color::Rgb(68, 76, 86);

pub const SEL_ACTIVE_BG: Color = Color::Rgb(30, 58, 95);
pub const SEL_INACTIVE_BG: Color = Color::Rgb(36, 41, 49);

pub const HIGHLIGHT_SYMBOL: &str = "▸ ";

pub fn panel_block<'a>(title: impl Into<Line<'a>>, focused: bool) -> Block<'a> {
    let border_color = if focused { BORDER_ACTIVE } else { BORDER_MUTED };
    let title_style = if focused {
        Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(TEXT_MUTED)
    };
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border_color))
        .padding(Padding::horizontal(1))
        .title(title)
        .title_style(title_style)
}

pub fn status_block<'a>(title: impl Into<Line<'a>>, border_color: Color) -> Block<'a> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border_color))
        .padding(Padding::horizontal(1))
        .title(title)
}

pub fn chart_block<'a>(title: impl Into<Line<'a>>, title_color: Color) -> Block<'a> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(BORDER_MUTED))
        .padding(Padding::horizontal(1))
        .title(title)
        .title_style(
            Style::default()
                .fg(title_color)
                .add_modifier(Modifier::BOLD),
        )
}

pub fn modal_block<'a>(title: impl Into<Line<'a>>, accent: Color) -> Block<'a> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(accent))
        .padding(Padding::uniform(1))
        .title(title)
        .title_style(Style::default().fg(accent).add_modifier(Modifier::BOLD))
}

pub fn table_header_style() -> Style {
    Style::default().fg(TEXT_MUTED).add_modifier(Modifier::BOLD)
}

pub fn table_highlight_style(focused: bool) -> Style {
    if focused {
        Style::default()
            .bg(SEL_ACTIVE_BG)
            .fg(Color::White)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().bg(SEL_INACTIVE_BG).fg(Color::White)
    }
}

pub fn render_scrollbar(frame: &mut Frame, area: Rect, content_len: usize, position: usize) {
    if content_len <= 1 || area.height < 3 {
        return;
    }
    let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
        .begin_symbol(None)
        .end_symbol(None)
        .track_symbol(Some("│"))
        .track_style(Style::default().fg(BORDER_MUTED))
        .thumb_symbol("┃")
        .thumb_style(Style::default().fg(TEXT_MUTED));
    let mut state = ScrollbarState::new(content_len).position(position.min(content_len - 1));
    frame.render_stateful_widget(
        scrollbar,
        area.inner(Margin {
            vertical: 1,
            horizontal: 0,
        }),
        &mut state,
    );
}

pub fn kv_line<'a>(label: &str, width: usize, value: Span<'a>) -> Line<'a> {
    Line::from(vec![
        Span::styled(format!("{label:<width$}"), Style::default().fg(TEXT_MUTED)),
        value,
    ])
}

pub fn render_inline_search(
    frame: &mut Frame,
    area: Rect,
    placeholder: &str,
    query: &str,
    active: bool,
) {
    let border_color = if active { ACCENT } else { BORDER_MUTED };
    let line = if active {
        Line::from(vec![
            Span::styled(
                " / ",
                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
            ),
            Span::raw(query.to_string()),
            Span::styled("█", Style::default().fg(ACCENT)),
        ])
    } else if !query.is_empty() {
        Line::from(vec![
            Span::styled(
                " / ",
                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
            ),
            Span::raw(query.to_string()),
            Span::styled("  (/ edit · Esc clear)", Style::default().fg(TEXT_DIM)),
        ])
    } else {
        Line::from(vec![
            Span::styled(" / ", Style::default().fg(TEXT_DIM)),
            Span::styled(placeholder.to_string(), Style::default().fg(TEXT_DIM)),
        ])
    };
    let widget = Paragraph::new(line).block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(border_color)),
    );
    frame.render_widget(widget, area);
}

pub fn build_keycap_line(items: &[(&str, &str)], max_width: u16) -> Line<'static> {
    let budget = usize::from(max_width);
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut used = 0usize;

    for (idx, (key, label)) in items.iter().enumerate() {
        let sep_w = if idx > 0 { 2 } else { 0 };
        let item_w = key.chars().count() + 3 + label.chars().count();
        if used + sep_w + item_w > budget {
            if idx + 1 < items.len() && used + sep_w + 8 <= budget {
                if idx > 0 {
                    spans.push(Span::raw("  "));
                }
                spans.push(Span::styled("[", Style::default().fg(TEXT_DIM)));
                spans.push(Span::styled(
                    "?",
                    Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
                ));
                spans.push(Span::styled("]", Style::default().fg(TEXT_DIM)));
                spans.push(Span::styled(" more", Style::default().fg(TEXT_MUTED)));
            }
            break;
        }
        if idx > 0 {
            spans.push(Span::raw("  "));
            used += 2;
        }
        spans.push(Span::styled("[", Style::default().fg(TEXT_DIM)));
        spans.push(Span::styled(
            (*key).to_string(),
            Style::default()
                .fg(ACCENT_SOFT)
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled("]", Style::default().fg(TEXT_DIM)));
        spans.push(Span::styled(
            format!(" {label}"),
            Style::default().fg(TEXT_MUTED),
        ));
        used += item_w;
    }
    Line::from(spans)
}

pub fn bounded_centered_rect(
    min_w: u16,
    max_w: u16,
    percent_w: u16,
    height: u16,
    area: Rect,
) -> Rect {
    let target_w = ((u32::from(area.width) * u32::from(percent_w)) / 100) as u16;
    let max_fit_w = area.width.saturating_sub(2).max(1);
    let clamped_w = target_w.clamp(min_w.min(max_fit_w), max_w.min(max_fit_w));
    let clamped_h = height.min(area.height.max(1));

    let vert = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(area.height.saturating_sub(clamped_h) / 2),
            Constraint::Length(clamped_h),
            Constraint::Min(0),
        ])
        .split(area);

    let left_pad = area.width.saturating_sub(clamped_w) / 2;
    let horiz = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Length(left_pad),
            Constraint::Length(clamped_w),
            Constraint::Min(0),
        ])
        .split(vert[1]);

    horiz[1]
}

pub(crate) fn short_iso(ms: u64) -> String {
    let iso = millis_to_iso(ms);
    iso.get(..16).map(|s| s.replace('T', " ")).unwrap_or(iso)
}

pub fn display_width(s: &str) -> usize {
    Span::raw(s).width()
}

pub fn format_compact_count(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 10_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_centered_rect_respects_min_max_and_screen_bounds() {
        let ultrawide = Rect::new(0, 0, 260, 60);
        let modal = bounded_centered_rect(44, 72, 60, 12, ultrawide);
        assert_eq!(modal.width, 72);
        assert_eq!(modal.height, 12);
        assert_eq!(modal.x, (260 - 72) / 2);

        let tiny = Rect::new(0, 0, 40, 14);
        let modal_tiny = bounded_centered_rect(44, 72, 60, 20, tiny);
        assert_eq!(modal_tiny.width, 38);
        assert_eq!(modal_tiny.height, 14);
    }

    #[test]
    fn keycap_line_truncates_gracefully_on_narrow_widths() {
        let items = [
            ("↑/↓", "Move"),
            ("Enter", "Inspect"),
            ("/", "Search"),
            ("x", "Delete"),
        ];
        let line = build_keycap_line(&items, 24);
        let rendered: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(rendered.chars().count() <= 24);
        assert!(rendered.contains("[↑/↓] Move"));
        assert!(!rendered.contains("Delete"));
    }
}
