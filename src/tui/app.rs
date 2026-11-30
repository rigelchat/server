use std::path::PathBuf;
use std::sync::Arc;

use ratatui::crossterm::event::{KeyCode, KeyModifiers};
use sqlx::mysql::MySqlPool;
use tokio::sync::mpsc;

use crate::config::AppConfig;
use crate::services::admin::{
    self,
    guild_detail::GuildSnapshot,
    guilds::{AdminGuildItem, GuildFilter, GuildSort},
    live_sync::{AdminSyncClient, AdminSyncEvent},
    system::SystemSnapshot,
    users::{AdminUserItem, UserFilter, UserSnapshot, UserSort},
};
use crate::services::{settings_service, updater_service};
use crate::settings::{LoginMode, RuntimeSettings, SettingsStore};
use crate::tui::modals::{
    ConfirmAction, CreateUserModal, EnumSelectModal, FlagsModal, InputPurpose, ModalState,
    TextInputModal,
};
use crate::tui::monitor::{MonitorSample, MonitorState, sample_once};
use crate::tui::settings_catalog::{
    SETTINGS_CATALOG, SettingCategory, SettingKind, SettingSpec, default_display_value,
    format_display_value, specs_for_category, value_for_key,
};

pub const USERS_PAGE_SIZE: u32 = 50;
pub const GUILDS_PAGE_SIZE: u32 = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveTab {
    Overview,
    Monitor,
    Settings,
    Users,
    Guilds,
    System,
}

impl ActiveTab {
    pub const ALL: [Self; 6] = [
        Self::Overview,
        Self::Monitor,
        Self::Settings,
        Self::Users,
        Self::Guilds,
        Self::System,
    ];

    pub const fn index(self) -> usize {
        match self {
            Self::Overview => 0,
            Self::Monitor => 1,
            Self::Settings => 2,
            Self::Users => 3,
            Self::Guilds => 4,
            Self::System => 5,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Overview => "[1] Overview",
            Self::Monitor => "[2] Monitor",
            Self::Settings => "[3] Settings",
            Self::Users => "[4] Users",
            Self::Guilds => "[5] Guilds",
            Self::System => "[6] System",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Overview => Self::Monitor,
            Self::Monitor => Self::Settings,
            Self::Settings => Self::Users,
            Self::Users => Self::Guilds,
            Self::Guilds => Self::System,
            Self::System => Self::Overview,
        }
    }

    pub const fn prev(self) -> Self {
        match self {
            Self::Overview => Self::System,
            Self::Monitor => Self::Overview,
            Self::Settings => Self::Monitor,
            Self::Users => Self::Settings,
            Self::Guilds => Self::Users,
            Self::System => Self::Guilds,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemFocus {
    Sections,
    Content,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemSection {
    Updates,
    Database,
    Environment,
}

impl SystemSection {
    pub const ALL: [Self; 3] = [Self::Updates, Self::Database, Self::Environment];

    pub const fn index(self) -> usize {
        match self {
            Self::Updates => 0,
            Self::Database => 1,
            Self::Environment => 2,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Updates => "Updates",
            Self::Database => "Database & Maint.",
            Self::Environment => "Environment",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Updates => Self::Database,
            Self::Database => Self::Environment,
            Self::Environment => Self::Updates,
        }
    }

    pub const fn prev(self) -> Self {
        match self {
            Self::Updates => Self::Environment,
            Self::Database => Self::Updates,
            Self::Environment => Self::Database,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsFocus {
    Categories,
    Items,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuildsFocus {
    List,
    Detail,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuildDetailTab {
    Info,
    Discovery,
    Channels,
    Members,
    Roles,
    Invites,
    Bans,
}

impl GuildDetailTab {
    pub const fn next(self) -> Self {
        match self {
            Self::Info => Self::Discovery,
            Self::Discovery => Self::Channels,
            Self::Channels => Self::Members,
            Self::Members => Self::Roles,
            Self::Roles => Self::Invites,
            Self::Invites => Self::Bans,
            Self::Bans => Self::Info,
        }
    }

    pub const fn prev(self) -> Self {
        match self {
            Self::Info => Self::Bans,
            Self::Discovery => Self::Info,
            Self::Channels => Self::Discovery,
            Self::Members => Self::Channels,
            Self::Roles => Self::Members,
            Self::Invites => Self::Roles,
            Self::Bans => Self::Invites,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsersFocus {
    List,
    Detail,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserDetailTab {
    Profile,
    Sessions,
    Guilds,
}

impl UserDetailTab {
    pub const fn next(self) -> Self {
        match self {
            Self::Profile => Self::Sessions,
            Self::Sessions => Self::Guilds,
            Self::Guilds => Self::Profile,
        }
    }

    pub const fn prev(self) -> Self {
        match self {
            Self::Profile => Self::Guilds,
            Self::Sessions => Self::Profile,
            Self::Guilds => Self::Sessions,
        }
    }
}

#[derive(Debug, Clone)]
pub struct StatusMessage {
    pub text: String,
    pub is_error: bool,
}

pub enum AppEvent {
    MonitorSampled(MonitorSample),
    StatsLoaded(admin::DashboardStats),
    UserSnapshotLoaded(UserSnapshot),
    GuildSnapshotLoaded(GuildSnapshot),
    SystemSnapshotLoaded(SystemSnapshot),
    UpdateChecked(Result<updater_service::UpdateCheckResult, String>),
    UpdateApplied {
        tag_name: String,
        result: Result<PathBuf, String>,
    },
}

pub struct App {
    pub config: Arc<AppConfig>,
    pub store: SettingsStore,
    pub db: MySqlPool,
    pub event_tx: mpsc::UnboundedSender<AppEvent>,
    pub tab: ActiveTab,
    pub stats: admin::DashboardStats,
    pub monitor: MonitorState,
    pub live_sync: AdminSyncClient,
    pub monitor_in_flight: bool,
    pub stats_in_flight: bool,
    pub update_checking: bool,
    pub update_installing: bool,
    pub spinner_tick: usize,
    stats_tick_counter: u64,
    pub settings: RuntimeSettings,
    pub category_idx: usize,
    pub item_idx: usize,
    pub settings_focus: SettingsFocus,
    pub settings_search: String,
    pub branding_owner_username: Option<String>,
    pub users: Vec<AdminUserItem>,
    pub users_total: u64,
    pub users_page: u32,
    pub users_idx: usize,
    pub users_search: String,
    pub users_filter: UserFilter,
    pub users_sort: UserSort,
    pub users_focus: UsersFocus,
    pub user_detail_tab: UserDetailTab,
    pub user_detail_idx: usize,
    pub user_snapshot: Option<UserSnapshot>,
    pub guilds: Vec<AdminGuildItem>,
    pub guilds_total: u64,
    pub guilds_page: u32,
    pub guilds_idx: usize,
    pub guilds_search: String,
    pub guilds_filter: GuildFilter,
    pub guilds_sort: GuildSort,
    pub guilds_focus: GuildsFocus,
    pub guild_detail_tab: GuildDetailTab,
    pub guild_detail_idx: usize,
    pub guild_snapshot: Option<GuildSnapshot>,
    pub system_section: SystemSection,
    pub system_focus: SystemFocus,
    pub system_snapshot: Option<SystemSnapshot>,
    pub release_notes_scroll: u16,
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
        event_tx: mpsc::UnboundedSender<AppEvent>,
    ) -> Result<Self, String> {
        let settings = (*store.get()).clone();
        let stats = admin::fetch_dashboard_stats(&db, &store)
            .await
            .map_err(|e| format!("Failed to load dashboard stats: {e}"))?;
        let users_page_res = admin::users::list_users_page(
            &db,
            None,
            UserFilter::All,
            UserSort::Newest,
            USERS_PAGE_SIZE,
            0,
        )
        .await
        .ok();
        let (users, users_total) = match users_page_res {
            Some(p) => (p.items, p.total),
            None => (Vec::new(), 0),
        };
        let user_snapshot = match users.first() {
            Some(u) => admin::users::fetch_user_snapshot(&db, &u.id).await.ok(),
            None => None,
        };
        let guilds_page_res = admin::guilds::list_guilds_page(
            &db,
            None,
            GuildFilter::All,
            GuildSort::PendingFirst,
            GUILDS_PAGE_SIZE,
            0,
        )
        .await
        .ok();
        let (guilds, guilds_total) = match guilds_page_res {
            Some(p) => (p.items, p.total),
            None => (Vec::new(), 0),
        };
        let guild_snapshot = match guilds.first() {
            Some(g) => admin::guild_detail::fetch_guild_snapshot(&db, &g.id)
                .await
                .ok(),
            None => None,
        };
        let system_snapshot = admin::system::fetch_system_snapshot(&db).await.ok();
        let branding_owner_username = match settings.branding.owner_id.as_deref() {
            Some(uid) => admin::system::resolve_username_by_id(&db, uid)
                .await
                .ok()
                .flatten(),
            None => None,
        };
        let monitor = MonitorState::new(&config);
        let live_sync = AdminSyncClient::new(&config);

        Ok(Self {
            config,
            store,
            db,
            event_tx,
            tab: ActiveTab::Overview,
            stats,
            monitor,
            live_sync,
            monitor_in_flight: false,
            stats_in_flight: false,
            update_checking: false,
            update_installing: false,
            spinner_tick: 0,
            stats_tick_counter: 1,
            settings,
            category_idx: 0,
            item_idx: 0,
            settings_focus: SettingsFocus::Categories,
            settings_search: String::new(),
            branding_owner_username,
            users,
            users_total,
            users_page: 0,
            users_idx: 0,
            users_search: String::new(),
            users_filter: UserFilter::All,
            users_sort: UserSort::Newest,
            users_focus: UsersFocus::List,
            user_detail_tab: UserDetailTab::Profile,
            user_detail_idx: 0,
            user_snapshot,
            guilds,
            guilds_total,
            guilds_page: 0,
            guilds_idx: 0,
            guilds_search: String::new(),
            guilds_filter: GuildFilter::All,
            guilds_sort: GuildSort::PendingFirst,
            guilds_focus: GuildsFocus::List,
            guild_detail_tab: GuildDetailTab::Info,
            guild_detail_idx: 0,
            guild_snapshot,
            system_section: SystemSection::Updates,
            system_focus: SystemFocus::Sections,
            system_snapshot,
            release_notes_scroll: 0,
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

    pub fn is_busy(&self) -> bool {
        self.update_checking || self.update_installing || self.stats_in_flight
    }

    pub fn spinner_char(&self) -> char {
        const FRAMES: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
        FRAMES[self.spinner_tick % FRAMES.len()]
    }

    pub fn active_category(&self) -> SettingCategory {
        SettingCategory::ALL
            .get(self.category_idx)
            .copied()
            .unwrap_or(SettingCategory::Auth)
    }

    pub fn current_specs(&self) -> Vec<&'static SettingSpec> {
        if self.settings_search.is_empty() {
            return specs_for_category(self.active_category());
        }
        let needle = self.settings_search.to_ascii_lowercase();
        SETTINGS_CATALOG
            .iter()
            .filter(|spec| {
                spec.key.to_ascii_lowercase().contains(&needle)
                    || spec.label.to_ascii_lowercase().contains(&needle)
                    || spec.description.to_ascii_lowercase().contains(&needle)
            })
            .collect()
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
        self.spawn_system_snapshot_load();
        self.refresh_branding_owner_name().await;
        self.set_ok(format!(
            "Refreshed (settings v{}, schema v{}).",
            self.stats.settings_version, self.stats.schema_version
        ));
    }

    async fn reload_users(&mut self) {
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

    fn spawn_user_snapshot_load(&mut self) {
        self.user_detail_idx = 0;
        let Some(uid) = self.users.get(self.users_idx).map(|u| u.id.clone()) else {
            self.user_snapshot = None;
            return;
        };
        let db = self.db.clone();
        let tx = self.event_tx.clone();
        tokio::spawn(async move {
            if let Ok(snap) = admin::users::fetch_user_snapshot(&db, &uid).await {
                let _ = tx.send(AppEvent::UserSnapshotLoaded(snap));
            }
        });
    }

    async fn reload_guilds_and_discovery(&mut self) {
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

    fn spawn_guild_snapshot_load(&mut self) {
        self.guild_detail_idx = 0;
        let Some(gid) = self.guilds.get(self.guilds_idx).map(|g| g.id.clone()) else {
            self.guild_snapshot = None;
            return;
        };
        let db = self.db.clone();
        let tx = self.event_tx.clone();
        tokio::spawn(async move {
            if let Ok(snap) = admin::guild_detail::fetch_guild_snapshot(&db, &gid).await {
                let _ = tx.send(AppEvent::GuildSnapshotLoaded(snap));
            }
        });
    }

    pub fn spawn_stats_refresh(&mut self) {
        if self.stats_in_flight {
            return;
        }
        self.stats_in_flight = true;
        let db = self.db.clone();
        let store = self.store.clone();
        let tx = self.event_tx.clone();
        tokio::spawn(async move {
            if let Ok(stats) = admin::fetch_dashboard_stats(&db, &store).await {
                let _ = tx.send(AppEvent::StatsLoaded(stats));
            }
        });
    }

    pub fn trigger_monitor_tick(&mut self) {
        if !self.monitor.paused && !self.monitor_in_flight {
            self.monitor_in_flight = true;
            let cfg = self.monitor.poll_config();
            let db = self.db.clone();
            let include_hourly = self.monitor.next_should_fetch_hourly();
            let tx = self.event_tx.clone();
            tokio::spawn(async move {
                let sample = sample_once(cfg, db, include_hourly).await;
                let _ = tx.send(AppEvent::MonitorSampled(sample));
            });
        }

        if self.stats_tick_counter.is_multiple_of(60) {
            self.spawn_stats_refresh();
        }
        self.stats_tick_counter = self.stats_tick_counter.saturating_add(1);
    }

    pub fn handle_app_event(&mut self, event: AppEvent) {
        match event {
            AppEvent::MonitorSampled(sample) => {
                self.monitor_in_flight = false;
                self.monitor.apply_sample(sample);
            }
            AppEvent::StatsLoaded(stats) => {
                self.stats_in_flight = false;
                self.stats = stats;
            }
            AppEvent::UserSnapshotLoaded(snap) => {
                if self
                    .users
                    .get(self.users_idx)
                    .is_some_and(|u| u.id == snap.user_id)
                {
                    let max_idx = match self.user_detail_tab {
                        UserDetailTab::Sessions => snap.sessions.len().saturating_sub(1),
                        UserDetailTab::Guilds => snap.guilds.len().saturating_sub(1),
                        UserDetailTab::Profile => 0,
                    };
                    self.user_detail_idx = self.user_detail_idx.min(max_idx);
                    self.user_snapshot = Some(snap);
                }
            }
            AppEvent::GuildSnapshotLoaded(snap) => {
                if self
                    .guilds
                    .get(self.guilds_idx)
                    .is_some_and(|g| g.id == snap.guild_id)
                {
                    let max_idx = match self.guild_detail_tab {
                        GuildDetailTab::Channels => snap.channels.len().saturating_sub(1),
                        GuildDetailTab::Members => snap.members.len().saturating_sub(1),
                        GuildDetailTab::Roles => snap.roles.len().saturating_sub(1),
                        GuildDetailTab::Invites => snap.invites.len().saturating_sub(1),
                        GuildDetailTab::Bans => snap.bans.len().saturating_sub(1),
                        GuildDetailTab::Info | GuildDetailTab::Discovery => 0,
                    };
                    self.guild_detail_idx = self.guild_detail_idx.min(max_idx);
                    self.guild_snapshot = Some(snap);
                }
            }
            AppEvent::SystemSnapshotLoaded(snap) => {
                self.system_snapshot = Some(snap);
            }
            AppEvent::UpdateChecked(res) => {
                self.update_checking = false;
                match res {
                    Ok(info) => {
                        let msg = if info.update_available {
                            format!(
                                "Update available: v{} -> {}",
                                info.current_version, info.release.tag_name
                            )
                        } else {
                            format!(
                                "Up to date (current v{}, latest {}).",
                                info.current_version, info.release.tag_name
                            )
                        };
                        self.update_check = Some(info);
                        self.set_ok(msg);
                    }
                    Err(err) => self.set_err(format!("Update check failed: {err}")),
                }
            }
            AppEvent::UpdateApplied { tag_name, result } => {
                self.update_installing = false;
                match result {
                    Ok(exe_path) => {
                        self.set_ok(format!(
                            "Updated {} to {tag_name}. Restart rigel-server to apply.",
                            exe_path.display(),
                        ));
                        self.modal = Some(ModalState::Notice {
                            title: format!("Updated to {tag_name}"),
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
            KeyCode::Char('?') => self.modal = Some(ModalState::Help),
            KeyCode::Char('1') => self.tab = ActiveTab::Overview,
            KeyCode::Char('2') => self.tab = ActiveTab::Monitor,
            KeyCode::Char('3') => self.tab = ActiveTab::Settings,
            KeyCode::Char('4') => self.tab = ActiveTab::Users,
            KeyCode::Char('5') => self.tab = ActiveTab::Guilds,
            KeyCode::Char('6') => {
                self.tab = ActiveTab::System;
                self.spawn_system_snapshot_load();
            }
            KeyCode::Tab => self.tab = self.tab.next(),
            KeyCode::BackTab => self.tab = self.tab.prev(),
            KeyCode::Char('r') => self.refresh_all().await,
            _ => match self.tab {
                ActiveTab::Overview => match code {
                    KeyCode::Char('p') if self.stats.pending_discovery_apps > 0 => {
                        self.tab = ActiveTab::Guilds;
                        self.guilds_filter = GuildFilter::PendingDiscovery;
                        self.guilds_page = 0;
                        self.guilds_idx = 0;
                        self.reload_guilds_and_discovery().await;
                        self.set_ok("Showing pending discovery applications.");
                    }
                    KeyCode::Char('u') => self.tab = ActiveTab::Users,
                    KeyCode::Char('s') => self.tab = ActiveTab::Settings,
                    KeyCode::Char('m') => {
                        self.tab = ActiveTab::System;
                        self.system_section = SystemSection::Database;
                        self.spawn_system_snapshot_load();
                    }
                    _ => {}
                },
                ActiveTab::Monitor => {
                    if code == KeyCode::Char(' ') {
                        let paused = self.monitor.toggle_pause();
                        let msg = if paused {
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
                ActiveTab::System => self.handle_system_key(code).await,
            },
        }
    }

    async fn handle_settings_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Left | KeyCode::Char('h') => self.settings_focus = SettingsFocus::Categories,
            KeyCode::Right | KeyCode::Char('l') => self.settings_focus = SettingsFocus::Items,
            KeyCode::Char('/') => {
                self.modal = Some(ModalState::Input(TextInputModal::new(
                    InputPurpose::SearchSettings,
                    "Search Settings",
                    "Filter settings across all categories by key, name, or description (empty clears).",
                    true,
                    self.settings_search.clone(),
                )));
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

    async fn handle_users_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Left | KeyCode::Char('h') => {
                self.users_focus = UsersFocus::List;
            }
            KeyCode::Right | KeyCode::Char('l') => {
                self.users_focus = UsersFocus::Detail;
            }
            KeyCode::Char('[') => {
                self.user_detail_tab = self.user_detail_tab.prev();
                self.user_detail_idx = 0;
            }
            KeyCode::Char(']') => {
                self.user_detail_tab = self.user_detail_tab.next();
                self.user_detail_idx = 0;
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
                    self.reload_users().await;
                }
            }
            KeyCode::PageUp => {
                if self.users_page > 0 {
                    self.users_page -= 1;
                    self.users_idx = 0;
                    self.reload_users().await;
                }
            }
            KeyCode::Char('/') => {
                self.modal = Some(ModalState::Input(TextInputModal::new(
                    InputPurpose::SearchUsers,
                    "Search Users",
                    "Filter by username, display name, email, or exact ID (empty clears filter).",
                    true,
                    self.users_search.clone(),
                )));
            }
            KeyCode::Char('t') => {
                self.users_filter = self.users_filter.next();
                self.users_page = 0;
                self.users_idx = 0;
                self.reload_users().await;
                self.set_ok(format!("User filter: {}", self.users_filter.label()));
            }
            KeyCode::Char('s') => {
                self.users_sort = self.users_sort.next();
                self.users_page = 0;
                self.users_idx = 0;
                self.reload_users().await;
                self.set_ok(format!("User sort: {}", self.users_sort.label()));
            }
            KeyCode::Char('n') => {
                let email_req = self.settings.auth.login_mode == LoginMode::Email;
                self.modal = Some(ModalState::CreateUser(CreateUserModal::new(email_req)));
            }
            KeyCode::Esc => {
                if self.users_focus == UsersFocus::Detail {
                    self.users_focus = UsersFocus::List;
                } else if !self.users_search.is_empty() {
                    self.users_search.clear();
                    self.users_page = 0;
                    self.users_idx = 0;
                    self.reload_users().await;
                    self.set_ok("Cleared user search filter.");
                } else if self.users_filter != UserFilter::All {
                    self.users_filter = UserFilter::All;
                    self.users_page = 0;
                    self.users_idx = 0;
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
                },
            },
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
                    self.set_err("Cannot reset login password for a bot account.");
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
            KeyCode::Char('m') => {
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

    fn current_user_subtab_len(&self) -> usize {
        let Some(ref snap) = self.user_snapshot else {
            return 0;
        };
        match self.user_detail_tab {
            UserDetailTab::Profile => 0,
            UserDetailTab::Sessions => snap.sessions.len(),
            UserDetailTab::Guilds => snap.guilds.len(),
        }
    }

    async fn jump_to_guild(&mut self, guild_id: &str, guild_name: &str) {
        self.tab = ActiveTab::Guilds;
        self.guilds_focus = GuildsFocus::List;
        self.guilds_filter = GuildFilter::All;
        if let Some(idx) = self.guilds.iter().position(|g| g.id == guild_id) {
            self.guilds_idx = idx;
            self.spawn_guild_snapshot_load();
        } else {
            self.guilds_search = guild_id.to_string();
            self.guilds_page = 0;
            self.guilds_idx = 0;
            self.reload_guilds_and_discovery().await;
        }
        self.set_ok(format!("Jumped to community '{guild_name}'."));
    }

    async fn jump_to_user(&mut self, user_id: &str, username: &str) {
        self.tab = ActiveTab::Users;
        self.users_focus = UsersFocus::List;
        self.users_filter = UserFilter::All;
        if let Some(idx) = self.users.iter().position(|u| u.id == user_id) {
            self.users_idx = idx;
            self.spawn_user_snapshot_load();
        } else {
            self.users_search = user_id.to_string();
            self.users_page = 0;
            self.users_idx = 0;
            self.reload_users().await;
        }
        self.set_ok(format!("Jumped to user '{username}'."));
    }

    async fn handle_guilds_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Left | KeyCode::Char('h') => {
                self.guilds_focus = GuildsFocus::List;
            }
            KeyCode::Right | KeyCode::Char('l') => {
                self.guilds_focus = GuildsFocus::Detail;
            }
            KeyCode::Char('[') => {
                self.guild_detail_tab = self.guild_detail_tab.prev();
                self.guild_detail_idx = 0;
            }
            KeyCode::Char(']') => {
                self.guild_detail_tab = self.guild_detail_tab.next();
                self.guild_detail_idx = 0;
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
                    self.reload_guilds_and_discovery().await;
                }
            }
            KeyCode::PageUp => {
                if self.guilds_page > 0 {
                    self.guilds_page -= 1;
                    self.guilds_idx = 0;
                    self.reload_guilds_and_discovery().await;
                }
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
            KeyCode::Char('t') => {
                self.guilds_filter = self.guilds_filter.next();
                self.guilds_page = 0;
                self.guilds_idx = 0;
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
                self.reload_guilds_and_discovery().await;
                self.set_ok(format!("Guild filter: {}", self.guilds_filter.label()));
            }
            KeyCode::Char('s') => {
                self.guilds_sort = self.guilds_sort.next();
                self.guilds_page = 0;
                self.guilds_idx = 0;
                self.reload_guilds_and_discovery().await;
                self.set_ok(format!("Guild sort: {}", self.guilds_sort.label()));
            }
            KeyCode::Esc => {
                if self.guilds_focus == GuildsFocus::Detail {
                    self.guilds_focus = GuildsFocus::List;
                } else if !self.guilds_search.is_empty() {
                    self.guilds_search.clear();
                    self.guilds_page = 0;
                    self.guilds_idx = 0;
                    self.reload_guilds_and_discovery().await;
                    self.set_ok("Cleared guild search filter.");
                } else if self.guilds_filter != GuildFilter::All {
                    self.guilds_filter = GuildFilter::All;
                    self.guilds_page = 0;
                    self.guilds_idx = 0;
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
            KeyCode::Char('n') => {
                let Some(guild) = self.guilds.get(self.guilds_idx).cloned() else {
                    return;
                };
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
                        | GuildDetailTab::Roles => {}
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

    fn current_guild_subtab_len(&self) -> usize {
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
        }
    }

    fn spawn_system_snapshot_load(&mut self) {
        let db = self.db.clone();
        let tx = self.event_tx.clone();
        tokio::spawn(async move {
            if let Ok(snap) = admin::system::fetch_system_snapshot(&db).await {
                let _ = tx.send(AppEvent::SystemSnapshotLoaded(snap));
            }
        });
    }

    async fn refresh_branding_owner_name(&mut self) {
        self.branding_owner_username = match self.settings.branding.owner_id.as_deref() {
            Some(uid) => admin::system::resolve_username_by_id(&self.db, uid)
                .await
                .ok()
                .flatten(),
            None => None,
        };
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

    async fn handle_system_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Left | KeyCode::Char('h') => self.system_focus = SystemFocus::Sections,
            KeyCode::Right | KeyCode::Char('l') => self.system_focus = SystemFocus::Content,
            KeyCode::Char('[') => {
                self.system_section = self.system_section.prev();
                self.release_notes_scroll = 0;
            }
            KeyCode::Char(']') => {
                self.system_section = self.system_section.next();
                self.release_notes_scroll = 0;
            }
            KeyCode::Up | KeyCode::Char('k') => match self.system_focus {
                SystemFocus::Sections => {
                    self.system_section = self.system_section.prev();
                    self.release_notes_scroll = 0;
                }
                SystemFocus::Content if self.system_section == SystemSection::Updates => {
                    self.release_notes_scroll = self.release_notes_scroll.saturating_sub(1);
                }
                SystemFocus::Content => {}
            },
            KeyCode::Down | KeyCode::Char('j') => match self.system_focus {
                SystemFocus::Sections => {
                    self.system_section = self.system_section.next();
                    self.release_notes_scroll = 0;
                }
                SystemFocus::Content if self.system_section == SystemSection::Updates => {
                    let max_s = self.max_release_notes_scroll();
                    self.release_notes_scroll =
                        self.release_notes_scroll.saturating_add(1).min(max_s);
                }
                SystemFocus::Content => {}
            },
            KeyCode::PageDown if self.system_section == SystemSection::Updates => {
                let max_s = self.max_release_notes_scroll();
                self.release_notes_scroll = self.release_notes_scroll.saturating_add(6).min(max_s);
            }
            KeyCode::PageUp if self.system_section == SystemSection::Updates => {
                self.release_notes_scroll = self.release_notes_scroll.saturating_sub(6);
            }
            KeyCode::Enter if self.system_focus == SystemFocus::Sections => {
                self.system_focus = SystemFocus::Content;
            }
            KeyCode::Esc if self.system_focus == SystemFocus::Content => {
                self.system_focus = SystemFocus::Sections;
            }
            KeyCode::Char('p') => {
                self.include_prerelease = !self.include_prerelease;
                self.set_ok(format!("Include pre-releases: {}", self.include_prerelease));
            }
            KeyCode::Char('c') => {
                if self.update_checking || self.update_installing {
                    self.set_err("An update operation is already in progress.");
                    return;
                }
                self.system_section = SystemSection::Updates;
                self.release_notes_scroll = 0;
                self.update_checking = true;
                self.set_ok("Checking GitHub Releases in background...");
                let include_pre = self.include_prerelease;
                let tx = self.event_tx.clone();
                tokio::spawn(async move {
                    let res = updater_service::check_for_updates(include_pre).await;
                    let _ = tx.send(AppEvent::UpdateChecked(res));
                });
            }
            KeyCode::Char('u') => {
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
                        "Download, SHA-256 verify, and replace binary with {}? You will need to restart rigel-server afterwards.",
                        check.release.tag_name
                    ),
                });
            }
            KeyCode::Char('m') => {
                self.modal = Some(ModalState::Confirm {
                    action: ConfirmAction::PurgeExpiredSessions,
                    title: "Purge Expired Sessions".to_string(),
                    message: format!(
                        "Delete all {} expired session row(s) from user_sessions?",
                        self.stats.expired_sessions
                    ),
                });
            }
            KeyCode::Char('i') => {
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
            KeyCode::Char('e') => {
                self.modal = Some(ModalState::Confirm {
                    action: ConfirmAction::ResetEmojiCache,
                    title: "Reset Twemoji Cache".to_string(),
                    message: "Remove static/emoji/.ready so Twemoji SVGs re-download on the next server start?"
                        .to_string(),
                });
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
            Some(ModalState::Notice { title, lines }) => {
                if !matches!(code, KeyCode::Enter | KeyCode::Esc | KeyCode::Char(' ')) {
                    self.modal = Some(ModalState::Notice { title, lines });
                }
            }
            Some(ModalState::EnumSelect(mut enum_modal)) => match code {
                KeyCode::Esc => {
                    self.set_ok("Selection cancelled.");
                }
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
                KeyCode::Esc => {
                    self.set_ok("User creation cancelled.");
                }
                KeyCode::Up | KeyCode::BackTab => {
                    create_modal.move_up();
                    self.modal = Some(ModalState::CreateUser(create_modal));
                }
                KeyCode::Down | KeyCode::Tab => {
                    create_modal.move_down();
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
                        create_modal.is_bot,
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
                _ => {
                    self.modal = Some(ModalState::CreateUser(create_modal));
                }
            },
            Some(ModalState::Help) => {
                if !matches!(
                    code,
                    KeyCode::Esc
                        | KeyCode::Enter
                        | KeyCode::Char('?')
                        | KeyCode::Char('q')
                        | KeyCode::Char(' ')
                ) {
                    self.modal = Some(ModalState::Help);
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
            InputPurpose::SearchSettings => {
                self.settings_search = trimmed;
                self.item_idx = 0;
                if !self.settings_search.is_empty() {
                    self.settings_focus = SettingsFocus::Items;
                }
                let matches = self.current_specs().len();
                self.set_ok(format!("Found {matches} matching setting(s)."));
            }
            InputPurpose::SearchUsers => {
                self.users_search = trimmed;
                self.users_page = 0;
                self.users_idx = 0;
                self.reload_users().await;
                self.set_ok(format!("Found {} matching user(s).", self.users_total));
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
            InputPurpose::SearchGuilds => {
                self.guilds_search = trimmed;
                self.guilds_page = 0;
                self.guilds_idx = 0;
                self.reload_guilds_and_discovery().await;
                self.set_ok(format!(
                    "Found {} matching community(ies).",
                    self.guilds_total
                ));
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
            } => match admin::guilds::ban_member(&self.db, &guild_id, &user_id, opt).await {
                Ok(()) => {
                    self.live_sync
                        .notify(AdminSyncEvent::GuildMemberRemoved { guild_id, user_id });
                    self.reload_guilds_and_discovery().await;
                    self.set_ok(format!("Banned '{username}'."));
                }
                Err(err) => self.set_err(format!("Ban failed: {err}")),
            },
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
                match admin::users::clear_user_profile(&self.db, &user_id).await {
                    Ok(()) => {
                        self.live_sync
                            .notify(AdminSyncEvent::RefreshUser { user_id });
                        self.reload_users().await;
                        self.set_ok(format!("Cleared profile metadata for '{username}'."));
                    }
                    Err(err) => self.set_err(format!("Failed to clear profile: {err}")),
                }
            }
            ConfirmAction::DeleteUser { user_id, username } => {
                match admin::users::delete_user(&self.db, &user_id).await {
                    Ok(()) => {
                        self.live_sync
                            .notify(AdminSyncEvent::CloseUserSessions { user_id });
                        self.reload_users().await;
                        self.spawn_stats_refresh();
                        self.set_ok(format!("Deleted user '{username}'."));
                    }
                    Err(err) => self.set_err(format!("{err}")),
                }
            }
            ConfirmAction::DeleteGuild { guild_id, name } => {
                match admin::guilds::delete_guild(&self.db, &guild_id).await {
                    Ok(()) => {
                        self.live_sync
                            .notify(AdminSyncEvent::GuildDeleted { guild_id });
                        self.reload_guilds_and_discovery().await;
                        self.spawn_stats_refresh();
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
            } => match admin::guilds::kick_member(&self.db, &guild_id, &user_id).await {
                Ok(()) => {
                    self.live_sync
                        .notify(AdminSyncEvent::GuildMemberRemoved { guild_id, user_id });
                    self.reload_guilds_and_discovery().await;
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
            } => match admin::guilds::delete_channel(&self.db, &guild_id, &channel_id).await {
                Ok(true) => {
                    self.live_sync.notify(AdminSyncEvent::ChannelDeleted {
                        guild_id,
                        channel_id,
                    });
                    self.reload_guilds_and_discovery().await;
                    self.spawn_stats_refresh();
                    self.set_ok(format!("Deleted channel '#{channel_name}'."));
                }
                Ok(false) => self.set_err("Channel was already deleted."),
                Err(err) => self.set_err(format!("Delete failed: {err}")),
            },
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
        }
    }
}
