use std::sync::Arc;

use ratatui::crossterm::event::{KeyCode, KeyModifiers};
use sqlx::mysql::MySqlPool;

use crate::config::AppConfig;
use crate::services::admin::{
    self, guild_detail::GuildSnapshot, guilds::AdminGuildItem, users::AdminUserItem,
};
use crate::services::{settings_service, updater_service};
use crate::settings::{RuntimeSettings, SettingsStore};
use crate::tui::modals::{ConfirmAction, FlagsModal, InputPurpose, ModalState, TextInputModal};
use crate::tui::monitor::MonitorState;
use crate::tui::settings_catalog::{
    SettingCategory, SettingKind, SettingSpec, specs_for_category, value_for_key,
};

const ADMIN_LIST_LIMIT: u32 = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveTab {
    Overview,
    Monitor,
    Settings,
    Users,
    Guilds,
    Updates,
}

impl ActiveTab {
    pub const ALL: [Self; 6] = [
        Self::Overview,
        Self::Monitor,
        Self::Settings,
        Self::Users,
        Self::Guilds,
        Self::Updates,
    ];

    pub const fn index(self) -> usize {
        match self {
            Self::Overview => 0,
            Self::Monitor => 1,
            Self::Settings => 2,
            Self::Users => 3,
            Self::Guilds => 4,
            Self::Updates => 5,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Overview => "[1] Overview",
            Self::Monitor => "[2] Monitor",
            Self::Settings => "[3] Settings",
            Self::Users => "[4] Users",
            Self::Guilds => "[5] Guilds",
            Self::Updates => "[6] Updates",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Overview => Self::Monitor,
            Self::Monitor => Self::Settings,
            Self::Settings => Self::Users,
            Self::Users => Self::Guilds,
            Self::Guilds => Self::Updates,
            Self::Updates => Self::Overview,
        }
    }

    pub const fn prev(self) -> Self {
        match self {
            Self::Overview => Self::Updates,
            Self::Monitor => Self::Overview,
            Self::Settings => Self::Monitor,
            Self::Users => Self::Settings,
            Self::Guilds => Self::Users,
            Self::Updates => Self::Guilds,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsFocus {
    Categories,
    Items,
}

#[derive(Debug, Clone)]
pub struct StatusMessage {
    pub text: String,
    pub is_error: bool,
}

pub struct App {
    pub config: Arc<AppConfig>,
    pub store: SettingsStore,
    pub db: MySqlPool,
    pub tab: ActiveTab,
    pub stats: admin::DashboardStats,
    pub monitor: MonitorState,
    pub settings: RuntimeSettings,
    pub category_idx: usize,
    pub item_idx: usize,
    pub settings_focus: SettingsFocus,
    pub users: Vec<AdminUserItem>,
    pub users_idx: usize,
    pub users_search: String,
    pub guilds: Vec<AdminGuildItem>,
    pub guilds_idx: usize,
    pub guilds_search: String,
    pub guilds_pending_only: bool,
    pub guild_snapshot: Option<GuildSnapshot>,
    pub guild_detail_scroll: u16,
    pub include_prerelease: bool,
    pub update_check: Option<updater_service::UpdateCheckResult>,
    pub modal: Option<ModalState>,
    pub status: Option<StatusMessage>,
    pub should_quit: bool,
}

impl App {
    pub async fn new(
        config: Arc<AppConfig>,
        store: SettingsStore,
        db: MySqlPool,
    ) -> Result<Self, String> {
        let settings = (*store.get()).clone();
        let stats = admin::fetch_dashboard_stats(&db, &store)
            .await
            .map_err(|e| format!("Failed to load dashboard stats: {e}"))?;
        let users = admin::users::list_users(&db, None, ADMIN_LIST_LIMIT)
            .await
            .unwrap_or_default();
        let guilds = admin::guilds::list_guilds(&db, None, false, ADMIN_LIST_LIMIT)
            .await
            .unwrap_or_default();
        let guild_snapshot = match guilds.first() {
            Some(g) => admin::guild_detail::fetch_guild_snapshot(&db, &g.id)
                .await
                .ok(),
            None => None,
        };
        let monitor = MonitorState::new(&config);

        Ok(Self {
            config,
            store,
            db,
            tab: ActiveTab::Overview,
            stats,
            monitor,
            settings,
            category_idx: 0,
            item_idx: 0,
            settings_focus: SettingsFocus::Categories,
            users,
            users_idx: 0,
            users_search: String::new(),
            guilds,
            guilds_idx: 0,
            guilds_search: String::new(),
            guilds_pending_only: false,
            guild_snapshot,
            guild_detail_scroll: 0,
            include_prerelease: false,
            update_check: None,
            modal: None,
            status: Some(StatusMessage {
                text: "Connected to MySQL. Settings reload live on the running server (~2s)."
                    .to_string(),
                is_error: false,
            }),
            should_quit: false,
        })
    }

    pub fn active_category(&self) -> SettingCategory {
        SettingCategory::ALL
            .get(self.category_idx)
            .copied()
            .unwrap_or(SettingCategory::Auth)
    }

    pub fn current_specs(&self) -> Vec<&'static SettingSpec> {
        specs_for_category(self.active_category())
    }

    pub fn selected_spec(&self) -> Option<&'static SettingSpec> {
        self.current_specs().get(self.item_idx).copied()
    }

    pub fn set_ok(&mut self, msg: impl Into<String>) {
        self.status = Some(StatusMessage {
            text: msg.into(),
            is_error: false,
        });
    }

    pub fn set_err(&mut self, msg: impl Into<String>) {
        self.status = Some(StatusMessage {
            text: msg.into(),
            is_error: true,
        });
    }

    pub async fn refresh_all(&mut self) {
        if let Err(err) = settings_service::reload_if_changed(&self.store, &self.db).await {
            self.set_err(format!("Reload failed: {err}"));
            return;
        }
        self.settings = (*self.store.get()).clone();
        if let Ok(stats) = admin::fetch_dashboard_stats(&self.db, &self.store).await {
            self.stats = stats;
        }
        self.monitor.force_refresh_hourly(&self.db).await;
        self.reload_users().await;
        self.reload_guilds_and_discovery().await;
        self.set_ok(format!(
            "Refreshed (settings v{}, schema v{}).",
            self.stats.settings_version, self.stats.schema_version
        ));
    }

    async fn reload_users(&mut self) {
        let search = (!self.users_search.is_empty()).then_some(self.users_search.as_str());
        match admin::users::list_users(&self.db, search, ADMIN_LIST_LIMIT).await {
            Ok(list) => {
                self.users = list;
                if self.users.is_empty() {
                    self.users_idx = 0;
                } else if self.users_idx >= self.users.len() {
                    self.users_idx = self.users.len() - 1;
                }
            }
            Err(err) => self.set_err(format!("Failed to load users: {err}")),
        }
    }

    async fn reload_guilds_and_discovery(&mut self) {
        let search = (!self.guilds_search.is_empty()).then_some(self.guilds_search.as_str());
        match admin::guilds::list_guilds(
            &self.db,
            search,
            self.guilds_pending_only,
            ADMIN_LIST_LIMIT,
        )
        .await
        {
            Ok(list) => {
                self.guilds = list;
                if self.guilds.is_empty() {
                    self.guilds_idx = 0;
                } else if self.guilds_idx >= self.guilds.len() {
                    self.guilds_idx = self.guilds.len() - 1;
                }
            }
            Err(err) => self.set_err(format!("Failed to load guilds: {err}")),
        }
        self.load_selected_guild_snapshot().await;
    }

    async fn load_selected_guild_snapshot(&mut self) {
        self.guild_detail_scroll = 0;
        let Some(gid) = self.guilds.get(self.guilds_idx).map(|g| g.id.clone()) else {
            self.guild_snapshot = None;
            return;
        };
        self.guild_snapshot = admin::guild_detail::fetch_guild_snapshot(&self.db, &gid)
            .await
            .ok();
    }

    pub async fn on_monitor_tick(&mut self) {
        let refresh_heavy = self.monitor.sample(&self.db).await;
        if refresh_heavy
            && let Ok(stats) = admin::fetch_dashboard_stats(&self.db, &self.store).await
        {
            self.stats = stats;
        }
    }

    pub async fn handle_key(&mut self, code: KeyCode, modifiers: KeyModifiers) {
        if modifiers.contains(KeyModifiers::CONTROL) && code == KeyCode::Char('c') {
            self.should_quit = true;
            return;
        }

        if self.modal.is_some() {
            self.handle_modal_key(code, modifiers).await;
            return;
        }

        match code {
            KeyCode::Char('q') => self.should_quit = true,
            KeyCode::Char('1') => self.tab = ActiveTab::Overview,
            KeyCode::Char('2') => self.tab = ActiveTab::Monitor,
            KeyCode::Char('3') => self.tab = ActiveTab::Settings,
            KeyCode::Char('4') => self.tab = ActiveTab::Users,
            KeyCode::Char('5') => self.tab = ActiveTab::Guilds,
            KeyCode::Char('6') => self.tab = ActiveTab::Updates,
            KeyCode::Tab => self.tab = self.tab.next(),
            KeyCode::BackTab => self.tab = self.tab.prev(),
            KeyCode::Char('r') => self.refresh_all().await,
            _ => match self.tab {
                ActiveTab::Overview => {}
                ActiveTab::Monitor => {
                    if code == KeyCode::Char(' ') {
                        self.monitor.paused = !self.monitor.paused;
                        let msg = if self.monitor.paused {
                            "Live monitoring paused."
                        } else {
                            "Live monitoring resumed."
                        };
                        self.set_ok(msg);
                    }
                }
                ActiveTab::Settings => self.handle_settings_key(code).await,
                ActiveTab::Users => self.handle_users_key(code).await,
                ActiveTab::Guilds => self.handle_guilds_key(code).await,
                ActiveTab::Updates => self.handle_updates_key(code).await,
            },
        }
    }

    async fn handle_settings_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Left | KeyCode::Char('h') => self.settings_focus = SettingsFocus::Categories,
            KeyCode::Right | KeyCode::Char('l') => self.settings_focus = SettingsFocus::Items,
            KeyCode::Up | KeyCode::Char('k') => match self.settings_focus {
                SettingsFocus::Categories => {
                    if self.category_idx > 0 {
                        self.category_idx -= 1;
                        self.item_idx = 0;
                    }
                }
                SettingsFocus::Items => {
                    self.item_idx = self.item_idx.saturating_sub(1);
                }
            },
            KeyCode::Down | KeyCode::Char('j') => match self.settings_focus {
                SettingsFocus::Categories => {
                    if self.category_idx + 1 < SettingCategory::ALL.len() {
                        self.category_idx += 1;
                        self.item_idx = 0;
                    }
                }
                SettingsFocus::Items => {
                    let count = self.current_specs().len();
                    if self.item_idx + 1 < count {
                        self.item_idx += 1;
                    }
                }
            },
            KeyCode::Enter | KeyCode::Char(' ') => match self.settings_focus {
                SettingsFocus::Categories => self.settings_focus = SettingsFocus::Items,
                SettingsFocus::Items => self.activate_selected_setting().await,
            },
            KeyCode::Char('d') if self.settings_focus == SettingsFocus::Items => {
                self.reset_selected_setting().await;
            }
            _ => {}
        }
    }

    async fn handle_users_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Up | KeyCode::Char('k') => {
                self.users_idx = self.users_idx.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.users_idx + 1 < self.users.len() {
                    self.users_idx += 1;
                }
            }
            KeyCode::Char('/') => {
                self.modal = Some(ModalState::Input(TextInputModal::new(
                    InputPurpose::SearchUsers,
                    "Search Users",
                    "Filter by username, display name, or exact ID (empty clears filter).",
                    true,
                    self.users_search.clone(),
                )));
            }
            KeyCode::Esc if !self.users_search.is_empty() => {
                self.users_search.clear();
                self.reload_users().await;
                self.set_ok("Cleared user search filter.");
            }
            KeyCode::Char('f') | KeyCode::Enter => {
                let Some(user) = self.users.get(self.users_idx).cloned() else {
                    return;
                };
                self.modal = Some(ModalState::Flags(FlagsModal::new(
                    user.id.clone(),
                    user.username.clone(),
                    user.flags(),
                )));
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
                    title: "Revoke Sessions".to_string(),
                    message: format!(
                        "Revoke all {} active session(s) for '{}' ({})? They will be logged out.",
                        user.session_count, user.username, user.id
                    ),
                });
            }
            KeyCode::Char('x') | KeyCode::Delete => {
                let Some(user) = self.users.get(self.users_idx).cloned() else {
                    return;
                };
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

    async fn handle_guilds_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Up | KeyCode::Char('k') => {
                if self.guilds_idx > 0 {
                    self.guilds_idx -= 1;
                    self.load_selected_guild_snapshot().await;
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.guilds_idx + 1 < self.guilds.len() {
                    self.guilds_idx += 1;
                    self.load_selected_guild_snapshot().await;
                }
            }
            KeyCode::PageDown | KeyCode::Char(']') => {
                self.guild_detail_scroll = self.guild_detail_scroll.saturating_add(4);
            }
            KeyCode::PageUp | KeyCode::Char('[') => {
                self.guild_detail_scroll = self.guild_detail_scroll.saturating_sub(4);
            }
            KeyCode::Char('/') => {
                self.modal = Some(ModalState::Input(TextInputModal::new(
                    InputPurpose::SearchGuilds,
                    "Search Communities",
                    "Filter by community name or exact ID (empty clears filter).",
                    true,
                    self.guilds_search.clone(),
                )));
            }
            KeyCode::Char('p') => {
                self.guilds_pending_only = !self.guilds_pending_only;
                self.guilds_idx = 0;
                self.reload_guilds_and_discovery().await;
                let label = if self.guilds_pending_only {
                    "Showing pending discovery applications only."
                } else {
                    "Showing all communities."
                };
                self.set_ok(label);
            }
            KeyCode::Esc => {
                if !self.guilds_search.is_empty() {
                    self.guilds_search.clear();
                    self.reload_guilds_and_discovery().await;
                    self.set_ok("Cleared guild search filter.");
                } else if self.guilds_pending_only {
                    self.guilds_pending_only = false;
                    self.reload_guilds_and_discovery().await;
                    self.set_ok("Showing all communities.");
                }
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
                        self.reload_guilds_and_discovery().await;
                        if let Ok(stats) = admin::fetch_dashboard_stats(&self.db, &self.store).await
                        {
                            self.stats = stats;
                        }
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
                self.modal = Some(ModalState::Input(TextInputModal::new(
                    InputPurpose::RemoveDiscovery { guild_id: guild.id },
                    format!("Unlist '{}' from Discovery", guild.name),
                    "Optional removal reason shown to guild managers (empty = no reason).",
                    true,
                    String::new(),
                )));
            }
            KeyCode::Char('x') | KeyCode::Delete => {
                let Some(guild) = self.guilds.get(self.guilds_idx).cloned() else {
                    return;
                };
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

    async fn handle_updates_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Char('p') => {
                self.include_prerelease = !self.include_prerelease;
                self.set_ok(format!("Include pre-releases: {}", self.include_prerelease));
            }
            KeyCode::Char('c') => {
                self.set_ok("Checking GitHub Releases...");
                match updater_service::check_for_updates(self.include_prerelease).await {
                    Ok(res) => {
                        let msg = if res.update_available {
                            format!(
                                "Update available: v{} -> {}",
                                res.current_version, res.release.tag_name
                            )
                        } else {
                            format!(
                                "Up to date (current v{}, latest {}).",
                                res.current_version, res.release.tag_name
                            )
                        };
                        self.update_check = Some(res);
                        self.set_ok(msg);
                    }
                    Err(err) => self.set_err(format!("Update check failed: {err}")),
                }
            }
            KeyCode::Char('u') => {
                let Some(ref check) = self.update_check else {
                    self.set_err("Press [c] first to check GitHub Releases.");
                    return;
                };
                if check.release.archive_asset.is_none() {
                    self.set_err("No compatible binary archive found for this platform.");
                    return;
                }
                self.modal = Some(ModalState::Confirm {
                    action: ConfirmAction::InstallUpdate,
                    title: "Install Update".to_string(),
                    message: format!(
                        "Download, SHA-256 verify, and replace binary with {}? You will need to restart rigel-server afterwards.",
                        check.release.tag_name
                    ),
                });
            }
            KeyCode::Char('m') => match admin::cleanup_expired_sessions(&self.db).await {
                Ok(removed) => {
                    if let Ok(stats) = admin::fetch_dashboard_stats(&self.db, &self.store).await {
                        self.stats = stats;
                    }
                    self.set_ok(format!("Purged {removed} expired session(s)."));
                }
                Err(err) => self.set_err(format!("Cleanup failed: {err}")),
            },
            _ => {}
        }
    }

    async fn activate_selected_setting(&mut self) {
        let Some(spec) = self.selected_spec() else {
            return;
        };

        let current = value_for_key(&self.settings, spec.key);

        match spec.kind {
            SettingKind::Bool => {
                let next_val = if current.as_deref() == Some("true") {
                    "false"
                } else {
                    "true"
                };
                self.save_setting(spec.key, Some(next_val)).await;
            }
            SettingKind::Enum(variants) => {
                if spec.key == "auth.login_mode"
                    && admin::has_human_accounts(&self.db).await.unwrap_or(false)
                {
                    self.set_err("Cannot change auth.login_mode once user accounts already exist.");
                    return;
                }
                let idx = current
                    .as_deref()
                    .and_then(|cur| variants.iter().position(|v| *v == cur))
                    .unwrap_or(0);
                let next_val = variants[(idx + 1) % variants.len()];
                self.save_setting(spec.key, Some(next_val)).await;
            }
            SettingKind::U64 | SettingKind::Text { .. } => {
                self.modal = Some(ModalState::Input(TextInputModal::new(
                    InputPurpose::EditSetting { key: spec.key },
                    format!("Edit {} ({})", spec.label, spec.key),
                    spec.description,
                    matches!(spec.kind, SettingKind::Text { nullable: true }),
                    current.unwrap_or_default(),
                )));
            }
        }
    }

    async fn reset_selected_setting(&mut self) {
        let Some(spec) = self.selected_spec() else {
            return;
        };
        if spec.key == "auth.login_mode"
            && admin::has_human_accounts(&self.db).await.unwrap_or(false)
        {
            self.set_err("Cannot reset auth.login_mode once user accounts already exist.");
            return;
        }
        match admin::settings::reset_setting_to_default(&self.store, &self.db, spec.key).await {
            Ok(updated) => {
                self.settings = updated;
                self.stats.settings_version = self.store.version();
                self.set_ok(format!(
                    "Reset '{}' to default (settings v{}).",
                    spec.key, self.stats.settings_version
                ));
            }
            Err(err) => self.set_err(format!("Reset failed: {err}")),
        }
    }

    async fn save_setting(&mut self, key: &str, raw_value: Option<&str>) {
        match admin::settings::apply_setting_value(&self.store, &self.db, key, raw_value).await {
            Ok(updated) => {
                self.settings = updated;
                self.stats.settings_version = self.store.version();
                self.set_ok(format!(
                    "Saved '{}' (settings v{}).",
                    key, self.stats.settings_version
                ));
            }
            Err(err) => self.set_err(format!("Validation/save error for '{key}': {err}")),
        }
    }

    async fn handle_modal_key(&mut self, code: KeyCode, modifiers: KeyModifiers) {
        match self.modal.take() {
            Some(ModalState::Flags(mut flags_modal)) => match code {
                KeyCode::Esc => {
                    self.set_ok("Flag edit cancelled.");
                }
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
                            self.reload_users().await;
                            self.set_ok(format!("Updated flags for '{}'.", flags_modal.username));
                        }
                        Err(err) => {
                            self.set_err(format!("Failed to update flags: {err}"));
                            self.modal = Some(ModalState::Flags(flags_modal));
                        }
                    }
                }
                _ => {
                    self.modal = Some(ModalState::Flags(flags_modal));
                }
            },
            Some(ModalState::Notice { title, lines }) => {
                if !matches!(code, KeyCode::Enter | KeyCode::Esc | KeyCode::Char(' ')) {
                    self.modal = Some(ModalState::Notice { title, lines });
                }
            }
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
                KeyCode::Esc => {
                    self.set_ok("Input cancelled.");
                }
                KeyCode::Enter => {
                    self.submit_input_modal(input_modal).await;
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
                KeyCode::Char(ch) if !modifiers.contains(KeyModifiers::CONTROL) => {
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

    async fn submit_input_modal(&mut self, modal: TextInputModal) {
        let trimmed = modal.input.trim().to_string();
        let opt = (!trimmed.is_empty()).then_some(trimmed.as_str());

        match modal.purpose.clone() {
            InputPurpose::EditSetting { key } => {
                match admin::settings::apply_setting_value(&self.store, &self.db, key, opt).await {
                    Ok(updated) => {
                        self.settings = updated;
                        self.stats.settings_version = self.store.version();
                        self.set_ok(format!(
                            "Saved '{key}' (settings v{}).",
                            self.stats.settings_version
                        ));
                    }
                    Err(err) => {
                        self.set_err(format!("{err}"));
                        self.modal = Some(ModalState::Input(modal));
                    }
                }
            }
            InputPurpose::SearchUsers => {
                self.users_search = trimmed;
                self.users_idx = 0;
                self.reload_users().await;
                self.set_ok(format!("Found {} user(s).", self.users.len()));
            }
            InputPurpose::SearchGuilds => {
                self.guilds_search = trimmed;
                self.guilds_idx = 0;
                self.reload_guilds_and_discovery().await;
                self.set_ok(format!("Found {} community(ies).", self.guilds.len()));
            }
            InputPurpose::RejectDiscovery { guild_id } => {
                match admin::guilds::reject_discovery(&self.db, &guild_id, opt).await {
                    Ok(()) => {
                        self.reload_guilds_and_discovery().await;
                        if let Ok(stats) = admin::fetch_dashboard_stats(&self.db, &self.store).await
                        {
                            self.stats = stats;
                        }
                        self.set_ok("Rejected discovery application.");
                    }
                    Err(err) => self.set_err(format!("Reject failed: {err}")),
                }
            }
            InputPurpose::RemoveDiscovery { guild_id } => {
                match admin::guilds::remove_discovery(&self.db, &guild_id, opt).await {
                    Ok(()) => {
                        self.reload_guilds_and_discovery().await;
                        if let Ok(stats) = admin::fetch_dashboard_stats(&self.db, &self.store).await
                        {
                            self.stats = stats;
                        }
                        self.set_ok("Removed guild from discovery.");
                    }
                    Err(err) => self.set_err(format!("Remove failed: {err}")),
                }
            }
        }
    }

    async fn execute_confirm_action(&mut self, action: ConfirmAction) {
        match action {
            ConfirmAction::RevokeUserSessions { user_id, username } => {
                match admin::users::revoke_user_sessions(&self.db, &user_id).await {
                    Ok(removed) => {
                        self.reload_users().await;
                        if let Ok(stats) = admin::fetch_dashboard_stats(&self.db, &self.store).await
                        {
                            self.stats = stats;
                        }
                        self.set_ok(format!("Revoked {removed} session(s) for '{username}'."));
                    }
                    Err(err) => self.set_err(format!("Failed to revoke sessions: {err}")),
                }
            }
            ConfirmAction::DeleteUser { user_id, username } => {
                match admin::users::delete_user(&self.db, &user_id).await {
                    Ok(()) => {
                        self.reload_users().await;
                        if let Ok(stats) = admin::fetch_dashboard_stats(&self.db, &self.store).await
                        {
                            self.stats = stats;
                        }
                        self.set_ok(format!("Deleted user '{username}'."));
                    }
                    Err(err) => self.set_err(format!("{err}")),
                }
            }
            ConfirmAction::DeleteGuild { guild_id, name } => {
                match admin::guilds::delete_guild(&self.db, &guild_id).await {
                    Ok(()) => {
                        self.reload_guilds_and_discovery().await;
                        if let Ok(stats) = admin::fetch_dashboard_stats(&self.db, &self.store).await
                        {
                            self.stats = stats;
                        }
                        self.set_ok(format!("Deleted community '{name}'."));
                    }
                    Err(err) => self.set_err(format!("{err}")),
                }
            }
            ConfirmAction::InstallUpdate => {
                let Some(release) = self.update_check.as_ref().map(|c| c.release.clone()) else {
                    self.set_err("No release metadata available.");
                    return;
                };
                match updater_service::apply_update(&release).await {
                    Ok(exe_path) => {
                        self.set_ok(format!(
                            "Updated {} to {}. Restart rigel-server to apply.",
                            exe_path.display(),
                            release.tag_name
                        ));
                        self.modal = Some(ModalState::Notice {
                            title: format!("Updated to {}", release.tag_name),
                            lines: vec![
                                format!("Binary replaced at: {}", exe_path.display()),
                                String::new(),
                                "Restart your rigel-server service to run the new version."
                                    .to_string(),
                                "Any new database migrations will run automatically on boot."
                                    .to_string(),
                            ],
                        });
                    }
                    Err(err) => self.set_err(format!("Update failed: {err}")),
                }
            }
        }
    }
}
