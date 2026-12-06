use ratatui::crossterm::event::KeyCode;

use crate::services::admin::{
    self, guilds::GuildFilter, live_sync::AdminSyncEvent, users::UserFilter,
};
use crate::settings::LoginMode;
use crate::tui::app::{
    App, GUILDS_PAGE_SIZE, GuildDetailTab, GuildsFocus, USERS_PAGE_SIZE, UserDetailTab, UsersFocus,
};
use crate::tui::modals::{
    AddGuildMemberModal, ConfirmAction, CreateInviteModal, CreateUserModal, FlagsModal,
    GuildFeaturesModal, InputPurpose, MemberRolesModal, ModalState, TextInputModal,
};

impl App {
    pub async fn reload_users(&mut self) {
        let search = (!self.users_search.is_empty()).then_some(self.users_search.as_str());
        let offset = self.users_page.saturating_mul(USERS_PAGE_SIZE);
        match admin::users::list_users_page(
            &self.db,
            search,
            self.users_filter,
            self.users_sort,
            USERS_PAGE_SIZE,
            offset,
        )
        .await
        {
            Ok(page) => {
                self.users_total = page.total;
                let max_page = self.users_total.saturating_sub(1) / u64::from(USERS_PAGE_SIZE);
                if u64::from(self.users_page) > max_page && self.users_page > 0 {
                    self.users_page = max_page as u32;
                    let clamped_offset = self.users_page.saturating_mul(USERS_PAGE_SIZE);
                    if let Ok(p2) = admin::users::list_users_page(
                        &self.db,
                        search,
                        self.users_filter,
                        self.users_sort,
                        USERS_PAGE_SIZE,
                        clamped_offset,
                    )
                    .await
                    {
                        self.users_total = p2.total;
                        self.users = p2.items;
                    }
                } else {
                    self.users = page.items;
                }
                if self.users.is_empty() {
                    self.users_idx = 0;
                    self.user_snapshot = None;
                } else {
                    if self.users_idx >= self.users.len() {
                        self.users_idx = self.users.len() - 1;
                    }
                    self.spawn_user_snapshot_load();
                }
            }
            Err(err) => self.set_err(format!("Failed to load users: {err}")),
        }
    }

    pub fn current_user_subtab_len(&self) -> usize {
        let Some(ref snap) = self.user_snapshot else {
            return 0;
        };
        match self.user_detail_tab {
            UserDetailTab::Profile => 0,
            UserDetailTab::Sessions => snap.sessions.len(),
            UserDetailTab::Guilds => snap.guilds.len(),
            UserDetailTab::Apps => {
                if !snap.owned_applications.is_empty() {
                    snap.owned_applications.len()
                } else {
                    usize::from(snap.bot_application.is_some())
                }
            }
        }
    }

    pub async fn handle_users_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Left | KeyCode::Char('h') => {
                self.users_focus = UsersFocus::List;
            }
            KeyCode::Right | KeyCode::Char('l') => {
                self.users_focus = UsersFocus::Detail;
            }
            KeyCode::Char('[' | '<') => {
                self.user_detail_tab = self.user_detail_tab.prev();
                self.user_detail_idx = 0;
                *self.users_detail_state.offset_mut() = 0;
            }
            KeyCode::Char(']' | '>') => {
                self.user_detail_tab = self.user_detail_tab.next();
                self.user_detail_idx = 0;
                *self.users_detail_state.offset_mut() = 0;
            }
            KeyCode::Up | KeyCode::Char('k') => match self.users_focus {
                UsersFocus::List => {
                    if self.users_idx > 0 {
                        self.users_idx -= 1;
                        self.spawn_user_snapshot_load();
                    }
                }
                UsersFocus::Detail => {
                    self.user_detail_idx = self.user_detail_idx.saturating_sub(1);
                }
            },
            KeyCode::Down | KeyCode::Char('j') => match self.users_focus {
                UsersFocus::List => {
                    if self.users_idx + 1 < self.users.len() {
                        self.users_idx += 1;
                        self.spawn_user_snapshot_load();
                    }
                }
                UsersFocus::Detail => {
                    let count = self.current_user_subtab_len();
                    if self.user_detail_idx + 1 < count {
                        self.user_detail_idx += 1;
                    }
                }
            },
            KeyCode::PageDown => {
                let total_pages = self.users_total.max(1).div_ceil(u64::from(USERS_PAGE_SIZE));
                if u64::from(self.users_page) + 1 < total_pages {
                    self.users_page += 1;
                    self.users_idx = 0;
                    *self.users_list_state.offset_mut() = 0;
                    self.reload_users().await;
                }
            }
            KeyCode::PageUp => {
                if self.users_page > 0 {
                    self.users_page -= 1;
                    self.users_idx = 0;
                    *self.users_list_state.offset_mut() = 0;
                    self.reload_users().await;
                }
            }
            KeyCode::Char('/') => {
                self.users_search_buf = self.users_search.clone();
                self.users_search_active = true;
                self.users_focus = UsersFocus::List;
            }
            KeyCode::Char('t') => {
                self.users_filter = self.users_filter.next();
                self.users_page = 0;
                self.users_idx = 0;
                *self.users_list_state.offset_mut() = 0;
                self.reload_users().await;
                self.set_ok(format!("User filter: {}", self.users_filter.label()));
            }
            KeyCode::Char('s') => {
                self.users_sort = self.users_sort.next();
                self.users_page = 0;
                self.users_idx = 0;
                *self.users_list_state.offset_mut() = 0;
                self.reload_users().await;
                self.set_ok(format!("User sort: {}", self.users_sort.label()));
            }
            KeyCode::Char('n') => {
                let email_req = self.settings.auth.login_mode == LoginMode::Email;
                let owner_hint = admin::users::default_bot_owner_hint(&self.db).await;
                self.modal = Some(ModalState::CreateUser(CreateUserModal::with_owner_hint(
                    email_req, false, owner_hint,
                )));
            }
            KeyCode::Esc => {
                if self.users_focus == UsersFocus::Detail {
                    self.users_focus = UsersFocus::List;
                } else if !self.users_search.is_empty() {
                    self.users_search.clear();
                    self.users_search_buf.clear();
                    self.users_page = 0;
                    self.users_idx = 0;
                    *self.users_list_state.offset_mut() = 0;
                    self.reload_users().await;
                    self.set_ok("Cleared user search filter.");
                } else if self.users_filter != UserFilter::All {
                    self.users_filter = UserFilter::All;
                    self.users_page = 0;
                    self.users_idx = 0;
                    *self.users_list_state.offset_mut() = 0;
                    self.reload_users().await;
                    self.set_ok("User filter reset to All.");
                }
            }
            KeyCode::Enter => match self.users_focus {
                UsersFocus::List => {
                    if !self.users.is_empty() {
                        self.users_focus = UsersFocus::Detail;
                    }
                }
                UsersFocus::Detail => match self.user_detail_tab {
                    UserDetailTab::Profile => {
                        if let Some(user) = self.users.get(self.users_idx).cloned() {
                            let flags = user.flags();
                            self.modal = Some(ModalState::Flags(FlagsModal::new(
                                user.id,
                                user.username,
                                flags,
                            )));
                        }
                    }
                    UserDetailTab::Guilds => {
                        let target_guild = self.user_snapshot.as_ref().and_then(|s| {
                            s.guilds
                                .get(self.user_detail_idx)
                                .map(|g| (g.guild_id.clone(), g.guild_name.clone()))
                        });
                        if let Some((gid, gname)) = target_guild {
                            self.jump_to_guild(&gid, &gname).await;
                        }
                    }
                    UserDetailTab::Sessions => {}
                    UserDetailTab::Apps => {
                        let Some(user) = self.users.get(self.users_idx).cloned() else {
                            return;
                        };
                        let app_info = self
                            .user_snapshot
                            .as_ref()
                            .filter(|s| s.user_id == user.id)
                            .and_then(|s| {
                                if user.bot {
                                    s.bot_application.clone()
                                } else {
                                    s.owned_applications.get(self.user_detail_idx).cloned()
                                }
                            });
                        if let Some(a) = app_info {
                            if user.bot {
                                self.jump_to_user(&a.owner_id, &a.owner_username).await;
                            } else if let (Some(bid), Some(bname)) = (a.bot_user_id, a.bot_username)
                            {
                                self.jump_to_user(&bid, &bname).await;
                            } else {
                                self.set_err("This application has no active bot user.");
                            }
                        }
                    }
                },
            },
            KeyCode::Char('b') => {
                let Some(user) = self.users.get(self.users_idx).cloned() else {
                    return;
                };
                let app_info = self
                    .user_snapshot
                    .as_ref()
                    .filter(|s| s.user_id == user.id)
                    .and_then(|s| {
                        if user.bot {
                            s.bot_application.clone()
                        } else if self.user_detail_tab == UserDetailTab::Apps {
                            s.owned_applications.get(self.user_detail_idx).cloned()
                        } else {
                            None
                        }
                    });
                let Some(app_info) = app_info else {
                    self.set_err(if user.bot {
                        "No linked application found for this bot."
                    } else {
                        "Select an application in the Apps sub-tab first."
                    });
                    return;
                };
                match admin::users::toggle_bot_public(&self.db, &app_info.id).await {
                    Ok(next) => {
                        if let Some(ref mut snap) = self.user_snapshot
                            && snap.user_id == user.id
                        {
                            if let Some(ref mut bot_app) = snap.bot_application
                                && bot_app.id == app_info.id
                            {
                                bot_app.bot_public = next;
                            }
                            if let Some(owned) = snap
                                .owned_applications
                                .iter_mut()
                                .find(|a| a.id == app_info.id)
                            {
                                owned.bot_public = next;
                            }
                        }
                        self.set_ok(format!("Set '{}' bot_public = {next}.", app_info.name));
                    }
                    Err(err) => self.set_err(format!("Failed to toggle bot_public: {err}")),
                }
            }
            KeyCode::Char('f') => {
                let Some(user) = self.users.get(self.users_idx).cloned() else {
                    return;
                };
                let flags = user.flags();
                self.modal = Some(ModalState::Flags(FlagsModal::new(
                    user.id,
                    user.username,
                    flags,
                )));
            }
            KeyCode::Char('p') => {
                let Some(user) = self.users.get(self.users_idx).cloned() else {
                    return;
                };
                if user.bot {
                    self.modal = Some(ModalState::Confirm {
                        action: ConfirmAction::ResetBotToken {
                            user_id: user.id,
                            username: user.username.clone(),
                        },
                        title: "Reset Bot Token".to_string(),
                        message: format!(
                            "Generate a new bot token for '{}'? Existing Gateway connections for this bot will be closed.",
                            user.username
                        ),
                    });
                    return;
                }
                self.modal = Some(ModalState::Input(TextInputModal::new(
                    InputPurpose::ResetPassword {
                        user_id: user.id,
                        username: user.username.clone(),
                    },
                    format!("Reset Password: {}", user.username),
                    "Enter new password (8-256 chars), or leave empty to auto-generate one. Active sessions will be revoked.",
                    true,
                    String::new(),
                )));
            }
            KeyCode::Char('P') => {
                let Some(user) = self.users.get(self.users_idx).cloned() else {
                    return;
                };
                let user_id = user.id.clone();
                let username = user.username.clone();
                match admin::users::update_user_premium_override(&self.db, &user_id, None).await {
                    Ok(enabled) => {
                        self.live_sync
                            .notify(AdminSyncEvent::RefreshUser { user_id });
                        self.reload_users().await;
                        let verb = if enabled { "Enabled" } else { "Disabled" };
                        self.set_ok(format!("{verb} premium override for '{username}'."));
                    }
                    Err(err) => self.set_err(format!("Failed to update premium override: {err}")),
                }
            }
            KeyCode::Char('v') => {
                let Some(user) = self.users.get(self.users_idx).cloned() else {
                    return;
                };
                match admin::users::toggle_user_verified(&self.db, &user.id).await {
                    Ok(next) => {
                        self.reload_users().await;
                        self.set_ok(format!("Set '{}' verified = {next}.", user.username));
                    }
                    Err(err) => self.set_err(format!("Failed to toggle verified: {err}")),
                }
            }
            KeyCode::Char('c' | 'm') => {
                let Some(user) = self.users.get(self.users_idx).cloned() else {
                    return;
                };
                self.modal = Some(ModalState::Confirm {
                    action: ConfirmAction::ClearUserProfile {
                        user_id: user.id,
                        username: user.username.clone(),
                    },
                    title: "Clear User Profile".to_string(),
                    message: format!(
                        "Clear display name, avatar, banner, bio, and pronouns for '{}'?",
                        user.username
                    ),
                });
            }
            KeyCode::Char('o') => {
                let Some(user) = self.users.get(self.users_idx).cloned() else {
                    return;
                };
                self.modal = Some(ModalState::Confirm {
                    action: ConfirmAction::RevokeUserSessions {
                        user_id: user.id.clone(),
                        username: user.username.clone(),
                    },
                    title: "Revoke All Sessions".to_string(),
                    message: format!(
                        "Revoke all {} active session(s) for '{}' ({})? They will be logged out.",
                        user.session_count, user.username, user.id
                    ),
                });
            }
            KeyCode::Char('A') => {
                let Some(user) = self.users.get(self.users_idx).cloned() else {
                    return;
                };
                self.modal = Some(ModalState::Confirm {
                    action: ConfirmAction::PurgeUserAttachments {
                        user_id: user.id.clone(),
                        username: user.username.clone(),
                    },
                    title: "Purge User Attachments".to_string(),
                    message: format!(
                        "Permanently delete all message attachments uploaded by '{}' ({})?",
                        user.username, user.id
                    ),
                });
            }
            KeyCode::Char('x') | KeyCode::Delete => {
                let Some(user) = self.users.get(self.users_idx).cloned() else {
                    return;
                };
                if self.users_focus == UsersFocus::Detail
                    && self.user_detail_tab == UserDetailTab::Sessions
                {
                    let sess = self
                        .user_snapshot
                        .as_ref()
                        .filter(|s| s.user_id == user.id)
                        .and_then(|s| s.sessions.get(self.user_detail_idx))
                        .cloned();
                    if let Some(sess) = sess {
                        let short_id: String = sess.id.chars().take(10).collect();
                        self.modal = Some(ModalState::Confirm {
                            action: ConfirmAction::RevokeSingleSession {
                                user_id: user.id,
                                username: user.username.clone(),
                                session_id: sess.id,
                            },
                            title: "Revoke Session".to_string(),
                            message: format!(
                                "Revoke session '{short_id}' for '{}'?",
                                user.username
                            ),
                        });
                    }
                    return;
                }
                if self.users_focus == UsersFocus::Detail
                    && self.user_detail_tab == UserDetailTab::Apps
                {
                    let app_info = self
                        .user_snapshot
                        .as_ref()
                        .filter(|s| s.user_id == user.id)
                        .and_then(|s| {
                            if user.bot {
                                s.bot_application.clone()
                            } else {
                                s.owned_applications.get(self.user_detail_idx).cloned()
                            }
                        });
                    if let Some(app_info) = app_info {
                        let extra = if app_info.bot_user_id.is_some() {
                            " and soft-delete its linked bot account"
                        } else {
                            ""
                        };
                        self.modal = Some(ModalState::Confirm {
                            action: ConfirmAction::DeleteApplication {
                                app_id: app_info.id,
                                app_name: app_info.name.clone(),
                            },
                            title: "Delete Application".to_string(),
                            message: format!(
                                "Permanently delete application '{}'{extra}?",
                                app_info.name
                            ),
                        });
                    }
                    return;
                }
                self.modal = Some(ModalState::Confirm {
                    action: ConfirmAction::DeleteUser {
                        user_id: user.id.clone(),
                        username: user.username.clone(),
                    },
                    title: "Delete User".to_string(),
                    message: format!(
                        "Permanently delete user '{}' ({}) and all their messages/sessions?",
                        user.username, user.id
                    ),
                });
            }
            _ => {}
        }
    }

    pub async fn reload_guilds_and_discovery(&mut self) {
        let search = (!self.guilds_search.is_empty()).then_some(self.guilds_search.as_str());
        let offset = self.guilds_page.saturating_mul(GUILDS_PAGE_SIZE);
        match admin::guilds::list_guilds_page(
            &self.db,
            search,
            self.guilds_filter,
            self.guilds_sort,
            GUILDS_PAGE_SIZE,
            offset,
        )
        .await
        {
            Ok(page) => {
                self.guilds_total = page.total;
                let max_page = self.guilds_total.saturating_sub(1) / u64::from(GUILDS_PAGE_SIZE);
                if u64::from(self.guilds_page) > max_page && self.guilds_page > 0 {
                    self.guilds_page = max_page as u32;
                    let clamped_offset = self.guilds_page.saturating_mul(GUILDS_PAGE_SIZE);
                    if let Ok(p2) = admin::guilds::list_guilds_page(
                        &self.db,
                        search,
                        self.guilds_filter,
                        self.guilds_sort,
                        GUILDS_PAGE_SIZE,
                        clamped_offset,
                    )
                    .await
                    {
                        self.guilds_total = p2.total;
                        self.guilds = p2.items;
                    }
                } else {
                    self.guilds = page.items;
                }
                if self.guilds.is_empty() {
                    self.guilds_idx = 0;
                    self.guild_snapshot = None;
                } else {
                    if self.guilds_idx >= self.guilds.len() {
                        self.guilds_idx = self.guilds.len() - 1;
                    }
                    self.spawn_guild_snapshot_load();
                }
            }
            Err(err) => self.set_err(format!("Failed to load guilds: {err}")),
        }
    }

    pub fn current_guild_subtab_len(&self) -> usize {
        let Some(ref snap) = self.guild_snapshot else {
            return 0;
        };
        match self.guild_detail_tab {
            GuildDetailTab::Info | GuildDetailTab::Discovery => 0,
            GuildDetailTab::Channels => snap.channels.len(),
            GuildDetailTab::Members => snap.members.len(),
            GuildDetailTab::Roles => snap.roles.len(),
            GuildDetailTab::Invites => snap.invites.len(),
            GuildDetailTab::Bans => snap.bans.len(),
            GuildDetailTab::AuditLogs => snap.audit_logs.len(),
        }
    }

    pub async fn handle_guilds_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Left | KeyCode::Char('h') => {
                self.guilds_focus = GuildsFocus::List;
            }
            KeyCode::Right | KeyCode::Char('l') => {
                self.guilds_focus = GuildsFocus::Detail;
            }
            KeyCode::Char('[' | '<') => {
                self.guild_detail_tab = self.guild_detail_tab.prev();
                self.guild_detail_idx = 0;
                *self.guilds_detail_state.offset_mut() = 0;
            }
            KeyCode::Char(']' | '>') => {
                self.guild_detail_tab = self.guild_detail_tab.next();
                self.guild_detail_idx = 0;
                *self.guilds_detail_state.offset_mut() = 0;
            }
            KeyCode::Up | KeyCode::Char('k') => match self.guilds_focus {
                GuildsFocus::List => {
                    if self.guilds_idx > 0 {
                        self.guilds_idx -= 1;
                        self.spawn_guild_snapshot_load();
                    }
                }
                GuildsFocus::Detail => {
                    self.guild_detail_idx = self.guild_detail_idx.saturating_sub(1);
                }
            },
            KeyCode::Down | KeyCode::Char('j') => match self.guilds_focus {
                GuildsFocus::List => {
                    if self.guilds_idx + 1 < self.guilds.len() {
                        self.guilds_idx += 1;
                        self.spawn_guild_snapshot_load();
                    }
                }
                GuildsFocus::Detail => {
                    let count = self.current_guild_subtab_len();
                    if self.guild_detail_idx + 1 < count {
                        self.guild_detail_idx += 1;
                    }
                }
            },
            KeyCode::PageDown => {
                let total_pages = self
                    .guilds_total
                    .max(1)
                    .div_ceil(u64::from(GUILDS_PAGE_SIZE));
                if u64::from(self.guilds_page) + 1 < total_pages {
                    self.guilds_page += 1;
                    self.guilds_idx = 0;
                    *self.guilds_list_state.offset_mut() = 0;
                    self.reload_guilds_and_discovery().await;
                }
            }
            KeyCode::PageUp => {
                if self.guilds_page > 0 {
                    self.guilds_page -= 1;
                    self.guilds_idx = 0;
                    *self.guilds_list_state.offset_mut() = 0;
                    self.reload_guilds_and_discovery().await;
                }
            }
            KeyCode::Char('/') => {
                self.guilds_search_buf = self.guilds_search.clone();
                self.guilds_search_active = true;
                self.guilds_focus = GuildsFocus::List;
            }
            KeyCode::Char('t') => {
                self.guilds_filter = self.guilds_filter.next();
                self.guilds_page = 0;
                self.guilds_idx = 0;
                *self.guilds_list_state.offset_mut() = 0;
                self.reload_guilds_and_discovery().await;
                self.set_ok(format!("Guild filter: {}", self.guilds_filter.label()));
            }
            KeyCode::Char('p') => {
                self.guilds_filter = if self.guilds_filter == GuildFilter::PendingDiscovery {
                    GuildFilter::All
                } else {
                    GuildFilter::PendingDiscovery
                };
                self.guilds_page = 0;
                self.guilds_idx = 0;
                *self.guilds_list_state.offset_mut() = 0;
                self.reload_guilds_and_discovery().await;
                self.set_ok(format!("Guild filter: {}", self.guilds_filter.label()));
            }
            KeyCode::Char('s') => {
                self.guilds_sort = self.guilds_sort.next();
                self.guilds_page = 0;
                self.guilds_idx = 0;
                *self.guilds_list_state.offset_mut() = 0;
                self.reload_guilds_and_discovery().await;
                self.set_ok(format!("Guild sort: {}", self.guilds_sort.label()));
            }
            KeyCode::Esc => {
                if self.guilds_focus == GuildsFocus::Detail {
                    self.guilds_focus = GuildsFocus::List;
                } else if !self.guilds_search.is_empty() {
                    self.guilds_search.clear();
                    self.guilds_search_buf.clear();
                    self.guilds_page = 0;
                    self.guilds_idx = 0;
                    *self.guilds_list_state.offset_mut() = 0;
                    self.reload_guilds_and_discovery().await;
                    self.set_ok("Cleared guild search filter.");
                } else if self.guilds_filter != GuildFilter::All {
                    self.guilds_filter = GuildFilter::All;
                    self.guilds_page = 0;
                    self.guilds_idx = 0;
                    *self.guilds_list_state.offset_mut() = 0;
                    self.reload_guilds_and_discovery().await;
                    self.set_ok("Guild filter reset to All.");
                }
            }
            KeyCode::Enter => match self.guilds_focus {
                GuildsFocus::List => {
                    if !self.guilds.is_empty() {
                        self.guilds_focus = GuildsFocus::Detail;
                    }
                }
                GuildsFocus::Detail if self.guild_detail_tab == GuildDetailTab::Members => {
                    let target = self.guild_snapshot.as_ref().and_then(|s| {
                        s.members
                            .get(self.guild_detail_idx)
                            .map(|m| (m.user_id.clone(), m.username.clone()))
                    });
                    if let Some((uid, uname)) = target {
                        self.jump_to_user(&uid, &uname).await;
                    }
                }
                GuildsFocus::Detail => {}
            },
            KeyCode::Char('f' | 'P') => {
                let Some(guild) = self.guilds.get(self.guilds_idx).cloned() else {
                    return;
                };
                let flags = guild.perk_flags();
                self.modal = Some(ModalState::GuildFeatures(GuildFeaturesModal::new(
                    guild.id, guild.name, flags,
                )));
            }
            KeyCode::Char('n') => {
                let Some(guild) = self.guilds.get(self.guilds_idx).cloned() else {
                    return;
                };
                if self.guilds_focus == GuildsFocus::Detail {
                    match self.guild_detail_tab {
                        GuildDetailTab::Members => {
                            self.modal = Some(ModalState::AddGuildMember(
                                AddGuildMemberModal::new(guild.id, guild.name),
                            ));
                            return;
                        }
                        GuildDetailTab::Invites => {
                            self.modal = Some(ModalState::CreateInvite(CreateInviteModal::new(
                                guild.id, guild.name,
                            )));
                            return;
                        }
                        _ => {}
                    }
                }
                match admin::guilds::toggle_guild_nsfw(&self.db, &guild.id).await {
                    Ok(next) => {
                        self.live_sync
                            .notify(AdminSyncEvent::GuildUpdated { guild_id: guild.id });
                        self.reload_guilds_and_discovery().await;
                        self.set_ok(format!("Set '{}' NSFW = {next}.", guild.name));
                    }
                    Err(err) => self.set_err(format!("Failed to toggle NSFW: {err}")),
                }
            }
            KeyCode::Char('N')
                if self.guilds_focus == GuildsFocus::Detail
                    && self.guild_detail_tab == GuildDetailTab::Members =>
            {
                let Some(guild) = self.guilds.get(self.guilds_idx).cloned() else {
                    return;
                };
                let member = self
                    .guild_snapshot
                    .as_ref()
                    .filter(|s| s.guild_id == guild.id)
                    .and_then(|s| s.members.get(self.guild_detail_idx))
                    .cloned();
                let Some(member) = member else {
                    return;
                };
                let uname = member.username.clone();
                self.modal = Some(ModalState::Input(TextInputModal::new(
                    InputPurpose::EditMemberNick {
                        guild_id: guild.id,
                        user_id: member.user_id,
                        username: uname.clone(),
                    },
                    format!("Edit Nickname: {uname}"),
                    format!("Nickname in '{}' (1-32 chars, empty = clear).", guild.name),
                    true,
                    member.nick.unwrap_or_default(),
                )));
            }
            KeyCode::Char('R')
                if self.guilds_focus == GuildsFocus::Detail
                    && self.guild_detail_tab == GuildDetailTab::Members =>
            {
                let Some(guild) = self.guilds.get(self.guilds_idx).cloned() else {
                    return;
                };
                let Some(snap) = self
                    .guild_snapshot
                    .as_ref()
                    .filter(|s| s.guild_id == guild.id)
                    .cloned()
                else {
                    return;
                };
                let Some(member) = snap.members.get(self.guild_detail_idx).cloned() else {
                    return;
                };
                self.modal = Some(ModalState::MemberRoles(MemberRolesModal::new(
                    guild.id,
                    guild.name,
                    member.user_id,
                    member.username,
                    &snap.roles,
                    &member.role_ids,
                )));
            }
            KeyCode::Char('T')
                if self.guilds_focus == GuildsFocus::Detail
                    && self.guild_detail_tab == GuildDetailTab::Members =>
            {
                let Some(guild) = self.guilds.get(self.guilds_idx).cloned() else {
                    return;
                };
                let member = self
                    .guild_snapshot
                    .as_ref()
                    .filter(|s| s.guild_id == guild.id)
                    .and_then(|s| s.members.get(self.guild_detail_idx))
                    .cloned();
                let Some(member) = member else {
                    return;
                };
                if member.user_id == guild.owner_id {
                    self.set_err("Cannot timeout the community owner.");
                    return;
                }
                let uname = member.username.clone();
                self.modal = Some(ModalState::Input(TextInputModal::new(
                    InputPurpose::SetMemberTimeout {
                        guild_id: guild.id,
                        user_id: member.user_id,
                        username: uname.clone(),
                    },
                    format!("Timeout Member: {uname}"),
                    "Duration (e.g. 60s, 10m, 2h, 1d, 7d; plain number = minutes; empty = clear).",
                    true,
                    String::new(),
                )));
            }
            KeyCode::Char('B') => {
                let Some(guild) = self.guilds.get(self.guilds_idx).cloned() else {
                    return;
                };
                self.modal = Some(ModalState::Input(TextInputModal::new(
                    InputPurpose::BanUserById {
                        guild_id: guild.id,
                        guild_name: guild.name.clone(),
                    },
                    format!("Ban User ID in '{}'", guild.name),
                    "Enter user snowflake ID (optional reason after space).",
                    false,
                    String::new(),
                )));
            }
            KeyCode::Char('a') => {
                let Some(guild) = self.guilds.get(self.guilds_idx).cloned() else {
                    return;
                };
                if guild.discovery_status.is_none() {
                    self.set_err("Selected guild has no discovery application.");
                    return;
                }
                match admin::guilds::approve_discovery(&self.db, &guild.id).await {
                    Ok(()) => {
                        self.live_sync
                            .notify(AdminSyncEvent::GuildUpdated { guild_id: guild.id });
                        self.reload_guilds_and_discovery().await;
                        self.spawn_stats_refresh();
                        self.set_ok(format!("Approved discovery listing for '{}'.", guild.name));
                    }
                    Err(err) => self.set_err(format!("Approve failed: {err}")),
                }
            }
            KeyCode::Char('d') => {
                let Some(guild) = self.guilds.get(self.guilds_idx).cloned() else {
                    return;
                };
                if guild.discovery_status.is_none() {
                    self.set_err("Selected guild has no discovery application.");
                    return;
                }
                self.modal = Some(ModalState::Input(TextInputModal::new(
                    InputPurpose::RejectDiscovery { guild_id: guild.id },
                    format!("Reject Discovery: '{}'", guild.name),
                    "Optional rejection reason shown to guild managers (empty = no reason).",
                    true,
                    String::new(),
                )));
            }
            KeyCode::Char('u') => {
                let Some(guild) = self.guilds.get(self.guilds_idx).cloned() else {
                    return;
                };
                if guild.discovery_status.is_none() {
                    self.set_err("Selected guild has no discovery application.");
                    return;
                }
                if !guild.discoverable && guild.discovery_status.as_deref() != Some("approved") {
                    self.set_err("Only approved/listed communities can be unlisted.");
                    return;
                }
                self.modal = Some(ModalState::Input(TextInputModal::new(
                    InputPurpose::RemoveDiscovery { guild_id: guild.id },
                    format!("Unlist '{}' from Discovery", guild.name),
                    "Optional removal reason shown to guild managers (empty = no reason).",
                    true,
                    String::new(),
                )));
            }
            KeyCode::Char('o')
                if self.guilds_focus == GuildsFocus::Detail
                    && self.guild_detail_tab == GuildDetailTab::Members =>
            {
                let Some(guild) = self.guilds.get(self.guilds_idx).cloned() else {
                    return;
                };
                let member = self
                    .guild_snapshot
                    .as_ref()
                    .filter(|s| s.guild_id == guild.id)
                    .and_then(|s| s.members.get(self.guild_detail_idx))
                    .cloned();
                let Some(member) = member else {
                    return;
                };
                if member.user_id == guild.owner_id {
                    self.set_err("This member is already the community owner.");
                    return;
                }
                if member.bot {
                    self.set_err("Cannot transfer community ownership to a bot account.");
                    return;
                }
                self.modal = Some(ModalState::Confirm {
                    action: ConfirmAction::TransferGuildOwnership {
                        guild_id: guild.id,
                        guild_name: guild.name.clone(),
                        new_owner_id: member.user_id,
                        new_owner_name: member.username.clone(),
                    },
                    title: "Transfer Ownership".to_string(),
                    message: format!(
                        "Transfer ownership of '{}' to '{}'?",
                        guild.name, member.username
                    ),
                });
            }
            KeyCode::Char('b')
                if self.guilds_focus == GuildsFocus::Detail
                    && self.guild_detail_tab == GuildDetailTab::Members =>
            {
                let Some(guild) = self.guilds.get(self.guilds_idx).cloned() else {
                    return;
                };
                let member = self
                    .guild_snapshot
                    .as_ref()
                    .filter(|s| s.guild_id == guild.id)
                    .and_then(|s| s.members.get(self.guild_detail_idx))
                    .cloned();
                let Some(member) = member else {
                    return;
                };
                if member.user_id == guild.owner_id {
                    self.set_err("Cannot ban the community owner. Transfer ownership first.");
                    return;
                }
                let uname = member.username.clone();
                self.modal = Some(ModalState::Input(TextInputModal::new(
                    InputPurpose::BanGuildMember {
                        guild_id: guild.id,
                        user_id: member.user_id,
                        username: uname.clone(),
                    },
                    format!("Ban '{}' from '{}'", uname, guild.name),
                    "Optional ban reason (empty = no reason).",
                    true,
                    String::new(),
                )));
            }
            KeyCode::Char('A') => {
                let Some(guild) = self.guilds.get(self.guilds_idx).cloned() else {
                    return;
                };
                if self.guilds_focus == GuildsFocus::Detail
                    && self.guild_detail_tab == GuildDetailTab::Channels
                    && let Some(ch) = self
                        .guild_snapshot
                        .as_ref()
                        .filter(|s| s.guild_id == guild.id)
                        .and_then(|s| s.channels.get(self.guild_detail_idx))
                {
                    let ch_id = ch.id.clone();
                    let ch_name = ch.name.clone();
                    self.modal = Some(ModalState::Confirm {
                        action: ConfirmAction::PurgeChannelAttachments {
                            guild_id: guild.id,
                            channel_id: ch_id,
                            channel_name: ch_name.clone(),
                        },
                        title: "Purge Channel Attachments".to_string(),
                        message: format!(
                            "Permanently delete all attachments in '#{ch_name}' (including threads/posts)?"
                        ),
                    });
                    return;
                }
                self.modal = Some(ModalState::Confirm {
                    action: ConfirmAction::PurgeGuildAttachments {
                        guild_id: guild.id.clone(),
                        name: guild.name.clone(),
                    },
                    title: "Purge Community Attachments".to_string(),
                    message: format!(
                        "Permanently delete all message attachments across '{}' ({})?",
                        guild.name, guild.id
                    ),
                });
            }
            KeyCode::Char('x') | KeyCode::Delete => {
                let Some(guild) = self.guilds.get(self.guilds_idx).cloned() else {
                    return;
                };
                if self.guilds_focus == GuildsFocus::Detail {
                    let snap = self
                        .guild_snapshot
                        .as_ref()
                        .filter(|s| s.guild_id == guild.id);
                    match self.guild_detail_tab {
                        GuildDetailTab::Channels => {
                            if let Some(ch) =
                                snap.and_then(|s| s.channels.get(self.guild_detail_idx))
                            {
                                let ch_id = ch.id.clone();
                                let ch_name = ch.name.clone();
                                self.modal = Some(ModalState::Confirm {
                                    action: ConfirmAction::DeleteGuildChannel {
                                        guild_id: guild.id,
                                        channel_id: ch_id,
                                        channel_name: ch_name.clone(),
                                    },
                                    title: "Delete Channel".to_string(),
                                    message: format!(
                                        "Permanently delete channel '#{ch_name}' and all its messages?"
                                    ),
                                });
                            }
                            return;
                        }
                        GuildDetailTab::Members => {
                            if let Some(m) = snap.and_then(|s| s.members.get(self.guild_detail_idx))
                            {
                                if m.user_id == guild.owner_id {
                                    self.set_err(
                                        "Cannot kick the community owner. Transfer ownership first.",
                                    );
                                    return;
                                }
                                let uid = m.user_id.clone();
                                let uname = m.username.clone();
                                self.modal = Some(ModalState::Confirm {
                                    action: ConfirmAction::KickGuildMember {
                                        guild_id: guild.id,
                                        user_id: uid,
                                        username: uname.clone(),
                                    },
                                    title: "Kick Member".to_string(),
                                    message: format!("Kick '{uname}' from '{}'?", guild.name),
                                });
                            }
                            return;
                        }
                        GuildDetailTab::Invites => {
                            if let Some(inv) =
                                snap.and_then(|s| s.invites.get(self.guild_detail_idx))
                            {
                                let code = inv.code.clone();
                                self.modal = Some(ModalState::Confirm {
                                    action: ConfirmAction::RevokeGuildInvite {
                                        guild_id: guild.id,
                                        code: code.clone(),
                                    },
                                    title: "Revoke Invite".to_string(),
                                    message: format!("Revoke invite code '{code}'?"),
                                });
                            }
                            return;
                        }
                        GuildDetailTab::Bans => {
                            if let Some(ban) = snap.and_then(|s| s.bans.get(self.guild_detail_idx))
                            {
                                let uid = ban.user_id.clone();
                                let uname = ban.username.clone();
                                self.modal = Some(ModalState::Confirm {
                                    action: ConfirmAction::UnbanGuildUser {
                                        guild_id: guild.id,
                                        user_id: uid,
                                        username: uname.clone(),
                                    },
                                    title: "Unban User".to_string(),
                                    message: format!(
                                        "Remove ban for '{uname}' in '{}'?",
                                        guild.name
                                    ),
                                });
                            }
                            return;
                        }
                        GuildDetailTab::Info
                        | GuildDetailTab::Discovery
                        | GuildDetailTab::Roles
                        | GuildDetailTab::AuditLogs => {}
                    }
                }
                self.modal = Some(ModalState::Confirm {
                    action: ConfirmAction::DeleteGuild {
                        guild_id: guild.id.clone(),
                        name: guild.name.clone(),
                    },
                    title: "Delete Community".to_string(),
                    message: format!(
                        "Permanently delete community '{}' ({}) and all channels/messages?",
                        guild.name, guild.id
                    ),
                });
            }
            _ => {}
        }
    }
}
