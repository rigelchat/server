use ratatui::crossterm::event::{KeyCode, KeyModifiers};
use ratatui::layout::Position;

use crate::config::AppConfig;
use crate::services::admin::system::format_bytes;
use crate::services::admin::{self, DashboardStats, guilds::GuildFilter};
use crate::services::startup_service::{self, ScopeChoice, ServiceAction};
use crate::services::storage_service::MediaStorageReport;
use crate::services::updater_service;
use crate::settings::{LoginMode, RegistrationMode, RuntimeSettings};
use crate::tui::app::{
    ActiveTab, AlertSeverity, App, AppEvent, ConsumerScope, DatabaseFocus, ENV_PARAM_COUNT,
    GuildsFocus, OverviewActionKind, OverviewAlert, OverviewFocus, RecentEntry, SettingsFocus,
    StorageFocus, SystemFocus, SystemSection, UsersFocus,
};
use crate::tui::modals::{
    ConfirmAction, CreateUserModal, EnumSelectModal, InputPurpose, ModalState, TextInputModal,
};
use crate::tui::monitor::MonitorState;
use crate::tui::settings_catalog::{
    SettingCategory, SettingKind, default_display_value, format_display_value, value_for_key,
};

pub fn build_overview_alerts(
    stats: &DashboardStats,
    monitor: &MonitorState,
    settings: &RuntimeSettings,
    config: &AppConfig,
    expired_invites: i64,
    available_update: Option<&str>,
    storage: Option<&MediaStorageReport>,
) -> Vec<OverviewAlert> {
    let mut out = Vec::new();

    if !monitor.db_online {
        out.push(OverviewAlert {
            severity: AlertSeverity::Critical,
            message: "MySQL ping failed on latest health check".to_string(),
            action_hint: None,
            action: OverviewActionKind::InfoOnly,
        });
    }
    if !monitor.server_online {
        out.push(OverviewAlert {
            severity: AlertSeverity::Critical,
            message: "HTTP/Gateway metrics endpoint unreachable (DB-only mode)".to_string(),
            action_hint: None,
            action: OverviewActionKind::InfoOnly,
        });
    }
    if stats.staff_users == 0 {
        out.push(OverviewAlert {
            severity: AlertSeverity::Critical,
            message: "No STAFF account exists yet".to_string(),
            action_hint: Some("Create Staff"),
            action: OverviewActionKind::CreateStaff,
        });
    }
    if stats.pending_discovery_apps > 0 {
        out.push(OverviewAlert {
            severity: AlertSeverity::Warning,
            message: format!(
                "{} pending discovery application(s) awaiting review",
                stats.pending_discovery_apps
            ),
            action_hint: Some("Review"),
            action: OverviewActionKind::ReviewDiscovery,
        });
    }
    if let Some(tag) = available_update {
        out.push(OverviewAlert {
            severity: AlertSeverity::Info,
            message: format!("Server update available: {tag}"),
            action_hint: Some("Updates"),
            action: OverviewActionKind::OpenUpdates,
        });
    }
    if stats.expired_sessions > 0 {
        out.push(OverviewAlert {
            severity: AlertSeverity::Warning,
            message: format!("{} expired session(s) in database", stats.expired_sessions),
            action_hint: Some("Purge"),
            action: OverviewActionKind::PurgeSessions,
        });
    }
    if expired_invites > 0 {
        out.push(OverviewAlert {
            severity: AlertSeverity::Warning,
            message: format!("{expired_invites} expired/exhausted invite(s) in database"),
            action_hint: Some("Purge"),
            action: OverviewActionKind::PurgeInvites,
        });
    }
    let cors_wildcard = config.cors_allowed_origins.is_empty()
        || config.cors_allowed_origins.iter().any(|o| o == "*");
    if cors_wildcard {
        out.push(OverviewAlert {
            severity: AlertSeverity::Warning,
            message: "CORS allows '*' (set CORS_ALLOWED_ORIGINS in .env for prod)".to_string(),
            action_hint: None,
            action: OverviewActionKind::InfoOnly,
        });
    }
    let media_used_bytes = storage
        .map(|r| r.total_bytes)
        .or_else(|| monitor.live.as_ref().map(|m| m.media_used_bytes));
    if let (Some(used), Some(limit)) = (media_used_bytes, settings.media.max_storage_bytes())
        && limit > 0
    {
        if used >= limit {
            out.push(OverviewAlert {
                severity: AlertSeverity::Critical,
                message: format!(
                    "Media storage quota exceeded: {} / {}",
                    format_bytes(used),
                    format_bytes(limit)
                ),
                action_hint: Some("Storage"),
                action: OverviewActionKind::OpenStorage,
            });
        } else {
            let pct = (used.saturating_mul(100)) / limit;
            if pct >= 85 {
                out.push(OverviewAlert {
                    severity: AlertSeverity::Warning,
                    message: format!(
                        "Media storage at {pct}% of quota ({} / {})",
                        format_bytes(used),
                        format_bytes(limit)
                    ),
                    action_hint: Some("Storage"),
                    action: OverviewActionKind::OpenStorage,
                });
            }
        }
    }

    let disk_avail_bytes = storage
        .and_then(|r| r.disk.map(|d| d.available_bytes))
        .or_else(|| monitor.live.as_ref().and_then(|m| m.disk_available_bytes));
    let min_free = settings.media.min_free_disk_bytes();
    if let Some(avail) = disk_avail_bytes
        && min_free > 0
    {
        if avail <= min_free {
            out.push(OverviewAlert {
                severity: AlertSeverity::Critical,
                message: format!(
                    "Media disk free space critically low: {} <= {} reserve",
                    format_bytes(avail),
                    format_bytes(min_free)
                ),
                action_hint: Some("Storage"),
                action: OverviewActionKind::OpenStorage,
            });
        } else if avail <= min_free.saturating_mul(2) {
            out.push(OverviewAlert {
                severity: AlertSeverity::Warning,
                message: format!(
                    "Media disk free space approaching reserve ({} free)",
                    format_bytes(avail)
                ),
                action_hint: Some("Storage"),
                action: OverviewActionKind::OpenStorage,
            });
        }
    }

    if settings.auth.registration_mode == RegistrationMode::Open {
        out.push(OverviewAlert {
            severity: AlertSeverity::Info,
            message: "Registration is OPEN to anyone".to_string(),
            action_hint: Some("Settings"),
            action: OverviewActionKind::OpenRegistrationSettings,
        });
    }
    if settings.auth.login_mode == LoginMode::Email {
        out.push(OverviewAlert {
            severity: AlertSeverity::Info,
            message: "Email login active (no SMTP password recovery configured)".to_string(),
            action_hint: None,
            action: OverviewActionKind::InfoOnly,
        });
    }

    out
}

impl App {
    pub fn overview_alerts(&self) -> Vec<OverviewAlert> {
        let expired_invites = self
            .system_snapshot
            .as_ref()
            .map_or(0, |s| s.expired_invites);
        let update_tag = self
            .update_check
            .as_ref()
            .filter(|c| c.update_available)
            .map(|c| c.release.tag_name.as_str());
        build_overview_alerts(
            &self.stats,
            &self.monitor,
            &self.settings,
            &self.config,
            expired_invites,
            update_tag,
            self.storage_report.as_ref(),
        )
    }

    pub fn overview_recent_entries(&self) -> Vec<RecentEntry> {
        let mut entries =
            Vec::with_capacity(self.stats.recent_users.len() + self.stats.recent_guilds.len());
        for u in &self.stats.recent_users {
            entries.push(RecentEntry::User {
                id: u.id.clone(),
                username: u.username.clone(),
            });
        }
        for g in &self.stats.recent_guilds {
            entries.push(RecentEntry::Guild {
                id: g.id.clone(),
                name: g.name.clone(),
            });
        }
        entries
    }

    pub async fn handle_overview_key(&mut self, code: KeyCode) {
        let alerts = self.overview_alerts();
        let recents = self.overview_recent_entries();

        match code {
            KeyCode::Left | KeyCode::Char('h') => self.overview_focus = OverviewFocus::Alerts,
            KeyCode::Right | KeyCode::Char('l') => self.overview_focus = OverviewFocus::Recent,
            KeyCode::Up | KeyCode::Char('k') => match self.overview_focus {
                OverviewFocus::Alerts => {
                    self.overview_alert_idx = self.overview_alert_idx.saturating_sub(1);
                }
                OverviewFocus::Recent => {
                    self.overview_recent_idx = self.overview_recent_idx.saturating_sub(1);
                }
            },
            KeyCode::Down | KeyCode::Char('j') => match self.overview_focus {
                OverviewFocus::Alerts => {
                    if self.overview_alert_idx + 1 < alerts.len() {
                        self.overview_alert_idx += 1;
                    }
                }
                OverviewFocus::Recent => {
                    if self.overview_recent_idx + 1 < recents.len() {
                        self.overview_recent_idx += 1;
                    }
                }
            },
            KeyCode::Enter => match self.overview_focus {
                OverviewFocus::Alerts => {
                    if let Some(alert) = alerts.get(self.overview_alert_idx) {
                        self.run_overview_action(&alert.action).await;
                    }
                }
                OverviewFocus::Recent => {
                    if let Some(entry) = recents.get(self.overview_recent_idx) {
                        match entry {
                            RecentEntry::User { id, username } => {
                                self.jump_to_user(id, username).await;
                            }
                            RecentEntry::Guild { id, name } => {
                                self.jump_to_guild(id, name).await;
                            }
                        }
                    }
                }
            },
            KeyCode::Char('p') if self.stats.pending_discovery_apps > 0 => {
                self.run_overview_action(&OverviewActionKind::ReviewDiscovery)
                    .await;
            }
            KeyCode::Char('u') => self.switch_tab(ActiveTab::Users),
            KeyCode::Char('s') => self.switch_tab(ActiveTab::Settings),
            KeyCode::Char('m') => {
                self.system_section = SystemSection::Database;
                self.switch_tab(ActiveTab::System);
            }
            _ => {}
        }
    }

    async fn run_overview_action(&mut self, action: &OverviewActionKind) {
        match action {
            OverviewActionKind::CreateStaff => {
                self.switch_tab(ActiveTab::Users);
                let email_req = self.settings.auth.login_mode == LoginMode::Email;
                let owner_hint = admin::users::default_bot_owner_hint(&self.db).await;
                self.modal = Some(ModalState::CreateUser(CreateUserModal::with_owner_hint(
                    email_req, true, owner_hint,
                )));
            }
            OverviewActionKind::ReviewDiscovery => {
                self.tab = ActiveTab::Guilds;
                self.guilds_filter = GuildFilter::PendingDiscovery;
                self.guilds_page = 0;
                self.guilds_idx = 0;
                self.reload_guilds_and_discovery().await;
                self.set_ok("Showing pending discovery applications.");
            }
            OverviewActionKind::PurgeSessions => {
                self.modal = Some(ModalState::Confirm {
                    action: ConfirmAction::PurgeExpiredSessions,
                    title: "Purge Expired Sessions".to_string(),
                    message: format!(
                        "Delete all {} expired session row(s) from user_sessions?",
                        self.stats.expired_sessions
                    ),
                });
            }
            OverviewActionKind::PurgeInvites => {
                let count = self
                    .system_snapshot
                    .as_ref()
                    .map_or(0, |s| s.expired_invites);
                self.modal = Some(ModalState::Confirm {
                    action: ConfirmAction::PurgeExpiredInvites,
                    title: "Purge Expired Invites".to_string(),
                    message: format!(
                        "Delete all {count} expired or maxed-out invite(s) from invites?"
                    ),
                });
            }
            OverviewActionKind::OpenRegistrationSettings => {
                self.tab = ActiveTab::Settings;
                self.settings_search.clear();
                self.settings_search_active = false;
                self.category_idx = SettingCategory::ALL
                    .iter()
                    .position(|c| *c == SettingCategory::Auth)
                    .unwrap_or(0);
                self.item_idx =
                    crate::tui::settings_catalog::specs_for_category(SettingCategory::Auth)
                        .iter()
                        .position(|s| s.key == "auth.registration_mode")
                        .unwrap_or(0);
                self.settings_focus = SettingsFocus::Items;
            }
            OverviewActionKind::OpenUpdates => {
                self.system_section = SystemSection::Updates;
                self.switch_tab(ActiveTab::System);
            }
            OverviewActionKind::OpenStorage => {
                self.switch_system_section(SystemSection::Storage);
                self.switch_tab(ActiveTab::System);
            }
            OverviewActionKind::InfoOnly => {}
        }
    }

    pub async fn handle_settings_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Left | KeyCode::Char('h') => self.settings_focus = SettingsFocus::Categories,
            KeyCode::Right | KeyCode::Char('l') => self.settings_focus = SettingsFocus::Items,
            KeyCode::Char('/') => {
                self.settings_search_active = true;
                self.settings_focus = SettingsFocus::Items;
            }
            KeyCode::Esc => {
                if !self.settings_search.is_empty() {
                    self.settings_search.clear();
                    self.item_idx = 0;
                    self.set_ok("Cleared settings search.");
                } else if self.settings_focus == SettingsFocus::Items {
                    self.settings_focus = SettingsFocus::Categories;
                }
            }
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
                self.prompt_reset_selected_setting().await;
            }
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
                self.modal = Some(ModalState::EnumSelect(EnumSelectModal::new(
                    spec.key,
                    spec.label,
                    spec.description,
                    variants,
                    current.as_deref(),
                )));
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

    async fn prompt_reset_selected_setting(&mut self) {
        let Some(spec) = self.selected_spec() else {
            return;
        };
        if spec.key == "auth.login_mode"
            && admin::has_human_accounts(&self.db).await.unwrap_or(false)
        {
            self.set_err("Cannot reset auth.login_mode once user accounts already exist.");
            return;
        }
        let cur = format_display_value(value_for_key(&self.settings, spec.key).as_deref());
        let def = default_display_value(spec.key);
        if cur == def {
            self.set_ok(format!("'{}' is already at default ({def}).", spec.key));
            return;
        }
        self.modal = Some(ModalState::Confirm {
            action: ConfirmAction::ResetSetting {
                key: spec.key,
                label: spec.label,
            },
            title: "Reset Setting".to_string(),
            message: format!("Reset '{}' from '{cur}' back to default '{def}'?", spec.key),
        });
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

    pub fn spawn_service_action(&mut self, action: ServiceAction) {
        if self.service_in_flight {
            self.set_err("A service command is already running.");
            return;
        }
        self.service_in_flight = true;
        let tx = self.event_tx.clone();
        tokio::spawn(async move {
            let result = tokio::task::spawn_blocking(move || {
                startup_service::control_service(ScopeChoice::Auto, action)
            })
            .await
            .unwrap_or_else(|e| Err(format!("Service worker failed: {e}")));
            let _ = tx.send(AppEvent::ServiceActionFinished { action, result });
        });
    }

    fn max_release_notes_scroll(&self) -> u16 {
        let Some(ref check) = self.update_check else {
            return 0;
        };
        crate::tui::ui_system::format_release_notes(&check.release.body)
            .len()
            .saturating_add(3)
            .saturating_sub(6)
            .min(usize::from(u16::MAX)) as u16
    }

    fn storage_len(&self) -> usize {
        self.system_snapshot.as_ref().map_or(0, |s| s.tables.len())
    }

    fn migrations_len(&self) -> usize {
        self.system_snapshot
            .as_ref()
            .map_or(0, |s| s.migrations.len())
    }

    fn storage_cat_len(&self) -> usize {
        self.storage_report
            .as_ref()
            .map_or(0, |r| r.categories.len())
    }

    fn storage_consumer_len(&self) -> usize {
        let Some(report) = self.storage_report.as_ref() else {
            return 0;
        };
        match self.storage_consumer_scope {
            ConsumerScope::Guilds => report.top_guilds.len(),
            ConsumerScope::Users => report.top_users.len(),
        }
    }

    fn switch_system_section(&mut self, next: SystemSection) {
        self.system_section = next;
        self.release_notes_scroll = 0;
        if next == SystemSection::Service && self.service_status.is_none() {
            self.spawn_service_action(ServiceAction::Status);
        } else if next == SystemSection::Storage
            && self.storage_report.is_none()
            && !self.storage_scanning
        {
            self.spawn_storage_report_load();
        }
    }

    pub async fn handle_system_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Left | KeyCode::Char('h') => self.system_focus = SystemFocus::Sections,
            KeyCode::Right | KeyCode::Char('l') => self.system_focus = SystemFocus::Content,
            KeyCode::Char('[' | '<') => {
                if self.system_focus == SystemFocus::Content
                    && self.system_section == SystemSection::Database
                {
                    self.database_focus = match self.database_focus {
                        DatabaseFocus::Storage => DatabaseFocus::Migrations,
                        DatabaseFocus::Migrations => DatabaseFocus::Storage,
                    };
                } else if self.system_focus == SystemFocus::Content
                    && self.system_section == SystemSection::Storage
                {
                    self.storage_focus = match self.storage_focus {
                        StorageFocus::Categories => StorageFocus::Consumers,
                        StorageFocus::Consumers => StorageFocus::Categories,
                    };
                } else {
                    self.switch_system_section(self.system_section.prev());
                }
            }
            KeyCode::Char(']' | '>') => {
                if self.system_focus == SystemFocus::Content
                    && self.system_section == SystemSection::Database
                {
                    self.database_focus = match self.database_focus {
                        DatabaseFocus::Storage => DatabaseFocus::Migrations,
                        DatabaseFocus::Migrations => DatabaseFocus::Storage,
                    };
                } else if self.system_focus == SystemFocus::Content
                    && self.system_section == SystemSection::Storage
                {
                    self.storage_focus = match self.storage_focus {
                        StorageFocus::Categories => StorageFocus::Consumers,
                        StorageFocus::Consumers => StorageFocus::Categories,
                    };
                } else {
                    self.switch_system_section(self.system_section.next());
                }
            }
            KeyCode::Up | KeyCode::Char('k') => match self.system_focus {
                SystemFocus::Sections => self.switch_system_section(self.system_section.prev()),
                SystemFocus::Content => match self.system_section {
                    SystemSection::Updates => {
                        self.release_notes_scroll = self.release_notes_scroll.saturating_sub(1);
                    }
                    SystemSection::Database => match self.database_focus {
                        DatabaseFocus::Storage => {
                            self.storage_idx = self.storage_idx.saturating_sub(1);
                        }
                        DatabaseFocus::Migrations => {
                            self.migrations_idx = self.migrations_idx.saturating_sub(1);
                        }
                    },
                    SystemSection::Storage => match self.storage_focus {
                        StorageFocus::Categories => {
                            self.storage_cat_idx = self.storage_cat_idx.saturating_sub(1);
                        }
                        StorageFocus::Consumers => {
                            self.storage_consumer_idx = self.storage_consumer_idx.saturating_sub(1);
                        }
                    },
                    SystemSection::Environment => {
                        self.env_idx = self.env_idx.saturating_sub(1);
                    }
                    SystemSection::Service => {}
                },
            },
            KeyCode::Down | KeyCode::Char('j') => match self.system_focus {
                SystemFocus::Sections => self.switch_system_section(self.system_section.next()),
                SystemFocus::Content => match self.system_section {
                    SystemSection::Updates => {
                        let max_s = self.max_release_notes_scroll();
                        self.release_notes_scroll =
                            self.release_notes_scroll.saturating_add(1).min(max_s);
                    }
                    SystemSection::Database => match self.database_focus {
                        DatabaseFocus::Storage => {
                            let len = self.storage_len();
                            if self.storage_idx + 1 < len {
                                self.storage_idx += 1;
                            }
                        }
                        DatabaseFocus::Migrations => {
                            let len = self.migrations_len();
                            if self.migrations_idx + 1 < len {
                                self.migrations_idx += 1;
                            }
                        }
                    },
                    SystemSection::Storage => match self.storage_focus {
                        StorageFocus::Categories => {
                            let len = self.storage_cat_len();
                            if self.storage_cat_idx + 1 < len {
                                self.storage_cat_idx += 1;
                            }
                        }
                        StorageFocus::Consumers => {
                            let len = self.storage_consumer_len();
                            if self.storage_consumer_idx + 1 < len {
                                self.storage_consumer_idx += 1;
                            }
                        }
                    },
                    SystemSection::Environment => {
                        if self.env_idx + 1 < ENV_PARAM_COUNT {
                            self.env_idx += 1;
                        }
                    }
                    SystemSection::Service => {}
                },
            },
            KeyCode::PageDown => match self.system_section {
                SystemSection::Updates => {
                    let max_s = self.max_release_notes_scroll();
                    self.release_notes_scroll =
                        self.release_notes_scroll.saturating_add(6).min(max_s);
                }
                SystemSection::Database => match self.database_focus {
                    DatabaseFocus::Storage => {
                        let max_i = self.storage_len().saturating_sub(1);
                        self.storage_idx = (self.storage_idx + 6).min(max_i);
                    }
                    DatabaseFocus::Migrations => {
                        let max_i = self.migrations_len().saturating_sub(1);
                        self.migrations_idx = (self.migrations_idx + 6).min(max_i);
                    }
                },
                SystemSection::Storage => match self.storage_focus {
                    StorageFocus::Categories => {
                        let max_i = self.storage_cat_len().saturating_sub(1);
                        self.storage_cat_idx = (self.storage_cat_idx + 6).min(max_i);
                    }
                    StorageFocus::Consumers => {
                        let max_i = self.storage_consumer_len().saturating_sub(1);
                        self.storage_consumer_idx = (self.storage_consumer_idx + 6).min(max_i);
                    }
                },
                SystemSection::Environment => {
                    self.env_idx = (self.env_idx + 5).min(ENV_PARAM_COUNT - 1);
                }
                SystemSection::Service => {}
            },
            KeyCode::PageUp => match self.system_section {
                SystemSection::Updates => {
                    self.release_notes_scroll = self.release_notes_scroll.saturating_sub(6);
                }
                SystemSection::Database => match self.database_focus {
                    DatabaseFocus::Storage => {
                        self.storage_idx = self.storage_idx.saturating_sub(6);
                    }
                    DatabaseFocus::Migrations => {
                        self.migrations_idx = self.migrations_idx.saturating_sub(6);
                    }
                },
                SystemSection::Storage => match self.storage_focus {
                    StorageFocus::Categories => {
                        self.storage_cat_idx = self.storage_cat_idx.saturating_sub(6);
                    }
                    StorageFocus::Consumers => {
                        self.storage_consumer_idx = self.storage_consumer_idx.saturating_sub(6);
                    }
                },
                SystemSection::Environment => {
                    self.env_idx = self.env_idx.saturating_sub(5);
                }
                SystemSection::Service => {}
            },
            KeyCode::Enter if self.system_focus == SystemFocus::Sections => {
                self.system_focus = SystemFocus::Content;
            }
            KeyCode::Enter
                if self.system_focus == SystemFocus::Content
                    && self.system_section == SystemSection::Storage =>
            {
                if self.storage_focus == StorageFocus::Categories {
                    self.storage_focus = StorageFocus::Consumers;
                } else if let Some(report) = &self.storage_report {
                    match self.storage_consumer_scope {
                        ConsumerScope::Guilds => {
                            if let Some(g) =
                                report.top_guilds.get(self.storage_consumer_idx).cloned()
                            {
                                self.jump_to_guild(&g.guild_id, &g.guild_name).await;
                            }
                        }
                        ConsumerScope::Users => {
                            if let Some(u) =
                                report.top_users.get(self.storage_consumer_idx).cloned()
                            {
                                self.jump_to_user(&u.user_id, &u.username).await;
                            }
                        }
                    }
                }
            }
            KeyCode::Esc if self.system_focus == SystemFocus::Content => {
                self.system_focus = SystemFocus::Sections;
            }
            KeyCode::Char('p') if self.system_section == SystemSection::Updates => {
                let next_val = !self.settings.updates.include_prerelease;
                let next_str = if next_val { "true" } else { "false" };
                match admin::settings::apply_setting_value(
                    &self.store,
                    &self.db,
                    "updates.include_prerelease",
                    Some(next_str),
                )
                .await
                {
                    Ok(updated) => {
                        self.settings = updated;
                        self.stats.settings_version = self.store.version();
                        self.set_ok(format!(
                            "Saved 'updates.include_prerelease' = {next_val} (settings v{}).",
                            self.stats.settings_version
                        ));
                    }
                    Err(err) => self.set_err(format!("Failed to save setting: {err}")),
                }
            }
            KeyCode::Char('a') if self.system_section == SystemSection::Updates => {
                let next_val = !self.settings.updates.auto_update;
                let next_str = if next_val { "true" } else { "false" };
                match admin::settings::apply_setting_value(
                    &self.store,
                    &self.db,
                    "updates.auto_update",
                    Some(next_str),
                )
                .await
                {
                    Ok(updated) => {
                        self.settings = updated;
                        self.stats.settings_version = self.store.version();
                        self.set_ok(format!(
                            "Saved 'updates.auto_update' = {next_val} (settings v{}).",
                            self.stats.settings_version
                        ));
                    }
                    Err(err) => self.set_err(format!("Failed to save setting: {err}")),
                }
            }
            KeyCode::Char('p') if self.system_section == SystemSection::Storage => {
                let default_days = self.settings.media.attachment_retention_days.max(30);
                self.modal = Some(ModalState::Input(TextInputModal::new(
                    InputPurpose::PurgeOldAttachments,
                    "Purge Old Message Attachments",
                    "Delete message attachments older than N days (DB rows + disk files):",
                    false,
                    default_days.to_string(),
                )));
            }
            KeyCode::Char('w') if self.system_section == SystemSection::Storage => {
                let tmp_summary = self
                    .storage_report
                    .as_ref()
                    .and_then(|r| r.categories.iter().find(|c| c.folder == "tmp"))
                    .map(|c| format!(" ({} files, {})", c.files, format_bytes(c.bytes)))
                    .unwrap_or_default();
                self.modal = Some(ModalState::Confirm {
                    action: ConfirmAction::PurgeMediaTmp,
                    title: "Clean Temporary Upload Files".to_string(),
                    message: format!(
                        "Remove stale upload files older than 1 hour from media_dir/tmp{tmp_summary}?"
                    ),
                });
            }
            KeyCode::Char('t') if self.system_section == SystemSection::Storage => {
                self.storage_consumer_scope = match self.storage_consumer_scope {
                    ConsumerScope::Guilds => ConsumerScope::Users,
                    ConsumerScope::Users => ConsumerScope::Guilds,
                };
                self.storage_consumer_idx = 0;
                self.storage_focus = StorageFocus::Consumers;
                self.system_focus = SystemFocus::Content;
                self.set_ok(match self.storage_consumer_scope {
                    ConsumerScope::Guilds => "Showing top attachment-consuming communities.",
                    ConsumerScope::Users => "Showing top attachment-consuming users.",
                });
            }
            KeyCode::Char('x') if self.system_section == SystemSection::Storage => {
                let Some(report) = &self.storage_report else {
                    self.set_err("Wait for the storage scan to finish first.");
                    return;
                };
                if self.storage_focus == StorageFocus::Categories {
                    if report
                        .categories
                        .get(self.storage_cat_idx)
                        .is_some_and(|c| c.folder == "tmp")
                    {
                        self.modal = Some(ModalState::Confirm {
                            action: ConfirmAction::PurgeMediaTmp,
                            title: "Clean Temporary Upload Files".to_string(),
                            message: "Remove stale files older than 1 hour from media_dir/tmp?"
                                .to_string(),
                        });
                    } else {
                        self.set_err(
                            "Select a community or user in the right pane (< > or click) to purge its attachments.",
                        );
                    }
                    return;
                }
                match self.storage_consumer_scope {
                    ConsumerScope::Guilds => {
                        if let Some(g) = report.top_guilds.get(self.storage_consumer_idx).cloned() {
                            self.modal = Some(ModalState::Confirm {
                                action: ConfirmAction::PurgeGuildAttachments {
                                    guild_id: g.guild_id,
                                    name: g.guild_name.clone(),
                                },
                                title: "Purge Community Attachments".to_string(),
                                message: format!(
                                    "Permanently delete {} attachments ({}) from {}?",
                                    g.attachment_count,
                                    format_bytes(g.total_bytes),
                                    g.guild_name
                                ),
                            });
                        } else {
                            self.set_err("No attachment-consuming community selected.");
                        }
                    }
                    ConsumerScope::Users => {
                        if let Some(u) = report.top_users.get(self.storage_consumer_idx).cloned() {
                            self.modal = Some(ModalState::Confirm {
                                action: ConfirmAction::PurgeUserAttachments {
                                    user_id: u.user_id,
                                    username: u.username.clone(),
                                },
                                title: "Purge User Attachments".to_string(),
                                message: format!(
                                    "Permanently delete {} attachments ({}) uploaded by {}?",
                                    u.attachment_count,
                                    format_bytes(u.total_bytes),
                                    u.username
                                ),
                            });
                        } else {
                            self.set_err("No attachment-consuming user selected.");
                        }
                    }
                }
            }
            KeyCode::Char('c') => {
                if self.system_section == SystemSection::Service {
                    self.spawn_service_action(ServiceAction::Status);
                    return;
                }
                if self.update_checking || self.update_installing {
                    self.set_err("An update operation is already in progress.");
                    return;
                }
                self.switch_system_section(SystemSection::Updates);
                self.update_checking = true;
                self.set_ok("Checking GitHub Releases in background...");
                let include_pre = self.settings.updates.include_prerelease;
                let tx = self.event_tx.clone();
                tokio::spawn(async move {
                    let res = updater_service::check_for_updates(include_pre).await;
                    let _ = tx.send(AppEvent::UpdateChecked(res));
                });
            }
            KeyCode::Char('u') if self.system_section == SystemSection::Updates => {
                if self.update_checking || self.update_installing {
                    self.set_err("An update operation is already in progress.");
                    return;
                }
                let Some(ref check) = self.update_check else {
                    self.set_err("Press [c] first to check GitHub Releases.");
                    return;
                };
                let Some(ref asset) = check.release.archive_asset else {
                    self.set_err("No compatible binary archive found for this platform.");
                    return;
                };
                if !asset.name.ends_with(".tar.gz") {
                    self.set_err(format!(
                        "In-place update supports .tar.gz only; download {} manually.",
                        asset.name
                    ));
                    return;
                }
                self.modal = Some(ModalState::Confirm {
                    action: ConfirmAction::InstallUpdate,
                    title: "Install Update".to_string(),
                    message: format!(
                        "Download, SHA-256 verify, and replace binary with {}? Restart rigel-server afterwards.",
                        check.release.tag_name
                    ),
                });
            }
            KeyCode::Char('m') | KeyCode::Char('s')
                if code == KeyCode::Char('m') || self.system_section == SystemSection::Database =>
            {
                self.modal = Some(ModalState::Confirm {
                    action: ConfirmAction::PurgeExpiredSessions,
                    title: "Purge Expired Sessions".to_string(),
                    message: format!(
                        "Delete all {} expired session row(s) from user_sessions?",
                        self.stats.expired_sessions
                    ),
                });
            }
            KeyCode::Char('i') if self.system_section == SystemSection::Database => {
                let count = self
                    .system_snapshot
                    .as_ref()
                    .map_or(0, |s| s.expired_invites);
                self.modal = Some(ModalState::Confirm {
                    action: ConfirmAction::PurgeExpiredInvites,
                    title: "Purge Expired Invites".to_string(),
                    message: format!(
                        "Delete all {count} expired or maxed-out invite(s) from invites?"
                    ),
                });
            }
            KeyCode::Char('e') if self.system_section == SystemSection::Database => {
                self.modal = Some(ModalState::Confirm {
                    action: ConfirmAction::ResetEmojiCache,
                    title: "Reset Twemoji Cache".to_string(),
                    message: "Remove static/emoji/.ready so Twemoji SVGs re-download on the next server start?"
                        .to_string(),
                });
            }
            KeyCode::Char('i') if self.system_section == SystemSection::Service => {
                self.modal = Some(ModalState::Confirm {
                    action: ConfirmAction::InstallService,
                    title: "Install OS Service".to_string(),
                    message: "Register rigel-server as an OS startup service for the current executable and working directory?".to_string(),
                });
            }
            KeyCode::Char('u') if self.system_section == SystemSection::Service => {
                self.modal = Some(ModalState::Confirm {
                    action: ConfirmAction::UninstallService,
                    title: "Uninstall OS Service".to_string(),
                    message: "Remove the registered rigel-server OS startup service configuration?"
                        .to_string(),
                });
            }
            KeyCode::Char('s') if self.system_section == SystemSection::Service => {
                self.modal = Some(ModalState::Confirm {
                    action: ConfirmAction::ControlService {
                        action: ServiceAction::Start,
                    },
                    title: "Start OS Service".to_string(),
                    message: "Start the registered rigel-server OS service now?".to_string(),
                });
            }
            KeyCode::Char('t') if self.system_section == SystemSection::Service => {
                self.modal = Some(ModalState::Confirm {
                    action: ConfirmAction::ControlService {
                        action: ServiceAction::Stop,
                    },
                    title: "Stop OS Service".to_string(),
                    message:
                        "Stop the running rigel-server OS service? Active clients will disconnect."
                            .to_string(),
                });
            }
            KeyCode::Char('x') if self.system_section == SystemSection::Service => {
                self.modal = Some(ModalState::Confirm {
                    action: ConfirmAction::ControlService {
                        action: ServiceAction::Restart,
                    },
                    title: "Restart OS Service".to_string(),
                    message: "Restart the rigel-server OS service now? Existing sessions will briefly reconnect."
                        .to_string(),
                });
            }
            _ => {}
        }
    }

    pub async fn handle_inline_search_key(&mut self, code: KeyCode, modifiers: KeyModifiers) {
        if self.tab == ActiveTab::Settings && self.settings_search_active {
            match code {
                KeyCode::Esc => {
                    self.settings_search_active = false;
                    if !self.settings_search.is_empty() {
                        self.settings_search.clear();
                        self.item_idx = 0;
                        self.set_ok("Cleared settings search.");
                    }
                }
                KeyCode::Enter | KeyCode::Down => {
                    self.settings_search_active = false;
                    self.settings_focus = SettingsFocus::Items;
                }
                KeyCode::Backspace => {
                    self.settings_search.pop();
                    self.item_idx = 0;
                }
                KeyCode::Char('u') if modifiers.contains(KeyModifiers::CONTROL) => {
                    self.settings_search.clear();
                    self.item_idx = 0;
                }
                KeyCode::Char(ch)
                    if !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                {
                    self.settings_search.push(ch);
                    self.item_idx = 0;
                }
                _ => {}
            }
            return;
        }

        if self.tab == ActiveTab::Users && self.users_search_active {
            match code {
                KeyCode::Esc => {
                    self.users_search_active = false;
                    self.users_search_buf = self.users_search.clone();
                }
                KeyCode::Enter => {
                    self.users_search_active = false;
                    self.users_search = self.users_search_buf.trim().to_string();
                    self.users_page = 0;
                    self.users_idx = 0;
                    self.reload_users().await;
                    self.set_ok(format!("Found {} matching user(s).", self.users_total));
                }
                KeyCode::Backspace => {
                    self.users_search_buf.pop();
                }
                KeyCode::Char('u') if modifiers.contains(KeyModifiers::CONTROL) => {
                    self.users_search_buf.clear();
                }
                KeyCode::Char(ch)
                    if !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                {
                    self.users_search_buf.push(ch);
                }
                _ => {}
            }
            return;
        }

        if self.tab == ActiveTab::Guilds && self.guilds_search_active {
            match code {
                KeyCode::Esc => {
                    self.guilds_search_active = false;
                    self.guilds_search_buf = self.guilds_search.clone();
                }
                KeyCode::Enter => {
                    self.guilds_search_active = false;
                    self.guilds_search = self.guilds_search_buf.trim().to_string();
                    self.guilds_page = 0;
                    self.guilds_idx = 0;
                    self.reload_guilds_and_discovery().await;
                    self.set_ok(format!(
                        "Found {} matching community(ies).",
                        self.guilds_total
                    ));
                }
                KeyCode::Backspace => {
                    self.guilds_search_buf.pop();
                }
                KeyCode::Char('u') if modifiers.contains(KeyModifiers::CONTROL) => {
                    self.guilds_search_buf.clear();
                }
                KeyCode::Char(ch)
                    if !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                {
                    self.guilds_search_buf.push(ch);
                }
                _ => {}
            }
        }
    }

    pub async fn handle_mouse_click(&mut self, pos: Position) {
        match self.tab {
            ActiveTab::Overview => {
                if self.hit_map.overview_alerts_area.contains(pos) {
                    self.overview_focus = OverviewFocus::Alerts;
                    let alert_rows = self.hit_map.overview_alert_rows.clone();
                    for (rect, idx) in alert_rows {
                        if rect.contains(pos) {
                            let same = self.overview_alert_idx == idx;
                            self.overview_alert_idx = idx;
                            if same {
                                let alerts = self.overview_alerts();
                                if let Some(alert) = alerts.get(idx) {
                                    self.run_overview_action(&alert.action).await;
                                }
                            }
                            return;
                        }
                    }
                } else if self.hit_map.overview_recent_area.contains(pos) {
                    self.overview_focus = OverviewFocus::Recent;
                    let recent_rows = self.hit_map.overview_recent_rows.clone();
                    for (rect, idx) in recent_rows {
                        if rect.contains(pos) {
                            let same = self.overview_recent_idx == idx;
                            self.overview_recent_idx = idx;
                            if same {
                                let entries = self.overview_recent_entries();
                                if let Some(entry) = entries.get(idx) {
                                    match entry {
                                        RecentEntry::User { id, username } => {
                                            self.jump_to_user(id, username).await;
                                        }
                                        RecentEntry::Guild { id, name } => {
                                            self.jump_to_guild(id, name).await;
                                        }
                                    }
                                }
                            }
                            return;
                        }
                    }
                }
            }
            ActiveTab::Settings => {
                if self.hit_map.settings_search_bar.contains(pos) {
                    self.settings_search_active = true;
                    self.settings_focus = SettingsFocus::Items;
                    return;
                }
                self.settings_search_active = false;
                if self.hit_map.settings_cats.outer.contains(pos) {
                    self.settings_focus = SettingsFocus::Categories;
                    let body = self.hit_map.settings_cats.body;
                    if body.contains(pos) {
                        let idx = self.settings_cat_state.offset() + (pos.y - body.y) as usize;
                        if idx < SettingCategory::ALL.len() {
                            self.category_idx = idx;
                            self.item_idx = 0;
                        }
                    }
                } else if self.hit_map.settings_items.outer.contains(pos) {
                    self.settings_focus = SettingsFocus::Items;
                    let body = self.hit_map.settings_items.body;
                    if body.contains(pos) {
                        let idx = self.settings_item_state.offset() + (pos.y - body.y) as usize;
                        if idx < self.current_specs().len() {
                            self.item_idx = idx;
                        }
                    }
                }
            }
            ActiveTab::Users => {
                if self.hit_map.users_search_bar.contains(pos) {
                    self.users_search_active = true;
                    self.users_focus = UsersFocus::List;
                    return;
                }
                self.users_search_active = false;
                for &(rect, subtab) in &self.hit_map.users_subtabs.clone() {
                    if rect.contains(pos) {
                        self.users_focus = UsersFocus::Detail;
                        self.user_detail_tab = subtab;
                        self.user_detail_idx = 0;
                        return;
                    }
                }
                if self.hit_map.users_list.outer.contains(pos) {
                    self.users_focus = UsersFocus::List;
                    let body = self.hit_map.users_list.body;
                    if body.contains(pos) {
                        let idx = self.users_list_state.offset() + (pos.y - body.y) as usize;
                        if idx < self.users.len() && idx != self.users_idx {
                            self.users_idx = idx;
                            self.spawn_user_snapshot_load();
                        }
                    }
                } else if self.hit_map.users_detail_area.contains(pos) {
                    self.users_focus = UsersFocus::Detail;
                    let body = self.hit_map.users_detail_rows.body;
                    if body.contains(pos) {
                        let idx = self.users_detail_state.offset() + (pos.y - body.y) as usize;
                        if idx < self.current_user_subtab_len() {
                            self.user_detail_idx = idx;
                        }
                    }
                }
            }
            ActiveTab::Guilds => {
                if self.hit_map.guilds_search_bar.contains(pos) {
                    self.guilds_search_active = true;
                    self.guilds_focus = GuildsFocus::List;
                    return;
                }
                self.guilds_search_active = false;
                for &(rect, subtab) in &self.hit_map.guilds_subtabs.clone() {
                    if rect.contains(pos) {
                        self.guilds_focus = GuildsFocus::Detail;
                        self.guild_detail_tab = subtab;
                        self.guild_detail_idx = 0;
                        return;
                    }
                }
                if self.hit_map.guilds_list.outer.contains(pos) {
                    self.guilds_focus = GuildsFocus::List;
                    let body = self.hit_map.guilds_list.body;
                    if body.contains(pos) {
                        let idx = self.guilds_list_state.offset() + (pos.y - body.y) as usize;
                        if idx < self.guilds.len() && idx != self.guilds_idx {
                            self.guilds_idx = idx;
                            self.spawn_guild_snapshot_load();
                        }
                    }
                } else if self.hit_map.guilds_detail_area.contains(pos) {
                    self.guilds_focus = GuildsFocus::Detail;
                    let body = self.hit_map.guilds_detail_rows.body;
                    if body.contains(pos) {
                        let idx = self.guilds_detail_state.offset() + (pos.y - body.y) as usize;
                        if idx < self.current_guild_subtab_len() {
                            self.guild_detail_idx = idx;
                        }
                    }
                }
            }
            ActiveTab::System => {
                if self.hit_map.system_menu.outer.contains(pos) {
                    self.system_focus = SystemFocus::Sections;
                    let body = self.hit_map.system_menu.body;
                    if body.contains(pos) {
                        let idx = self.system_menu_state.offset() + (pos.y - body.y) as usize;
                        if let Some(&sec) = SystemSection::ALL.get(idx) {
                            self.switch_system_section(sec);
                        }
                    }
                } else if self.hit_map.system_storage.outer.contains(pos) {
                    self.system_focus = SystemFocus::Content;
                    self.database_focus = DatabaseFocus::Storage;
                    let body = self.hit_map.system_storage.body;
                    if body.contains(pos) {
                        let idx = self.storage_table_state.offset() + (pos.y - body.y) as usize;
                        if idx < self.storage_len() {
                            self.storage_idx = idx;
                        }
                    }
                } else if self.hit_map.system_migrations.outer.contains(pos) {
                    self.system_focus = SystemFocus::Content;
                    self.database_focus = DatabaseFocus::Migrations;
                    let body = self.hit_map.system_migrations.body;
                    if body.contains(pos) {
                        let idx = self.migrations_table_state.offset() + (pos.y - body.y) as usize;
                        if idx < self.migrations_len() {
                            self.migrations_idx = idx;
                        }
                    }
                } else if self.hit_map.system_env.outer.contains(pos) {
                    self.system_focus = SystemFocus::Content;
                    let body = self.hit_map.system_env.body;
                    if body.contains(pos) {
                        let idx = self.env_table_state.offset() + (pos.y - body.y) as usize;
                        if idx < ENV_PARAM_COUNT {
                            self.env_idx = idx;
                        }
                    }
                } else if self.hit_map.system_storage_cats.outer.contains(pos) {
                    self.system_focus = SystemFocus::Content;
                    self.storage_focus = StorageFocus::Categories;
                    let body = self.hit_map.system_storage_cats.body;
                    if body.contains(pos) {
                        let idx = self.storage_cat_state.offset() + (pos.y - body.y) as usize;
                        if idx < self.storage_cat_len() {
                            self.storage_cat_idx = idx;
                        }
                    }
                } else if self.hit_map.system_storage_consumers.outer.contains(pos) {
                    self.system_focus = SystemFocus::Content;
                    self.storage_focus = StorageFocus::Consumers;
                    let body = self.hit_map.system_storage_consumers.body;
                    if body.contains(pos) {
                        let idx = self.storage_consumer_state.offset() + (pos.y - body.y) as usize;
                        if idx < self.storage_consumer_len() {
                            self.storage_consumer_idx = idx;
                        }
                    }
                } else if self.hit_map.system_content_area.contains(pos) {
                    self.system_focus = SystemFocus::Content;
                }
            }
            ActiveTab::Monitor => {}
        }
    }

    pub fn handle_mouse_scroll(&mut self, pos: Position, up: bool) {
        let step_idx = |cur: usize, len: usize| -> usize {
            if len == 0 {
                0
            } else if up {
                cur.saturating_sub(1)
            } else {
                (cur + 1).min(len - 1)
            }
        };

        match self.tab {
            ActiveTab::Overview => {
                if self.hit_map.overview_alerts_area.contains(pos) {
                    self.overview_alert_idx =
                        step_idx(self.overview_alert_idx, self.overview_alerts().len());
                } else if self.hit_map.overview_recent_area.contains(pos) {
                    self.overview_recent_idx = step_idx(
                        self.overview_recent_idx,
                        self.overview_recent_entries().len(),
                    );
                }
            }
            ActiveTab::Settings => {
                if self.hit_map.settings_items.outer.contains(pos) {
                    self.item_idx = step_idx(self.item_idx, self.current_specs().len());
                } else if self.hit_map.settings_cats.outer.contains(pos) {
                    let next = step_idx(self.category_idx, SettingCategory::ALL.len());
                    if next != self.category_idx {
                        self.category_idx = next;
                        self.item_idx = 0;
                    }
                }
            }
            ActiveTab::Users => {
                if self.hit_map.users_list.outer.contains(pos) {
                    let next = step_idx(self.users_idx, self.users.len());
                    if next != self.users_idx {
                        self.users_idx = next;
                        self.spawn_user_snapshot_load();
                    }
                } else if self.hit_map.users_detail_area.contains(pos) {
                    self.user_detail_idx =
                        step_idx(self.user_detail_idx, self.current_user_subtab_len());
                }
            }
            ActiveTab::Guilds => {
                if self.hit_map.guilds_list.outer.contains(pos) {
                    let next = step_idx(self.guilds_idx, self.guilds.len());
                    if next != self.guilds_idx {
                        self.guilds_idx = next;
                        self.spawn_guild_snapshot_load();
                    }
                } else if self.hit_map.guilds_detail_area.contains(pos) {
                    self.guild_detail_idx =
                        step_idx(self.guild_detail_idx, self.current_guild_subtab_len());
                }
            }
            ActiveTab::System => match self.system_section {
                SystemSection::Updates if self.hit_map.system_content_area.contains(pos) => {
                    if up {
                        self.release_notes_scroll = self.release_notes_scroll.saturating_sub(2);
                    } else {
                        let max_s = self.max_release_notes_scroll();
                        self.release_notes_scroll =
                            self.release_notes_scroll.saturating_add(2).min(max_s);
                    }
                }
                SystemSection::Database => {
                    if self.hit_map.system_storage.outer.contains(pos) {
                        self.database_focus = DatabaseFocus::Storage;
                        self.storage_idx = step_idx(self.storage_idx, self.storage_len());
                    } else if self.hit_map.system_migrations.outer.contains(pos) {
                        self.database_focus = DatabaseFocus::Migrations;
                        self.migrations_idx = step_idx(self.migrations_idx, self.migrations_len());
                    }
                }
                SystemSection::Environment if self.hit_map.system_env.outer.contains(pos) => {
                    self.env_idx = step_idx(self.env_idx, ENV_PARAM_COUNT);
                }
                SystemSection::Storage => {
                    if self.hit_map.system_storage_cats.outer.contains(pos) {
                        self.storage_focus = StorageFocus::Categories;
                        self.storage_cat_idx =
                            step_idx(self.storage_cat_idx, self.storage_cat_len());
                    } else if self.hit_map.system_storage_consumers.outer.contains(pos) {
                        self.storage_focus = StorageFocus::Consumers;
                        self.storage_consumer_idx =
                            step_idx(self.storage_consumer_idx, self.storage_consumer_len());
                    }
                }
                _ => {}
            },
            ActiveTab::Monitor => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::admin::DashboardStats;
    use crate::settings::{RuntimeAuthSettings, RuntimeSettings};

    fn dummy_config() -> AppConfig {
        AppConfig {
            host: "127.0.0.1".into(),
            port: 3000,
            public_http_url: "http://127.0.0.1:3000".into(),
            public_ws_url: "ws://127.0.0.1:3000/gateway".into(),
            cors_allowed_origins: vec!["https://chat.example.com".into()],
            trusted_proxies: vec![],
            database_url: "mysql://rigel:secret@127.0.0.1:3306/rigel".into(),
            db_max_connections: 8,
            media_dir: "static/media".into(),
            auth_secret: "secret_key_for_testing_purposes_only_32b".into(),
            klipy_api_key: None,
        }
    }

    #[test]
    fn overview_alerts_prioritize_critical_and_skip_clean_noise() {
        let cfg = dummy_config();
        let mut monitor = MonitorState::new(&cfg);
        monitor.server_online = true;
        monitor.db_online = true;

        let stats = DashboardStats {
            staff_users: 1,
            pending_discovery_apps: 0,
            expired_sessions: 0,
            ..Default::default()
        };
        let settings = RuntimeSettings {
            auth: RuntimeAuthSettings {
                registration_mode: RegistrationMode::Closed,
                login_mode: LoginMode::Username,
                ..Default::default()
            },
            ..Default::default()
        };

        let clean = build_overview_alerts(&stats, &monitor, &settings, &cfg, 0, None, None);
        assert!(clean.is_empty());

        let mut bad_stats = stats;
        bad_stats.staff_users = 0;
        bad_stats.pending_discovery_apps = 2;
        monitor.server_online = false;
        let alerts = build_overview_alerts(
            &bad_stats,
            &monitor,
            &settings,
            &cfg,
            3,
            Some("v0.2.0"),
            None,
        );
        assert_eq!(alerts[0].severity, AlertSeverity::Critical);
        assert!(
            alerts
                .iter()
                .any(|a| a.action == OverviewActionKind::CreateStaff)
        );
        assert!(
            alerts
                .iter()
                .any(|a| a.action == OverviewActionKind::ReviewDiscovery)
        );
        assert!(
            alerts
                .iter()
                .any(|a| a.action == OverviewActionKind::PurgeInvites)
        );
        assert!(
            alerts
                .iter()
                .any(|a| a.action == OverviewActionKind::OpenUpdates)
        );
    }

    #[test]
    fn overview_alerts_flag_media_quota_and_low_disk_reserve() {
        use crate::services::storage_service::VolumeDiskStats;

        let cfg = dummy_config();
        let mut monitor = MonitorState::new(&cfg);
        monitor.server_online = true;
        monitor.db_online = true;

        let stats = DashboardStats {
            staff_users: 1,
            ..Default::default()
        };
        let mut settings = RuntimeSettings {
            auth: RuntimeAuthSettings {
                registration_mode: RegistrationMode::Closed,
                login_mode: LoginMode::Username,
                ..Default::default()
            },
            ..Default::default()
        };
        settings.media.max_storage_mib = 100;
        settings.media.min_free_disk_mib = 512;

        let make_report = |total_bytes: u64, available_bytes: u64| MediaStorageReport {
            media_dir: cfg.media_dir.clone(),
            scanned_at_ms: 1,
            categories: Vec::new(),
            total_bytes,
            total_files: 1,
            disk: Some(VolumeDiskStats {
                total_bytes: 10 * 1024 * 1024 * 1024,
                used_bytes: (10 * 1024 * 1024 * 1024) - available_bytes,
                available_bytes,
            }),
            attachment_db_count: 0,
            attachment_db_bytes: 0,
            top_guilds: Vec::new(),
            top_users: Vec::new(),
        };

        // Comfortable usage (50 MiB / 100 MiB) and plenty of free space (2 GiB > 2 * 512 MiB)
        let ok_report = make_report(50 * 1024 * 1024, 2 * 1024 * 1024 * 1024);
        assert!(
            build_overview_alerts(&stats, &monitor, &settings, &cfg, 0, None, Some(&ok_report))
                .is_empty()
        );

        // Near quota (90 MiB / 100 MiB = 90%) + approaching disk reserve (700 MiB <= 1024 MiB)
        let warn_report = make_report(90 * 1024 * 1024, 700 * 1024 * 1024);
        let warn_alerts = build_overview_alerts(
            &stats,
            &monitor,
            &settings,
            &cfg,
            0,
            None,
            Some(&warn_report),
        );
        assert_eq!(warn_alerts.len(), 2);
        assert!(
            warn_alerts
                .iter()
                .all(|a| a.severity == AlertSeverity::Warning
                    && a.action == OverviewActionKind::OpenStorage)
        );

        // Exceeded quota (100 MiB / 100 MiB) + critically low disk (400 MiB <= 512 MiB)
        let crit_report = make_report(100 * 1024 * 1024, 400 * 1024 * 1024);
        let crit_alerts = build_overview_alerts(
            &stats,
            &monitor,
            &settings,
            &cfg,
            0,
            None,
            Some(&crit_report),
        );
        assert_eq!(crit_alerts.len(), 2);
        assert!(
            crit_alerts
                .iter()
                .all(|a| a.severity == AlertSeverity::Critical
                    && a.action == OverviewActionKind::OpenStorage)
        );
    }
}
