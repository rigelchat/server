use ratatui::crossterm::event::{KeyCode, KeyModifiers};

use crate::services::admin::{self, live_sync::AdminSyncEvent, system::format_bytes};
use crate::services::startup_service::{self, ScopeChoice};
use crate::services::{storage_service, updater_service};
use crate::tui::app::{App, AppEvent};
use crate::tui::modals::{ConfirmAction, InputPurpose, ModalState, TextInputModal};
use crate::tui::theme;

impl App {
    pub async fn handle_modal_key(&mut self, code: KeyCode, modifiers: KeyModifiers) {
        match self.modal.take() {
            Some(ModalState::Flags(mut flags_modal)) => match code {
                KeyCode::Esc => self.set_ok("Flag edit cancelled."),
                KeyCode::Up | KeyCode::Char('k') => {
                    flags_modal.move_up();
                    self.modal = Some(ModalState::Flags(flags_modal));
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    flags_modal.move_down();
                    self.modal = Some(ModalState::Flags(flags_modal));
                }
                KeyCode::Char(' ') => {
                    flags_modal.toggle_selected();
                    self.modal = Some(ModalState::Flags(flags_modal));
                }
                KeyCode::Enter => {
                    match admin::users::update_user_flags(
                        &self.db,
                        &flags_modal.user_id,
                        flags_modal.flags,
                    )
                    .await
                    {
                        Ok(_) => {
                            self.live_sync.notify(AdminSyncEvent::RefreshUser {
                                user_id: flags_modal.user_id,
                            });
                            self.reload_users().await;
                            self.set_ok(format!("Updated flags for '{}'.", flags_modal.username));
                        }
                        Err(err) => {
                            let msg = format!("Failed to update flags: {err}");
                            self.set_err(&msg);
                            flags_modal.error = Some(msg);
                            self.modal = Some(ModalState::Flags(flags_modal));
                        }
                    }
                }
                _ => {
                    self.modal = Some(ModalState::Flags(flags_modal));
                }
            },
            Some(ModalState::GuildFeatures(mut gf_modal)) => match code {
                KeyCode::Esc => self.set_ok("Guild features edit cancelled."),
                KeyCode::Up | KeyCode::Char('k') => {
                    gf_modal.move_up();
                    self.modal = Some(ModalState::GuildFeatures(gf_modal));
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    gf_modal.move_down();
                    self.modal = Some(ModalState::GuildFeatures(gf_modal));
                }
                KeyCode::Char(' ') => {
                    gf_modal.toggle_selected();
                    self.modal = Some(ModalState::GuildFeatures(gf_modal));
                }
                KeyCode::Enter => {
                    match admin::guilds::update_guild_feature_flags(
                        &self.db,
                        &gf_modal.guild_id,
                        gf_modal.flags,
                    )
                    .await
                    {
                        Ok(_) => {
                            self.live_sync.notify(AdminSyncEvent::GuildUpdated {
                                guild_id: gf_modal.guild_id,
                            });
                            self.reload_guilds_and_discovery().await;
                            self.set_ok(format!(
                                "Updated perk features for '{}'.",
                                gf_modal.guild_name
                            ));
                        }
                        Err(err) => {
                            let msg = format!("Failed to update features: {err}");
                            self.set_err(&msg);
                            gf_modal.error = Some(msg);
                            self.modal = Some(ModalState::GuildFeatures(gf_modal));
                        }
                    }
                }
                _ => {
                    self.modal = Some(ModalState::GuildFeatures(gf_modal));
                }
            },
            Some(ModalState::MemberRoles(mut roles_modal)) => match code {
                KeyCode::Esc => self.set_ok("Member roles edit cancelled."),
                KeyCode::Up | KeyCode::Char('k') => {
                    roles_modal.move_up();
                    self.modal = Some(ModalState::MemberRoles(roles_modal));
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    roles_modal.move_down();
                    self.modal = Some(ModalState::MemberRoles(roles_modal));
                }
                KeyCode::Char(' ') => {
                    roles_modal.toggle_selected();
                    self.modal = Some(ModalState::MemberRoles(roles_modal));
                }
                KeyCode::Enter => {
                    let selected_ids = roles_modal.selected_role_ids();
                    match admin::guilds::update_member_roles(
                        &self.db,
                        &roles_modal.guild_id,
                        &roles_modal.user_id,
                        &selected_ids,
                    )
                    .await
                    {
                        Ok(_) => {
                            self.live_sync.notify(AdminSyncEvent::GuildMemberUpdated {
                                guild_id: roles_modal.guild_id,
                                user_id: roles_modal.user_id,
                            });
                            self.reload_guilds_and_discovery().await;
                            self.set_ok(format!("Updated roles for '{}'.", roles_modal.username));
                        }
                        Err(err) => {
                            let msg = format!("Failed to update roles: {err}");
                            self.set_err(&msg);
                            roles_modal.error = Some(msg);
                            self.modal = Some(ModalState::MemberRoles(roles_modal));
                        }
                    }
                }
                _ => {
                    self.modal = Some(ModalState::MemberRoles(roles_modal));
                }
            },
            Some(ModalState::AddGuildMember(mut add_modal)) => match code {
                KeyCode::Esc => self.set_ok("Add member cancelled."),
                KeyCode::Up | KeyCode::BackTab => {
                    add_modal.move_up();
                    self.modal = Some(ModalState::AddGuildMember(add_modal));
                }
                KeyCode::Down | KeyCode::Tab => {
                    add_modal.move_down();
                    self.modal = Some(ModalState::AddGuildMember(add_modal));
                }
                KeyCode::Char(' ') if !add_modal.is_text_field() => {
                    add_modal.toggle_current();
                    self.modal = Some(ModalState::AddGuildMember(add_modal));
                }
                KeyCode::Backspace if add_modal.is_text_field() => {
                    add_modal.backspace();
                    self.modal = Some(ModalState::AddGuildMember(add_modal));
                }
                KeyCode::Char('u')
                    if add_modal.is_text_field() && modifiers.contains(KeyModifiers::CONTROL) =>
                {
                    add_modal.clear_field();
                    self.modal = Some(ModalState::AddGuildMember(add_modal));
                }
                KeyCode::Char(ch)
                    if add_modal.is_text_field()
                        && !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                {
                    add_modal.insert_char(ch);
                    self.modal = Some(ModalState::AddGuildMember(add_modal));
                }
                KeyCode::Enter => {
                    let perms = match add_modal.parse_bot_role_perms() {
                        Ok(p) => p,
                        Err(msg) => {
                            self.set_err(&msg);
                            add_modal.error = Some(msg);
                            self.modal = Some(ModalState::AddGuildMember(add_modal));
                            return;
                        }
                    };
                    match admin::guilds::add_member_or_bot(
                        &self.db,
                        &self.store,
                        &add_modal.guild_id,
                        &add_modal.target,
                        perms,
                    )
                    .await
                    {
                        Ok(added) => {
                            if added.created_role_id.is_some() {
                                self.live_sync.notify(AdminSyncEvent::GuildRolesUpdated {
                                    guild_id: add_modal.guild_id.clone(),
                                });
                            }
                            self.live_sync.notify(AdminSyncEvent::GuildMemberAdded {
                                guild_id: add_modal.guild_id,
                                user_id: added.user_id,
                            });
                            self.reload_guilds_and_discovery().await;
                            self.reload_users().await;
                            self.spawn_stats_refresh();
                            let kind = if added.is_bot { "bot" } else { "user" };
                            self.set_ok(format!(
                                "Added {kind} '{}' to '{}'.",
                                added.username, add_modal.guild_name
                            ));
                        }
                        Err(err) => {
                            let msg = err.to_string();
                            self.set_err(&msg);
                            add_modal.error = Some(msg);
                            self.modal = Some(ModalState::AddGuildMember(add_modal));
                        }
                    }
                }
                _ => {
                    self.modal = Some(ModalState::AddGuildMember(add_modal));
                }
            },
            Some(ModalState::CreateInvite(mut inv_modal)) => match code {
                KeyCode::Esc => self.set_ok("Invite creation cancelled."),
                KeyCode::Up | KeyCode::BackTab => {
                    inv_modal.move_up();
                    self.modal = Some(ModalState::CreateInvite(inv_modal));
                }
                KeyCode::Down | KeyCode::Tab => {
                    inv_modal.move_down();
                    self.modal = Some(ModalState::CreateInvite(inv_modal));
                }
                KeyCode::Backspace => {
                    inv_modal.backspace();
                    self.modal = Some(ModalState::CreateInvite(inv_modal));
                }
                KeyCode::Char('u') if modifiers.contains(KeyModifiers::CONTROL) => {
                    inv_modal.clear_field();
                    self.modal = Some(ModalState::CreateInvite(inv_modal));
                }
                KeyCode::Char(ch)
                    if !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                {
                    inv_modal.insert_char(ch);
                    self.modal = Some(ModalState::CreateInvite(inv_modal));
                }
                KeyCode::Enter => {
                    let max_uses = match inv_modal.parse_max_uses() {
                        Ok(v) => v,
                        Err(msg) => {
                            self.set_err(&msg);
                            inv_modal.error = Some(msg);
                            self.modal = Some(ModalState::CreateInvite(inv_modal));
                            return;
                        }
                    };
                    let max_age = match inv_modal.parse_max_age_secs() {
                        Ok(v) => v,
                        Err(msg) => {
                            self.set_err(&msg);
                            inv_modal.error = Some(msg);
                            self.modal = Some(ModalState::CreateInvite(inv_modal));
                            return;
                        }
                    };
                    let ch_opt = (!inv_modal.channel.trim().is_empty())
                        .then_some(inv_modal.channel.as_str());
                    match admin::guilds::create_invite(
                        &self.db,
                        &inv_modal.guild_id,
                        ch_opt,
                        max_uses,
                        max_age,
                    )
                    .await
                    {
                        Ok(created) => {
                            self.reload_guilds_and_discovery().await;
                            self.set_ok(format!(
                                "Created invite '{}' for #{}.",
                                created.code, created.channel_name
                            ));
                            let uses_label = if created.max_uses == 0 {
                                "0/∞".to_string()
                            } else {
                                format!("0/{}", created.max_uses)
                            };
                            let exp_label = created
                                .expires_at
                                .map(theme::short_iso)
                                .unwrap_or_else(|| "never".to_string());
                            self.modal = Some(ModalState::Notice {
                                title: format!("Invite Created: {}", created.code),
                                lines: vec![
                                    format!("Code    : {}", created.code),
                                    format!("Channel : #{}", created.channel_name),
                                    format!("Uses    : {uses_label}"),
                                    format!("Expires : {exp_label}"),
                                ],
                            });
                        }
                        Err(err) => {
                            let msg = err.to_string();
                            self.set_err(&msg);
                            inv_modal.error = Some(msg);
                            self.modal = Some(ModalState::CreateInvite(inv_modal));
                        }
                    }
                }
                _ => {
                    self.modal = Some(ModalState::CreateInvite(inv_modal));
                }
            },
            Some(ModalState::Notice { title, lines }) => {
                if !matches!(code, KeyCode::Enter | KeyCode::Esc | KeyCode::Char(' ')) {
                    self.modal = Some(ModalState::Notice { title, lines });
                }
            }
            Some(ModalState::EnumSelect(mut enum_modal)) => match code {
                KeyCode::Esc => self.set_ok("Selection cancelled."),
                KeyCode::Up | KeyCode::Char('k') => {
                    enum_modal.move_up();
                    self.modal = Some(ModalState::EnumSelect(enum_modal));
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    enum_modal.move_down();
                    self.modal = Some(ModalState::EnumSelect(enum_modal));
                }
                KeyCode::Enter | KeyCode::Char(' ') => {
                    let Some(val) = enum_modal.selected_value() else {
                        return;
                    };
                    match admin::settings::apply_setting_value(
                        &self.store,
                        &self.db,
                        enum_modal.key,
                        Some(val),
                    )
                    .await
                    {
                        Ok(updated) => {
                            self.settings = updated;
                            self.stats.settings_version = self.store.version();
                            self.set_ok(format!(
                                "Saved '{}' = '{val}' (settings v{}).",
                                enum_modal.key, self.stats.settings_version
                            ));
                        }
                        Err(err) => {
                            let msg = err.to_string();
                            self.set_err(&msg);
                            enum_modal.error = Some(msg);
                            self.modal = Some(ModalState::EnumSelect(enum_modal));
                        }
                    }
                }
                _ => {
                    self.modal = Some(ModalState::EnumSelect(enum_modal));
                }
            },
            Some(ModalState::CreateUser(mut create_modal)) => match code {
                KeyCode::Esc => self.set_ok("User creation cancelled."),
                KeyCode::Up | KeyCode::BackTab => {
                    create_modal.move_up();
                    self.modal = Some(ModalState::CreateUser(create_modal));
                }
                KeyCode::Down | KeyCode::Tab => {
                    create_modal.move_down();
                    self.modal = Some(ModalState::CreateUser(create_modal));
                }
                KeyCode::Char('r') if modifiers.contains(KeyModifiers::CONTROL) => {
                    create_modal.show_password = !create_modal.show_password;
                    self.modal = Some(ModalState::CreateUser(create_modal));
                }
                KeyCode::Char(' ') if !create_modal.is_text_field() => {
                    create_modal.toggle_current();
                    self.modal = Some(ModalState::CreateUser(create_modal));
                }
                KeyCode::Backspace if create_modal.is_text_field() => {
                    create_modal.backspace();
                    self.modal = Some(ModalState::CreateUser(create_modal));
                }
                KeyCode::Char('u')
                    if create_modal.is_text_field()
                        && modifiers.contains(KeyModifiers::CONTROL) =>
                {
                    create_modal.clear_field();
                    self.modal = Some(ModalState::CreateUser(create_modal));
                }
                KeyCode::Char(ch)
                    if create_modal.is_text_field()
                        && !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                {
                    create_modal.insert_char(ch);
                    self.modal = Some(ModalState::CreateUser(create_modal));
                }
                KeyCode::Enter => {
                    if create_modal.is_bot {
                        let owner_opt = (!create_modal.owner.trim().is_empty())
                            .then_some(create_modal.owner.as_str());
                        match admin::users::create_bot_application(
                            &self.db,
                            &self.config.auth_secret,
                            &create_modal.username,
                            owner_opt,
                        )
                        .await
                        {
                            Ok((tag, token, owner_name)) => {
                                self.users_page = 0;
                                self.users_idx = 0;
                                self.reload_users().await;
                                self.spawn_stats_refresh();
                                self.set_ok(format!("Created bot '{tag}'."));
                                let owner_line = owner_name
                                    .map(|o| format!("Owner     : {o}"))
                                    .unwrap_or_else(|| {
                                        "Owner     : (standalone — no human account yet)"
                                            .to_string()
                                    });
                                self.modal = Some(ModalState::Notice {
                                    title: format!("Bot Created: {tag}"),
                                    lines: vec![
                                        format!("Bot       : {tag}"),
                                        owner_line,
                                        format!("Bot Token : {token}"),
                                        String::new(),
                                        "Save this bot token now — it will not be shown again."
                                            .to_string(),
                                    ],
                                });
                            }
                            Err(err) => {
                                let msg = err.to_string();
                                self.set_err(&msg);
                                create_modal.error = Some(msg);
                                self.modal = Some(ModalState::CreateUser(create_modal));
                            }
                        }
                    } else {
                        let email_opt = (!create_modal.email.trim().is_empty())
                            .then_some(create_modal.email.as_str());
                        let pw_opt = (!create_modal.password.trim().is_empty())
                            .then_some(create_modal.password.as_str());
                        match admin::users::create_user(
                            &self.db,
                            &self.store,
                            &create_modal.username,
                            email_opt,
                            pw_opt,
                            false,
                            create_modal.is_staff,
                        )
                        .await
                        {
                            Ok((username, plain_pw)) => {
                                self.users_page = 0;
                                self.users_idx = 0;
                                self.reload_users().await;
                                self.spawn_stats_refresh();
                                self.set_ok(format!("Created user '{username}'."));
                                if let Some(pw) = plain_pw {
                                    self.modal = Some(ModalState::Notice {
                                        title: format!("User Created: {username}"),
                                        lines: vec![
                                            format!("Username : {username}"),
                                            format!("Password : {pw}"),
                                            String::new(),
                                            "Save this password now — it will not be shown again."
                                                .to_string(),
                                        ],
                                    });
                                }
                            }
                            Err(err) => {
                                let msg = err.to_string();
                                self.set_err(&msg);
                                create_modal.error = Some(msg);
                                self.modal = Some(ModalState::CreateUser(create_modal));
                            }
                        }
                    }
                }
                _ => {
                    self.modal = Some(ModalState::CreateUser(create_modal));
                }
            },
            Some(ModalState::Help { mut scroll }) => match code {
                KeyCode::Esc | KeyCode::Enter | KeyCode::Char('?' | 'q' | ' ') => {}
                KeyCode::Up | KeyCode::Char('k') => {
                    scroll = scroll.saturating_sub(1);
                    self.modal = Some(ModalState::Help { scroll });
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    scroll = scroll.saturating_add(1).min(25);
                    self.modal = Some(ModalState::Help { scroll });
                }
                KeyCode::PageUp => {
                    scroll = scroll.saturating_sub(5);
                    self.modal = Some(ModalState::Help { scroll });
                }
                KeyCode::PageDown => {
                    scroll = scroll.saturating_add(5).min(25);
                    self.modal = Some(ModalState::Help { scroll });
                }
                _ => {
                    self.modal = Some(ModalState::Help { scroll });
                }
            },
            Some(ModalState::Confirm {
                action,
                title,
                message,
            }) => match code {
                KeyCode::Char('y' | 'Y') | KeyCode::Enter => {
                    self.execute_confirm_action(action).await;
                }
                KeyCode::Char('n' | 'N') | KeyCode::Esc => {
                    self.set_ok("Action cancelled.");
                }
                _ => {
                    self.modal = Some(ModalState::Confirm {
                        action,
                        title,
                        message,
                    });
                }
            },
            Some(ModalState::Input(mut input_modal)) => match code {
                KeyCode::Esc => self.set_ok("Input cancelled."),
                KeyCode::Enter => self.submit_input_modal(input_modal).await,
                KeyCode::Char('r')
                    if input_modal.is_secret() && modifiers.contains(KeyModifiers::CONTROL) =>
                {
                    input_modal.show_secret = !input_modal.show_secret;
                    self.modal = Some(ModalState::Input(input_modal));
                }
                KeyCode::Backspace => {
                    input_modal.backspace();
                    self.modal = Some(ModalState::Input(input_modal));
                }
                KeyCode::Delete => {
                    input_modal.delete();
                    self.modal = Some(ModalState::Input(input_modal));
                }
                KeyCode::Left => {
                    input_modal.move_left();
                    self.modal = Some(ModalState::Input(input_modal));
                }
                KeyCode::Right => {
                    input_modal.move_right();
                    self.modal = Some(ModalState::Input(input_modal));
                }
                KeyCode::Home => {
                    input_modal.move_home();
                    self.modal = Some(ModalState::Input(input_modal));
                }
                KeyCode::End => {
                    input_modal.move_end();
                    self.modal = Some(ModalState::Input(input_modal));
                }
                KeyCode::Char('u') if modifiers.contains(KeyModifiers::CONTROL) => {
                    input_modal.clear();
                    self.modal = Some(ModalState::Input(input_modal));
                }
                KeyCode::Char(ch)
                    if !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                {
                    input_modal.insert_char(ch);
                    self.modal = Some(ModalState::Input(input_modal));
                }
                _ => {
                    self.modal = Some(ModalState::Input(input_modal));
                }
            },
            None => {}
        }
    }

    async fn submit_input_modal(&mut self, mut modal: TextInputModal) {
        let trimmed = modal.input.trim().to_string();
        let opt = (!trimmed.is_empty()).then_some(trimmed.as_str());

        match modal.purpose.clone() {
            InputPurpose::EditSetting { key } => {
                match admin::settings::apply_setting_value(&self.store, &self.db, key, opt).await {
                    Ok(updated) => {
                        self.settings = updated;
                        self.stats.settings_version = self.store.version();
                        if key == "branding.owner_id" {
                            self.refresh_branding_owner_name().await;
                        }
                        self.set_ok(format!(
                            "Saved '{key}' (settings v{}).",
                            self.stats.settings_version
                        ));
                    }
                    Err(err) => {
                        let msg = err.to_string();
                        self.set_err(&msg);
                        modal.error = Some(msg);
                        self.modal = Some(ModalState::Input(modal));
                    }
                }
            }
            InputPurpose::ResetPassword { user_id, username } => {
                match admin::users::reset_user_password(&self.db, &user_id, opt).await {
                    Ok(new_pw) => {
                        self.live_sync
                            .notify(AdminSyncEvent::CloseUserSessions { user_id });
                        self.reload_users().await;
                        self.spawn_stats_refresh();
                        self.set_ok(format!(
                            "Password reset for '{username}' (sessions revoked)."
                        ));
                        self.modal = Some(ModalState::Notice {
                            title: format!("Password Reset: {username}"),
                            lines: vec![
                                format!("New Password : {new_pw}"),
                                String::new(),
                                "All active sessions for this user have been revoked.".to_string(),
                                "Save this password now — it will not be shown again.".to_string(),
                            ],
                        });
                    }
                    Err(err) => {
                        let msg = err.to_string();
                        self.set_err(&msg);
                        modal.error = Some(msg);
                        self.modal = Some(ModalState::Input(modal));
                    }
                }
            }
            InputPurpose::RejectDiscovery { guild_id } => {
                match admin::guilds::reject_discovery(&self.db, &guild_id, opt).await {
                    Ok(()) => {
                        self.live_sync
                            .notify(AdminSyncEvent::GuildUpdated { guild_id });
                        self.reload_guilds_and_discovery().await;
                        self.spawn_stats_refresh();
                        self.set_ok("Rejected discovery application.");
                    }
                    Err(err) => self.set_err(format!("Reject failed: {err}")),
                }
            }
            InputPurpose::RemoveDiscovery { guild_id } => {
                match admin::guilds::remove_discovery(&self.db, &guild_id, opt).await {
                    Ok(()) => {
                        self.live_sync
                            .notify(AdminSyncEvent::GuildUpdated { guild_id });
                        self.reload_guilds_and_discovery().await;
                        self.spawn_stats_refresh();
                        self.set_ok("Removed guild from discovery.");
                    }
                    Err(err) => self.set_err(format!("Remove failed: {err}")),
                }
            }
            InputPurpose::BanGuildMember {
                guild_id,
                user_id,
                username,
            } => match admin::guilds::ban_member(
                &self.db,
                &self.config.media_dir,
                &guild_id,
                &user_id,
                opt,
            )
            .await
            {
                Ok(()) => {
                    self.live_sync.notify(AdminSyncEvent::GuildMemberRemoved {
                        guild_id: guild_id.clone(),
                        user_id: user_id.clone(),
                    });
                    self.live_sync.notify(AdminSyncEvent::GuildBanUpdated {
                        guild_id,
                        user_id,
                        banned: true,
                    });
                    self.live_sync.notify(AdminSyncEvent::RefreshStorageStats);
                    self.reload_guilds_and_discovery().await;
                    self.spawn_storage_report_load();
                    self.set_ok(format!("Banned '{username}'."));
                }
                Err(err) => self.set_err(format!("Ban failed: {err}")),
            },
            InputPurpose::BanUserById {
                guild_id,
                guild_name,
            } => {
                let Some((raw_uid, raw_reason)) = opt.map(|s| {
                    s.split_once(char::is_whitespace)
                        .map_or((s, None), |(u, r)| (u.trim(), Some(r.trim())))
                }) else {
                    let msg = "User ID is required.".to_string();
                    self.set_err(&msg);
                    modal.error = Some(msg);
                    self.modal = Some(ModalState::Input(modal));
                    return;
                };
                match admin::guilds::ban_member(
                    &self.db,
                    &self.config.media_dir,
                    &guild_id,
                    raw_uid,
                    raw_reason,
                )
                .await
                {
                    Ok(()) => {
                        let uid = raw_uid.to_string();
                        self.live_sync.notify(AdminSyncEvent::GuildMemberRemoved {
                            guild_id: guild_id.clone(),
                            user_id: uid.clone(),
                        });
                        self.live_sync.notify(AdminSyncEvent::GuildBanUpdated {
                            guild_id,
                            user_id: uid,
                            banned: true,
                        });
                        self.live_sync.notify(AdminSyncEvent::RefreshStorageStats);
                        self.reload_guilds_and_discovery().await;
                        self.spawn_storage_report_load();
                        self.set_ok(format!("Banned user '{raw_uid}' from '{guild_name}'."));
                    }
                    Err(err) => {
                        let msg = err.to_string();
                        self.set_err(&msg);
                        modal.error = Some(msg);
                        self.modal = Some(ModalState::Input(modal));
                    }
                }
            }
            InputPurpose::EditMemberNick {
                guild_id,
                user_id,
                username,
            } => {
                match admin::guilds::update_member_nick(&self.db, &guild_id, &user_id, opt).await {
                    Ok(next_nick) => {
                        self.live_sync
                            .notify(AdminSyncEvent::GuildMemberUpdated { guild_id, user_id });
                        self.reload_guilds_and_discovery().await;
                        match next_nick {
                            Some(n) => {
                                self.set_ok(format!("Set nickname for '{username}' to '{n}'."))
                            }
                            None => self.set_ok(format!("Cleared nickname for '{username}'.")),
                        }
                    }
                    Err(err) => {
                        let msg = err.to_string();
                        self.set_err(&msg);
                        modal.error = Some(msg);
                        self.modal = Some(ModalState::Input(modal));
                    }
                }
            }
            InputPurpose::SetMemberTimeout {
                guild_id,
                user_id,
                username,
            } => {
                let now_ms = chrono::Utc::now().timestamp_millis().max(0) as u64;
                let until_ms = match admin::guilds::parse_timeout_duration_input(&trimmed, now_ms) {
                    Ok(v) => v,
                    Err(err) => {
                        let msg = err.to_string();
                        self.set_err(&msg);
                        modal.error = Some(msg);
                        self.modal = Some(ModalState::Input(modal));
                        return;
                    }
                };
                match admin::guilds::update_member_timeout(
                    &self.db, &guild_id, &user_id, until_ms, None,
                )
                .await
                {
                    Ok(Some(ts)) => {
                        self.live_sync
                            .notify(AdminSyncEvent::GuildMemberUpdated { guild_id, user_id });
                        self.reload_guilds_and_discovery().await;
                        self.set_ok(format!(
                            "Timed out '{username}' until {}.",
                            theme::short_iso(ts)
                        ));
                    }
                    Ok(None) => {
                        self.live_sync
                            .notify(AdminSyncEvent::GuildMemberUpdated { guild_id, user_id });
                        self.reload_guilds_and_discovery().await;
                        self.set_ok(format!("Cleared timeout for '{username}'."));
                    }
                    Err(err) => {
                        let msg = err.to_string();
                        self.set_err(&msg);
                        modal.error = Some(msg);
                        self.modal = Some(ModalState::Input(modal));
                    }
                }
            }
            InputPurpose::PurgeOldAttachments => {
                let Some(days) = opt
                    .and_then(|s| s.parse::<u64>().ok())
                    .filter(|&d| (1..=3650).contains(&d))
                else {
                    let msg = "Enter an integer between 1 and 3650 days.".to_string();
                    self.set_err(&msg);
                    modal.error = Some(msg);
                    self.modal = Some(ModalState::Input(modal));
                    return;
                };
                match storage_service::purge_old_attachments(&self.db, &self.config.media_dir, days)
                    .await
                {
                    Ok((deleted, freed)) => {
                        self.live_sync.notify(AdminSyncEvent::RefreshStorageStats);
                        self.spawn_storage_report_load();
                        self.set_ok(format!(
                            "Purged {deleted} attachment(s) older than {days}d ({} freed).",
                            format_bytes(freed.bytes)
                        ));
                    }
                    Err(err) => self.set_err(format!("Purge failed: {err}")),
                }
            }
        }
    }

    async fn execute_confirm_action(&mut self, action: ConfirmAction) {
        match action {
            ConfirmAction::RevokeSingleSession {
                user_id,
                username,
                session_id,
            } => match admin::users::revoke_single_session(&self.db, &user_id, &session_id).await {
                Ok(true) => {
                    self.live_sync.notify(AdminSyncEvent::CloseAuthSession {
                        user_id,
                        session_id,
                    });
                    self.reload_users().await;
                    self.spawn_stats_refresh();
                    self.set_ok(format!("Revoked session for '{username}'."));
                }
                Ok(false) => self.set_err("Session was already removed."),
                Err(err) => self.set_err(format!("Failed to revoke session: {err}")),
            },
            ConfirmAction::RevokeUserSessions { user_id, username } => {
                match admin::users::revoke_user_sessions(&self.db, &user_id).await {
                    Ok(removed) => {
                        self.live_sync
                            .notify(AdminSyncEvent::CloseUserSessions { user_id });
                        self.reload_users().await;
                        self.spawn_stats_refresh();
                        self.set_ok(format!("Revoked {removed} session(s) for '{username}'."));
                    }
                    Err(err) => self.set_err(format!("Failed to revoke sessions: {err}")),
                }
            }
            ConfirmAction::ClearUserProfile { user_id, username } => {
                match admin::users::clear_user_profile(&self.db, &self.config.media_dir, &user_id)
                    .await
                {
                    Ok(()) => {
                        self.live_sync
                            .notify(AdminSyncEvent::RefreshUser { user_id });
                        self.live_sync.notify(AdminSyncEvent::RefreshStorageStats);
                        self.reload_users().await;
                        self.spawn_storage_report_load();
                        self.set_ok(format!("Cleared profile metadata for '{username}'."));
                    }
                    Err(err) => self.set_err(format!("Failed to clear profile: {err}")),
                }
            }
            ConfirmAction::DeleteUser { user_id, username } => {
                match admin::users::delete_user(&self.db, &self.config.media_dir, &user_id).await {
                    Ok(deleted_targets) => {
                        self.notify_deleted_user_targets(deleted_targets);
                        self.reload_users().await;
                        self.reload_guilds_and_discovery().await;
                        self.spawn_stats_refresh();
                        self.spawn_storage_report_load();
                        self.set_ok(format!("Deleted user '{username}'."));
                    }
                    Err(err) => self.set_err(format!("{err}")),
                }
            }
            ConfirmAction::ResetBotToken { user_id, username } => {
                match admin::users::reset_bot_token(&self.db, &self.config.auth_secret, &user_id)
                    .await
                {
                    Ok(token) => {
                        self.live_sync.notify(AdminSyncEvent::CloseUserSessions {
                            user_id: user_id.clone(),
                        });
                        self.reload_users().await;
                        self.spawn_stats_refresh();
                        self.set_ok(format!(
                            "Bot token reset for '{username}' (Gateway disconnected)."
                        ));
                        self.modal = Some(ModalState::Notice {
                            title: format!("Bot Token Reset: {username}"),
                            lines: vec![
                                format!("Bot Token : {token}"),
                                String::new(),
                                "Active Gateway sessions for this bot were closed.".to_string(),
                                "Save this token now — it will not be shown again.".to_string(),
                            ],
                        });
                    }
                    Err(err) => self.set_err(format!("Token reset failed: {err}")),
                }
            }
            ConfirmAction::DeleteApplication { app_id, app_name } => {
                match admin::users::delete_application(&self.db, &self.config.media_dir, &app_id)
                    .await
                {
                    Ok(deleted_targets) => {
                        self.notify_deleted_user_targets(deleted_targets);
                        self.reload_users().await;
                        self.reload_guilds_and_discovery().await;
                        self.spawn_stats_refresh();
                        self.spawn_storage_report_load();
                        self.set_ok(format!("Deleted application '{app_name}'."));
                    }
                    Err(err) => self.set_err(format!("Delete application failed: {err}")),
                }
            }
            ConfirmAction::DeleteGuild { guild_id, name } => {
                match admin::guilds::delete_guild(&self.db, &self.config.media_dir, &guild_id).await
                {
                    Ok(()) => {
                        self.live_sync
                            .notify(AdminSyncEvent::GuildDeleted { guild_id });
                        self.live_sync.notify(AdminSyncEvent::RefreshStorageStats);
                        self.reload_guilds_and_discovery().await;
                        self.spawn_stats_refresh();
                        self.spawn_storage_report_load();
                        self.set_ok(format!("Deleted community '{name}'."));
                    }
                    Err(err) => self.set_err(format!("{err}")),
                }
            }
            ConfirmAction::TransferGuildOwnership {
                guild_id,
                guild_name,
                new_owner_id,
                new_owner_name,
            } => {
                match admin::guilds::transfer_ownership(&self.db, &guild_id, &new_owner_id).await {
                    Ok(()) => {
                        self.live_sync
                            .notify(AdminSyncEvent::GuildUpdated { guild_id });
                        self.reload_guilds_and_discovery().await;
                        self.set_ok(format!(
                            "Transferred ownership of '{guild_name}' to '{new_owner_name}'."
                        ));
                    }
                    Err(err) => self.set_err(format!("Transfer failed: {err}")),
                }
            }
            ConfirmAction::KickGuildMember {
                guild_id,
                user_id,
                username,
            } => match admin::guilds::kick_member(
                &self.db,
                &self.config.media_dir,
                &guild_id,
                &user_id,
            )
            .await
            {
                Ok(()) => {
                    self.live_sync
                        .notify(AdminSyncEvent::GuildMemberRemoved { guild_id, user_id });
                    self.live_sync.notify(AdminSyncEvent::RefreshStorageStats);
                    self.reload_guilds_and_discovery().await;
                    self.spawn_storage_report_load();
                    self.set_ok(format!("Kicked '{username}'."));
                }
                Err(err) => self.set_err(format!("Kick failed: {err}")),
            },
            ConfirmAction::UnbanGuildUser {
                guild_id,
                user_id,
                username,
            } => match admin::guilds::unban_user(&self.db, &guild_id, &user_id).await {
                Ok(true) => {
                    self.live_sync.notify(AdminSyncEvent::GuildBanUpdated {
                        guild_id,
                        user_id,
                        banned: false,
                    });
                    self.reload_guilds_and_discovery().await;
                    self.set_ok(format!("Unbanned '{username}'."));
                }
                Ok(false) => self.set_err("Ban entry was already removed."),
                Err(err) => self.set_err(format!("Unban failed: {err}")),
            },
            ConfirmAction::RevokeGuildInvite { guild_id, code } => {
                match admin::guilds::revoke_invite(&self.db, &guild_id, &code).await {
                    Ok(true) => {
                        self.reload_guilds_and_discovery().await;
                        self.set_ok(format!("Revoked invite '{code}'."));
                    }
                    Ok(false) => self.set_err("Invite was already removed."),
                    Err(err) => self.set_err(format!("Revoke failed: {err}")),
                }
            }
            ConfirmAction::DeleteGuildChannel {
                guild_id,
                channel_id,
                channel_name,
            } => {
                match admin::guilds::delete_channel(
                    &self.db,
                    &self.config.media_dir,
                    &guild_id,
                    &channel_id,
                )
                .await
                {
                    Ok(true) => {
                        self.live_sync.notify(AdminSyncEvent::ChannelDeleted {
                            guild_id,
                            channel_id,
                        });
                        self.live_sync.notify(AdminSyncEvent::RefreshStorageStats);
                        self.reload_guilds_and_discovery().await;
                        self.spawn_stats_refresh();
                        self.spawn_storage_report_load();
                        self.set_ok(format!("Deleted channel '#{channel_name}'."));
                    }
                    Ok(false) => self.set_err("Channel was already deleted."),
                    Err(err) => self.set_err(format!("Delete failed: {err}")),
                }
            }
            ConfirmAction::ResetSetting { key, label } => {
                match admin::settings::reset_setting_to_default(&self.store, &self.db, key).await {
                    Ok(updated) => {
                        self.settings = updated;
                        self.stats.settings_version = self.store.version();
                        if key == "branding.owner_id" {
                            self.refresh_branding_owner_name().await;
                        }
                        self.set_ok(format!(
                            "Reset '{label}' to default (settings v{}).",
                            self.stats.settings_version
                        ));
                    }
                    Err(err) => self.set_err(format!("Reset failed: {err}")),
                }
            }
            ConfirmAction::PurgeExpiredSessions => {
                match admin::cleanup_expired_sessions(&self.db).await {
                    Ok(removed) => {
                        self.spawn_stats_refresh();
                        self.spawn_system_snapshot_load();
                        self.set_ok(format!("Purged {removed} expired session(s)."));
                    }
                    Err(err) => self.set_err(format!("Session cleanup failed: {err}")),
                }
            }
            ConfirmAction::PurgeExpiredInvites => {
                match admin::system::cleanup_expired_invites(&self.db).await {
                    Ok(removed) => {
                        self.spawn_system_snapshot_load();
                        self.set_ok(format!("Purged {removed} expired/exhausted invite(s)."));
                    }
                    Err(err) => self.set_err(format!("Invite cleanup failed: {err}")),
                }
            }
            ConfirmAction::PurgeMediaTmp => {
                match storage_service::purge_stale_tmp(&self.config.media_dir, 3600).await {
                    Ok(freed) => {
                        self.live_sync.notify(AdminSyncEvent::RefreshStorageStats);
                        self.spawn_storage_report_load();
                        self.set_ok(format!(
                            "Removed {} stale tmp file(s) ({} freed).",
                            freed.files,
                            format_bytes(freed.bytes)
                        ));
                    }
                    Err(err) => self.set_err(format!("Tmp cleanup failed: {err}")),
                }
            }
            ConfirmAction::PurgeGuildAttachments { guild_id, name } => {
                match storage_service::purge_guild_attachments(
                    &self.db,
                    &self.config.media_dir,
                    &guild_id,
                )
                .await
                {
                    Ok((deleted, freed)) => {
                        self.live_sync.notify(AdminSyncEvent::RefreshStorageStats);
                        self.spawn_storage_report_load();
                        self.set_ok(format!(
                            "Purged {deleted} attachment(s) from '{name}' ({} freed).",
                            format_bytes(freed.bytes)
                        ));
                    }
                    Err(err) => self.set_err(format!("Purge failed: {err}")),
                }
            }
            ConfirmAction::PurgeUserAttachments { user_id, username } => {
                match storage_service::purge_user_attachments(
                    &self.db,
                    &self.config.media_dir,
                    &user_id,
                )
                .await
                {
                    Ok((deleted, freed)) => {
                        self.live_sync.notify(AdminSyncEvent::RefreshStorageStats);
                        self.spawn_storage_report_load();
                        self.set_ok(format!(
                            "Purged {deleted} attachment(s) for '{username}' ({} freed).",
                            format_bytes(freed.bytes)
                        ));
                    }
                    Err(err) => self.set_err(format!("Purge failed: {err}")),
                }
            }
            ConfirmAction::PurgeChannelAttachments {
                guild_id,
                channel_id,
                channel_name,
            } => {
                match storage_service::purge_channel_attachments(
                    &self.db,
                    &self.config.media_dir,
                    &guild_id,
                    &channel_id,
                )
                .await
                {
                    Ok((deleted, freed)) => {
                        self.live_sync.notify(AdminSyncEvent::RefreshStorageStats);
                        self.spawn_storage_report_load();
                        self.set_ok(format!(
                            "Purged {deleted} attachment(s) from '#{channel_name}' ({} freed).",
                            format_bytes(freed.bytes)
                        ));
                    }
                    Err(err) => self.set_err(format!("Purge failed: {err}")),
                }
            }
            ConfirmAction::ResetEmojiCache => match admin::system::reset_emoji_cache_marker() {
                Ok(true) => {
                    self.spawn_system_snapshot_load();
                    self.set_ok(
                        "Removed static/emoji/.ready. Restart rigel-server to re-sync SVGs.",
                    );
                }
                Ok(false) => self.set_ok("Twemoji marker was already absent."),
                Err(err) => self.set_err(err),
            },
            ConfirmAction::InstallUpdate => {
                let Some(release) = self.update_check.as_ref().map(|c| c.release.clone()) else {
                    self.set_err("No release metadata available.");
                    return;
                };
                self.update_installing = true;
                let tag_name = release.tag_name.clone();
                self.set_ok(format!(
                    "Downloading & verifying {tag_name} in background..."
                ));
                let tx = self.event_tx.clone();
                tokio::spawn(async move {
                    let result = updater_service::apply_update(&release).await;
                    let _ = tx.send(AppEvent::UpdateApplied { tag_name, result });
                });
            }
            ConfirmAction::InstallService => {
                if self.service_in_flight {
                    self.set_err("A service command is already running.");
                    return;
                }
                self.service_in_flight = true;
                self.set_ok("Installing OS startup service...");
                let tx = self.event_tx.clone();
                tokio::spawn(async move {
                    let result = tokio::task::spawn_blocking(|| {
                        startup_service::install_startup(ScopeChoice::Auto, None, false)
                    })
                    .await
                    .unwrap_or_else(|e| Err(format!("Service install worker failed: {e}")));
                    let _ = tx.send(AppEvent::ServiceSetupFinished {
                        installed: true,
                        result,
                    });
                });
            }
            ConfirmAction::UninstallService => {
                if self.service_in_flight {
                    self.set_err("A service command is already running.");
                    return;
                }
                self.service_in_flight = true;
                self.set_ok("Uninstalling OS startup service...");
                let tx = self.event_tx.clone();
                tokio::spawn(async move {
                    let result = tokio::task::spawn_blocking(|| {
                        startup_service::uninstall_startup(ScopeChoice::Auto)
                    })
                    .await
                    .unwrap_or_else(|e| Err(format!("Service uninstall worker failed: {e}")));
                    let _ = tx.send(AppEvent::ServiceSetupFinished {
                        installed: false,
                        result,
                    });
                });
            }
            ConfirmAction::ControlService { action } => {
                self.set_ok(format!("Executing service {}...", action.verb()));
                self.spawn_service_action(action);
            }
        }
    }

    fn notify_deleted_user_targets(
        &self,
        deleted_targets: Vec<crate::services::member_service::DeletedUserTarget>,
    ) {
        for target in deleted_targets {
            for (guild_id, _) in target.guild_removals {
                self.live_sync.notify(AdminSyncEvent::GuildMemberRemoved {
                    guild_id,
                    user_id: target.user_id.clone(),
                });
            }
            self.live_sync.notify(AdminSyncEvent::CloseUserSessions {
                user_id: target.user_id,
            });
        }
        self.live_sync.notify(AdminSyncEvent::RefreshStorageStats);
    }
}
