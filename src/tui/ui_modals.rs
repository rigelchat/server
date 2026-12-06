use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Clear, Paragraph, Wrap},
};

use crate::tui::modals::{
    AddGuildMemberModal, CreateInviteModal, CreateUserModal, EnumSelectModal, FlagsModal,
    GUILD_FEATURE_ITEMS, GuildFeaturesModal, MemberRolesModal, ModalState, TextInputModal,
    USER_FLAG_ITEMS,
};
use crate::tui::theme;

pub fn render_modal(frame: &mut Frame, full_area: Rect, modal: &ModalState) {
    match modal {
        ModalState::Input(input) => render_input_modal(frame, full_area, input),
        ModalState::Flags(flags) => render_flags_modal(frame, full_area, flags),
        ModalState::GuildFeatures(features) => {
            render_guild_features_modal(frame, full_area, features)
        }
        ModalState::MemberRoles(roles) => render_member_roles_modal(frame, full_area, roles),
        ModalState::AddGuildMember(add) => render_add_guild_member_modal(frame, full_area, add),
        ModalState::CreateInvite(inv) => render_create_invite_modal(frame, full_area, inv),
        ModalState::EnumSelect(select) => render_enum_select_modal(frame, full_area, select),
        ModalState::CreateUser(create) => render_create_user_modal(frame, full_area, create),
        ModalState::Confirm { title, message, .. } => {
            render_confirm_modal(frame, full_area, title, message);
        }
        ModalState::Notice { title, lines } => render_notice_modal(frame, full_area, title, lines),
        ModalState::Help { scroll } => render_help_modal(frame, full_area, *scroll),
    }
}

fn render_input_modal(frame: &mut Frame, full_area: Rect, modal: &TextInputModal) {
    let est_w = 64usize;
    let desc_rows = modal.description.chars().count().max(1).div_ceil(est_w) as u16;
    let err_rows = u16::from(modal.error.is_some()) * 2;
    let height = (desc_rows + err_rows + 8).clamp(11, 18);
    let popup = theme::bounded_centered_rect(44, 76, 60, height, full_area);
    frame.render_widget(Clear, popup);

    let mut hint = if modal.is_secret() {
        "Enter Confirm · Ctrl+R Show/Hide · Ctrl+U Clear · Esc Cancel".to_string()
    } else {
        "Enter Confirm · Ctrl+U Clear · Esc Cancel".to_string()
    };
    if modal.nullable {
        hint.push_str(" (empty = clear)");
    }

    let rendered_chars: Vec<char> = if modal.is_secret() && !modal.show_secret {
        vec!['•'; modal.input.chars().count()]
    } else {
        modal.input.chars().collect()
    };

    let input_w = (popup.width.saturating_sub(9) as usize).max(8);
    let start = if modal.cursor_char >= input_w {
        modal.cursor_char + 1 - input_w
    } else {
        0
    };
    let end = (start + input_w).min(rendered_chars.len());
    let local_cursor = modal.cursor_char.saturating_sub(start).min(end - start);
    let before_cursor: String = rendered_chars[start..start + local_cursor].iter().collect();
    let after_cursor: String = rendered_chars[start + local_cursor..end].iter().collect();
    let left_marker = if start > 0 { "‹ " } else { "› " };
    let right_marker = if end < rendered_chars.len() {
        " ›"
    } else {
        ""
    };

    let mut lines = vec![
        Line::from(Span::styled(
            modal.description.as_str(),
            Style::default().fg(theme::TEXT_MUTED),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled(left_marker, Style::default().fg(theme::ACCENT)),
            Span::raw(before_cursor),
            Span::styled("█", Style::default().fg(theme::ACCENT)),
            Span::raw(after_cursor),
            Span::styled(right_marker, Style::default().fg(theme::ACCENT)),
        ]),
    ];

    if let Some(ref err) = modal.error {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            err.as_str(),
            Style::default()
                .fg(theme::DANGER)
                .add_modifier(Modifier::BOLD),
        )));
    }

    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        hint,
        Style::default().fg(theme::TEXT_DIM),
    )));

    let border_color = if modal.error.is_some() {
        theme::DANGER
    } else {
        theme::ACCENT
    };
    let widget = Paragraph::new(lines)
        .wrap(Wrap { trim: false })
        .block(theme::modal_block(
            format!(" {} ", modal.title),
            border_color,
        ));
    frame.render_widget(widget, popup);
}

fn render_flag_checklist_modal<'a>(
    frame: &mut Frame,
    full_area: Rect,
    title: String,
    error: Option<&str>,
    selected: usize,
    items: impl ExactSizeIterator<Item = (bool, &'a str, &'a str)>,
) {
    let err_rows = u16::from(error.is_some()) * 2;
    let height = (items.len() as u16 + err_rows + 7).clamp(11, 20);
    let popup = theme::bounded_centered_rect(50, 76, 68, height, full_area);
    frame.render_widget(Clear, popup);

    let mut lines: Vec<Line> = items
        .enumerate()
        .map(|(idx, (checked, name, desc))| {
            let is_selected = idx == selected;
            let box_str = if checked { "[x] " } else { "[ ] " };
            let row_style = if is_selected {
                theme::table_highlight_style(true)
            } else if checked {
                Style::default().fg(theme::OK)
            } else {
                Style::default().fg(theme::TEXT_MUTED)
            };
            Line::from(Span::styled(
                format!(" {box_str}{name} — {desc} "),
                row_style,
            ))
        })
        .collect();

    if let Some(err) = error {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            err,
            Style::default()
                .fg(theme::DANGER)
                .add_modifier(Modifier::BOLD),
        )));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "[↑/↓] Move  ·  [Space] Toggle  ·  [Enter] Save  ·  [Esc] Cancel",
        Style::default().fg(theme::TEXT_DIM),
    )));

    let widget = Paragraph::new(lines).block(theme::modal_block(title, theme::ACCENT));
    frame.render_widget(widget, popup);
}

fn render_flags_modal(frame: &mut Frame, full_area: Rect, modal: &FlagsModal) {
    render_flag_checklist_modal(
        frame,
        full_area,
        format!(" Edit Flags: {} ({}) ", modal.username, modal.user_id),
        modal.error.as_deref(),
        modal.selected,
        USER_FLAG_ITEMS
            .iter()
            .map(|(flag, name, desc)| (modal.flags.contains(*flag), *name, *desc)),
    );
}

fn render_guild_features_modal(frame: &mut Frame, full_area: Rect, modal: &GuildFeaturesModal) {
    render_flag_checklist_modal(
        frame,
        full_area,
        format!(" Edit Features: {} ({}) ", modal.guild_name, modal.guild_id),
        modal.error.as_deref(),
        modal.selected,
        GUILD_FEATURE_ITEMS
            .iter()
            .map(|(flag, name, desc)| (modal.flags.contains(*flag), *name, *desc)),
    );
}

fn render_member_roles_modal(frame: &mut Frame, full_area: Rect, modal: &MemberRolesModal) {
    let err_rows = u16::from(modal.error.is_some()) * 2;
    let visible_rows = modal.roles.len().clamp(1, 12);
    let height = (visible_rows as u16 + err_rows + 7).clamp(10, 22);
    let popup = theme::bounded_centered_rect(48, 74, 62, height, full_area);
    frame.render_widget(Clear, popup);

    let mut lines: Vec<Line> = if modal.roles.is_empty() {
        vec![Line::from(Span::styled(
            "No custom roles exist in this community (@everyone is implicit).",
            Style::default().fg(theme::TEXT_MUTED),
        ))]
    } else {
        let start = modal.selected.saturating_sub(visible_rows - 1);
        modal
            .roles
            .iter()
            .enumerate()
            .skip(start)
            .take(visible_rows)
            .map(|(idx, role)| {
                let checked = modal.assigned.contains(&role.id);
                let is_selected = idx == modal.selected;
                let box_str = if checked { "[x] " } else { "[ ] " };
                let admin_tag = if role.is_admin { " [ADMIN]" } else { "" };
                let style = if is_selected {
                    theme::table_highlight_style(true)
                } else if checked {
                    Style::default().fg(theme::OK)
                } else {
                    Style::default().fg(theme::TEXT_MUTED)
                };
                Line::from(Span::styled(
                    format!(" {box_str}@{}{admin_tag} ", role.name),
                    style,
                ))
            })
            .collect()
    };

    if let Some(ref err) = modal.error {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            err.as_str(),
            Style::default()
                .fg(theme::DANGER)
                .add_modifier(Modifier::BOLD),
        )));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "[↑/↓] Move  ·  [Space] Toggle  ·  [Enter] Save  ·  [Esc] Cancel",
        Style::default().fg(theme::TEXT_DIM),
    )));

    let border_color = if modal.error.is_some() {
        theme::DANGER
    } else {
        theme::ACCENT
    };
    let title = format!(" Member Roles: {} ({}) ", modal.username, modal.guild_name);
    let widget = Paragraph::new(lines).block(theme::modal_block(title, border_color));
    frame.render_widget(widget, popup);
}

fn render_add_guild_member_modal(frame: &mut Frame, full_area: Rect, modal: &AddGuildMemberModal) {
    let err_rows = u16::from(modal.error.is_some()) * 2;
    let popup = theme::bounded_centered_rect(48, 76, 66, (12 + err_rows).clamp(12, 18), full_area);
    frame.render_widget(Clear, popup);

    let perms_display = if !modal.create_bot_role {
        "(enable Bot Role above)".to_string()
    } else if modal.bot_role_perms.is_empty() {
        "(empty = ADMINISTRATOR 0x8)".to_string()
    } else {
        modal.bot_role_perms.clone()
    };

    let rows: [(usize, &str, String, bool); 3] = [
        (0, "User/Bot *", modal.target.clone(), true),
        (
            1,
            "Bot Role  ",
            if modal.create_bot_role {
                "[x] Create managed bot role (bots only)".to_string()
            } else {
                "[ ] Add without creating a role".to_string()
            },
            false,
        ),
        (2, "Bot Perms ", perms_display, modal.create_bot_role),
    ];

    let mut lines: Vec<Line> = vec![
        Line::from(Span::styled(
            format!(
                "Add a human user or bot to '{}' by user ID, app ID, or username.",
                modal.guild_name
            ),
            Style::default().fg(theme::TEXT_MUTED),
        )),
        Line::from(""),
    ];

    for (idx, label, value, editable) in rows {
        let active = modal.selected == idx;
        let cursor = if active && editable { "█" } else { "" };
        let style = if active {
            theme::table_highlight_style(true)
        } else {
            Style::default()
        };
        lines.push(Line::from(Span::styled(
            format!(" {label} : {value}{cursor} "),
            style,
        )));
    }

    if let Some(ref err) = modal.error {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            err.as_str(),
            Style::default()
                .fg(theme::DANGER)
                .add_modifier(Modifier::BOLD),
        )));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "↑/↓/Tab Field · Space Toggle Role · Enter Add · Esc Cancel",
        Style::default().fg(theme::TEXT_DIM),
    )));

    let border_color = if modal.error.is_some() {
        theme::DANGER
    } else {
        theme::ACCENT
    };
    let widget = Paragraph::new(lines)
        .wrap(Wrap { trim: false })
        .block(theme::modal_block(" Add Member / Bot ", border_color));
    frame.render_widget(widget, popup);
}

fn render_create_invite_modal(frame: &mut Frame, full_area: Rect, modal: &CreateInviteModal) {
    let err_rows = u16::from(modal.error.is_some()) * 2;
    let popup = theme::bounded_centered_rect(48, 76, 66, (12 + err_rows).clamp(12, 18), full_area);
    frame.render_widget(Clear, popup);

    let channel_display = if modal.channel.is_empty() {
        "(empty = first text/voice channel)".to_string()
    } else {
        modal.channel.clone()
    };
    let uses_display = if modal.max_uses.is_empty() {
        "(empty = unlimited, max 100)".to_string()
    } else {
        modal.max_uses.clone()
    };
    let age_display = if modal.max_age.is_empty() {
        "(empty = never expires; e.g. 1h, 1d, 7d)".to_string()
    } else {
        modal.max_age.clone()
    };

    let rows: [(usize, &str, String); 3] = [
        (0, "Channel ", channel_display),
        (1, "Max Uses", uses_display),
        (2, "Max Age ", age_display),
    ];

    let mut lines: Vec<Line> = vec![
        Line::from(Span::styled(
            format!("Create an invite for '{}'.", modal.guild_name),
            Style::default().fg(theme::TEXT_MUTED),
        )),
        Line::from(""),
    ];

    for (idx, label, value) in rows {
        let active = modal.selected == idx;
        let cursor = if active { "█" } else { "" };
        let style = if active {
            theme::table_highlight_style(true)
        } else {
            Style::default()
        };
        lines.push(Line::from(Span::styled(
            format!(" {label} : {value}{cursor} "),
            style,
        )));
    }

    if let Some(ref err) = modal.error {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            err.as_str(),
            Style::default()
                .fg(theme::DANGER)
                .add_modifier(Modifier::BOLD),
        )));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "↑/↓/Tab Field · Ctrl+U Clear · Enter Create · Esc Cancel",
        Style::default().fg(theme::TEXT_DIM),
    )));

    let border_color = if modal.error.is_some() {
        theme::DANGER
    } else {
        theme::ACCENT
    };
    let widget = Paragraph::new(lines)
        .wrap(Wrap { trim: false })
        .block(theme::modal_block(" Create Guild Invite ", border_color));
    frame.render_widget(widget, popup);
}

fn render_confirm_modal(frame: &mut Frame, full_area: Rect, title: &str, message: &str) {
    let msg_rows = message.chars().count().max(1).div_ceil(56) as u16;
    let height = (msg_rows + 6).clamp(8, 13);
    let popup = theme::bounded_centered_rect(44, 68, 56, height, full_area);
    frame.render_widget(Clear, popup);

    let lines = vec![
        Line::from(message.to_string()),
        Line::from(""),
        Line::from(vec![
            Span::styled(
                "[y / Enter] Confirm",
                Style::default()
                    .fg(theme::DANGER)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("   ·   ", Style::default().fg(theme::TEXT_DIM)),
            Span::styled("[n / Esc] Cancel", Style::default().fg(theme::TEXT_MUTED)),
        ]),
    ];

    let widget = Paragraph::new(lines)
        .wrap(Wrap { trim: true })
        .block(theme::modal_block(
            format!(" Confirm: {title} "),
            theme::DANGER,
        ));
    frame.render_widget(widget, popup);
}

fn render_notice_modal(frame: &mut Frame, full_area: Rect, title: &str, notice_lines: &[String]) {
    let height = (notice_lines.len() as u16 + 7).clamp(9, 18);
    let popup = theme::bounded_centered_rect(46, 76, 62, height, full_area);
    frame.render_widget(Clear, popup);

    let mut lines: Vec<Line> = notice_lines
        .iter()
        .map(|l| Line::from(l.as_str()))
        .collect();
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "[Enter / Esc] Close",
        Style::default().fg(theme::TEXT_DIM),
    )));

    let widget = Paragraph::new(lines)
        .wrap(Wrap { trim: false })
        .block(theme::modal_block(format!(" {title} "), theme::OK));
    frame.render_widget(widget, popup);
}

fn render_create_user_modal(frame: &mut Frame, full_area: Rect, modal: &CreateUserModal) {
    let err_rows = u16::from(modal.error.is_some()) * 2;
    let popup = theme::bounded_centered_rect(48, 76, 62, (15 + err_rows).clamp(15, 21), full_area);
    frame.render_widget(Clear, popup);

    let email_label = if modal.email_required && !modal.is_bot {
        "Email *  "
    } else {
        "Email    "
    };
    let email_display = if modal.is_bot {
        "(disabled for bot)".to_string()
    } else {
        modal.email.clone()
    };
    let pw_display = if modal.is_bot {
        "(disabled for bot)".to_string()
    } else if modal.password.is_empty() {
        "(empty = auto-generate)".to_string()
    } else if modal.show_password {
        modal.password.clone()
    } else {
        "•".repeat(modal.password.chars().count())
    };
    let owner_display = if !modal.is_bot {
        "(bot accounts only)".to_string()
    } else if modal.owner.is_empty() {
        "(empty = first STAFF/human)".to_string()
    } else {
        modal.owner.clone()
    };

    let rows: [(usize, &str, String, bool); 6] = [
        (0, "Username*", modal.username.clone(), true),
        (1, email_label, email_display, !modal.is_bot),
        (2, "Password ", pw_display, !modal.is_bot),
        (
            3,
            "Bot      ",
            if modal.is_bot {
                "[x] Bot account (+ application)".to_string()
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
        (5, "Owner    ", owner_display, modal.is_bot),
    ];

    let mut lines: Vec<Line> = rows
        .into_iter()
        .map(|(idx, label, value, is_text)| {
            let active = modal.selected == idx;
            let cursor = if active && is_text { "█" } else { "" };
            let style = if active {
                theme::table_highlight_style(true)
            } else {
                Style::default()
            };
            Line::from(Span::styled(format!(" {label} : {value}{cursor} "), style))
        })
        .collect();

    if let Some(ref err) = modal.error {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            err.as_str(),
            Style::default()
                .fg(theme::DANGER)
                .add_modifier(Modifier::BOLD),
        )));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "↑/↓/Tab Field · Space Toggle · Ctrl+R Show Password · Enter Create · Esc Cancel",
        Style::default().fg(theme::TEXT_DIM),
    )));

    let border_color = if modal.error.is_some() {
        theme::DANGER
    } else {
        theme::ACCENT
    };
    let widget = Paragraph::new(lines)
        .wrap(Wrap { trim: false })
        .block(theme::modal_block(" Create User Account ", border_color));
    frame.render_widget(widget, popup);
}

fn render_enum_select_modal(frame: &mut Frame, full_area: Rect, modal: &EnumSelectModal) {
    let err_rows = u16::from(modal.error.is_some()) * 2;
    let height = (modal.options.len() as u16 + err_rows + 10).clamp(11, 20);
    let popup = theme::bounded_centered_rect(44, 72, 58, height, full_area);
    frame.render_widget(Clear, popup);

    let mut lines: Vec<Line> = vec![
        Line::from(Span::styled(
            modal.description,
            Style::default().fg(theme::TEXT_MUTED),
        )),
        Line::from(""),
    ];

    for (idx, opt) in modal.options.iter().enumerate() {
        let is_selected = idx == modal.selected;
        let bullet = if is_selected { "(●) " } else { "( ) " };
        let style = if is_selected {
            theme::table_highlight_style(true)
        } else {
            Style::default().fg(Color::Reset)
        };
        lines.push(Line::from(Span::styled(format!(" {bullet}{opt} "), style)));
    }

    if let Some(ref err) = modal.error {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            err.as_str(),
            Style::default()
                .fg(theme::DANGER)
                .add_modifier(Modifier::BOLD),
        )));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "[↑/↓] Choose  ·  [Enter/Space] Apply  ·  [Esc] Cancel",
        Style::default().fg(theme::TEXT_DIM),
    )));

    let border_color = if modal.error.is_some() {
        theme::DANGER
    } else {
        theme::ACCENT
    };
    let widget = Paragraph::new(lines)
        .wrap(Wrap { trim: false })
        .block(theme::modal_block(
            format!(" Select {} ({}) ", modal.label, modal.key),
            border_color,
        ));
    frame.render_widget(widget, popup);
}

fn render_help_modal(frame: &mut Frame, full_area: Rect, scroll: u16) {
    let section_style = Style::default()
        .fg(theme::ACCENT)
        .add_modifier(Modifier::BOLD);
    let lines = vec![
        Line::from(Span::styled("Global & Mouse", section_style)),
        Line::from("  1..6 / Tab / Shift+Tab : Switch tabs (or click tab bar)"),
        Line::from("  Mouse click / wheel    : Focus panes, select rows, scroll tables"),
        Line::from("  r / ? / q              : Refresh all  ·  Help  ·  Quit"),
        Line::from(""),
        Line::from(Span::styled("Tabs", section_style)),
        Line::from("  Overview : ←/→ Focus Alerts/Recent  ·  Enter Act/Open"),
        Line::from("             p Pending Guilds  ·  u Users  ·  s Settings  ·  m Maintenance"),
        Line::from("  Monitor  : Space Pause/Resume live sampling"),
        Line::from("  Settings : ←/→ Pane  ·  / Live Search  ·  Enter/Space Edit  ·  d Reset"),
        Line::from("  Users    : ←/→ Pane  ·  < > or [ ] Sub-tab  ·  / Search  ·  t Filter Type"),
        Line::from(
            "             s Sort  ·  PgUp/PgDn Page  ·  n New User/Bot  ·  f Flags  ·  p Password/Token",
        ),
        Line::from(
            "             b Bot Public  ·  v Verify  ·  P Premium  ·  c Clear  ·  o Logout  ·  x Delete",
        ),
        Line::from(
            "  Guilds   : ←/→ Pane  ·  < > or [ ] Sub-tab  ·  / Search  ·  t Filter  ·  p Pending",
        ),
        Line::from(
            "             s Sort  ·  PgUp/PgDn Page  ·  f/P Features  ·  a Approve  ·  d Deny  ·  u Unlist",
        ),
        Line::from(
            "             Members: n Add Member/Bot  ·  N Nick  ·  R Roles  ·  T Timeout  ·  B Ban ID",
        ),
        Line::from(
            "             Members: o Make Owner  ·  b Ban  ·  x Kick   |   Invites: n New  ·  x Revoke",
        ),
        Line::from(
            "  System   : ←/→ Pane  ·  < > or [ ] Section or Table  ·  ↑/↓/PgUp/PgDn Scroll",
        ),
        Line::from(
            "             Updates: c Check  ·  p Pre-releases  ·  a Auto-Install  ·  u Install",
        ),
        Line::from(
            "             Database: s Purge Sessions  ·  i Purge Invites  ·  e Reset Twemoji",
        ),
        Line::from(
            "             Storage : t Guilds/Users  ·  p Purge Old  ·  w Clean Tmp  ·  x Purge Row",
        ),
        Line::from(
            "             Service: c Status  ·  i Install  ·  u Uninstall  ·  s Start  ·  t Stop  ·  x Restart",
        ),
        Line::from(""),
        Line::from(Span::styled(
            "[↑/↓] Scroll  ·  [Esc / Enter / ?] Close",
            Style::default().fg(theme::TEXT_DIM),
        )),
    ];
    let height = (lines.len() as u16 + 4).min(full_area.height);
    let popup = theme::bounded_centered_rect(54, 86, 78, height, full_area);
    frame.render_widget(Clear, popup);
    let widget = Paragraph::new(lines)
        .wrap(Wrap { trim: false })
        .scroll((scroll, 0))
        .block(theme::modal_block(
            " Keyboard & Mouse Shortcuts ",
            theme::ACCENT,
        ));
    frame.render_widget(widget, popup);
}
