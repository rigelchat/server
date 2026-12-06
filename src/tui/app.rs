use std::path::PathBuf;
use std::sync::Arc;

use ratatui::crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use ratatui::widgets::TableState;
use sqlx::mysql::MySqlPool;
use tokio::sync::mpsc;

use crate::config::AppConfig;
use crate::services::admin::{
    self,
    guild_detail::GuildSnapshot,
    guilds::{AdminGuildItem, GuildFilter, GuildSort},
    live_sync::AdminSyncClient,
    system::SystemSnapshot,
    users::{AdminUserItem, UserFilter, UserSnapshot, UserSort},
};
use crate::services::startup_service::{ServiceAction, StartupOutcome};
use crate::services::storage_service::{self, MediaStorageReport};
use crate::services::{settings_service, updater_service};
use crate::settings::{RuntimeSettings, SettingsStore};
use crate::tui::modals::ModalState;
use crate::tui::monitor::{MonitorSample, MonitorState, sample_once};
use crate::tui::settings_catalog::{
    SETTINGS_CATALOG, SettingCategory, SettingSpec, specs_for_category,
};

pub const USERS_PAGE_SIZE: u32 = 50;
pub const GUILDS_PAGE_SIZE: u32 = 50;
pub const ENV_PARAM_COUNT: usize = 12;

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

    pub const fn label(self) -> &'static str {
        match self {
            Self::Overview => "1 Overview",
            Self::Monitor => "2 Monitor",
            Self::Settings => "3 Settings",
            Self::Users => "4 Users",
            Self::Guilds => "5 Guilds",
            Self::System => "6 System",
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
pub enum OverviewFocus {
    Alerts,
    Recent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertSeverity {
    Critical,
    Warning,
    Info,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverviewActionKind {
    CreateStaff,
    ReviewDiscovery,
    PurgeSessions,
    PurgeInvites,
    OpenRegistrationSettings,
    OpenUpdates,
    OpenStorage,
    InfoOnly,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverviewAlert {
    pub severity: AlertSeverity,
    pub message: String,
    pub action_hint: Option<&'static str>,
    pub action: OverviewActionKind,
}

#[derive(Debug, Clone)]
pub enum RecentEntry {
    User { id: String, username: String },
    Guild { id: String, name: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemFocus {
    Sections,
    Content,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatabaseFocus {
    Storage,
    Migrations,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageFocus {
    Categories,
    Consumers,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsumerScope {
    Guilds,
    Users,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemSection {
    Updates,
    Database,
    Storage,
    Environment,
    Service,
}

impl SystemSection {
    pub const ALL: [Self; 5] = [
        Self::Updates,
        Self::Database,
        Self::Storage,
        Self::Environment,
        Self::Service,
    ];

    pub const fn index(self) -> usize {
        match self {
            Self::Updates => 0,
            Self::Database => 1,
            Self::Storage => 2,
            Self::Environment => 3,
            Self::Service => 4,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Updates => "Updates",
            Self::Database => "Database",
            Self::Storage => "Media Storage",
            Self::Environment => "Environment",
            Self::Service => "OS Service",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Updates => Self::Database,
            Self::Database => Self::Storage,
            Self::Storage => Self::Environment,
            Self::Environment => Self::Service,
            Self::Service => Self::Updates,
        }
    }

    pub const fn prev(self) -> Self {
        match self {
            Self::Updates => Self::Service,
            Self::Database => Self::Updates,
            Self::Storage => Self::Database,
            Self::Environment => Self::Storage,
            Self::Service => Self::Environment,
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
    AuditLogs,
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
            Self::Bans => Self::AuditLogs,
            Self::AuditLogs => Self::Info,
        }
    }

    pub const fn prev(self) -> Self {
        match self {
            Self::Info => Self::AuditLogs,
            Self::Discovery => Self::Info,
            Self::Channels => Self::Discovery,
            Self::Members => Self::Channels,
            Self::Roles => Self::Members,
            Self::Invites => Self::Roles,
            Self::Bans => Self::Invites,
            Self::AuditLogs => Self::Bans,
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
    Apps,
}

impl UserDetailTab {
    pub const fn next(self) -> Self {
        match self {
            Self::Profile => Self::Sessions,
            Self::Sessions => Self::Guilds,
            Self::Guilds => Self::Apps,
            Self::Apps => Self::Profile,
        }
    }

    pub const fn prev(self) -> Self {
        match self {
            Self::Profile => Self::Apps,
            Self::Sessions => Self::Profile,
            Self::Guilds => Self::Sessions,
            Self::Apps => Self::Guilds,
        }
    }
}

#[derive(Debug, Clone)]
pub struct StatusMessage {
    pub text: String,
    pub is_error: bool,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct TableHitArea {
    pub outer: Rect,
    pub body: Rect,
}

#[derive(Debug, Default)]
pub struct UiHitMap {
    pub tab_rects: Vec<(Rect, ActiveTab)>,
    pub overview_alerts_area: Rect,
    pub overview_alert_rows: Vec<(Rect, usize)>,
    pub overview_recent_area: Rect,
    pub overview_recent_rows: Vec<(Rect, usize)>,
    pub settings_search_bar: Rect,
    pub settings_cats: TableHitArea,
    pub settings_items: TableHitArea,
    pub users_search_bar: Rect,
    pub users_list: TableHitArea,
    pub users_detail_area: Rect,
    pub users_detail_rows: TableHitArea,
    pub users_subtabs: Vec<(Rect, UserDetailTab)>,
    pub guilds_search_bar: Rect,
    pub guilds_list: TableHitArea,
    pub guilds_detail_area: Rect,
    pub guilds_detail_rows: TableHitArea,
    pub guilds_subtabs: Vec<(Rect, GuildDetailTab)>,
    pub system_menu: TableHitArea,
    pub system_content_area: Rect,
    pub system_storage: TableHitArea,
    pub system_migrations: TableHitArea,
    pub system_storage_cats: TableHitArea,
    pub system_storage_consumers: TableHitArea,
    pub system_env: TableHitArea,
}

impl UiHitMap {
    pub fn clear(&mut self) {
        self.tab_rects.clear();
        self.overview_alerts_area = Rect::default();
        self.overview_alert_rows.clear();
        self.overview_recent_area = Rect::default();
        self.overview_recent_rows.clear();
        self.settings_search_bar = Rect::default();
        self.settings_cats = TableHitArea::default();
        self.settings_items = TableHitArea::default();
        self.users_search_bar = Rect::default();
        self.users_list = TableHitArea::default();
        self.users_detail_area = Rect::default();
        self.users_detail_rows = TableHitArea::default();
        self.users_subtabs.clear();
        self.guilds_search_bar = Rect::default();
        self.guilds_list = TableHitArea::default();
        self.guilds_detail_area = Rect::default();
        self.guilds_detail_rows = TableHitArea::default();
        self.guilds_subtabs.clear();
        self.system_menu = TableHitArea::default();
        self.system_content_area = Rect::default();
        self.system_storage = TableHitArea::default();
        self.system_migrations = TableHitArea::default();
        self.system_storage_cats = TableHitArea::default();
        self.system_storage_consumers = TableHitArea::default();
        self.system_env = TableHitArea::default();
    }
}

pub enum AppEvent {
    MonitorSampled(MonitorSample),
    StatsLoaded(admin::DashboardStats),
    UserSnapshotLoaded(UserSnapshot),
    GuildSnapshotLoaded(GuildSnapshot),
    SystemSnapshotLoaded(SystemSnapshot),
    StorageReportLoaded(Result<MediaStorageReport, String>),
    UpdateChecked(Result<updater_service::UpdateCheckResult, String>),
    UpdateApplied {
        tag_name: String,
        result: Result<PathBuf, String>,
    },
    ServiceActionFinished {
        action: ServiceAction,
        result: Result<StartupOutcome, String>,
    },
    ServiceSetupFinished {
        installed: bool,
        result: Result<StartupOutcome, String>,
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
    pub service_in_flight: bool,
    pub spinner_tick: usize,
    stats_tick_counter: u64,

    // Overview
    pub overview_focus: OverviewFocus,
    pub overview_alert_idx: usize,
    pub overview_recent_idx: usize,

    // Settings
    pub settings: RuntimeSettings,
    pub category_idx: usize,
    pub item_idx: usize,
    pub settings_focus: SettingsFocus,
    pub settings_search: String,
    pub settings_search_active: bool,
    pub settings_cat_state: TableState,
    pub settings_item_state: TableState,
    pub branding_owner_username: Option<String>,

    // Users
    pub users: Vec<AdminUserItem>,
    pub users_total: u64,
    pub users_page: u32,
    pub users_idx: usize,
    pub users_search: String,
    pub users_search_active: bool,
    pub users_search_buf: String,
    pub users_filter: UserFilter,
    pub users_sort: UserSort,
    pub users_focus: UsersFocus,
    pub user_detail_tab: UserDetailTab,
    pub user_detail_idx: usize,
    pub user_snapshot: Option<UserSnapshot>,
    pub users_list_state: TableState,
    pub users_detail_state: TableState,

    // Guilds
    pub guilds: Vec<AdminGuildItem>,
    pub guilds_total: u64,
    pub guilds_page: u32,
    pub guilds_idx: usize,
    pub guilds_search: String,
    pub guilds_search_active: bool,
    pub guilds_search_buf: String,
    pub guilds_filter: GuildFilter,
    pub guilds_sort: GuildSort,
    pub guilds_focus: GuildsFocus,
    pub guild_detail_tab: GuildDetailTab,
    pub guild_detail_idx: usize,
    pub guild_snapshot: Option<GuildSnapshot>,
    pub guilds_list_state: TableState,
    pub guilds_detail_state: TableState,

    // System
    pub system_section: SystemSection,
    pub system_focus: SystemFocus,
    pub database_focus: DatabaseFocus,
    pub storage_focus: StorageFocus,
    pub storage_consumer_scope: ConsumerScope,
    pub storage_scanning: bool,
    pub storage_report: Option<MediaStorageReport>,
    pub storage_cat_idx: usize,
    pub storage_cat_state: TableState,
    pub storage_consumer_idx: usize,
    pub storage_consumer_state: TableState,
    pub system_snapshot: Option<SystemSnapshot>,
    pub system_menu_state: TableState,
    pub storage_idx: usize,
    pub storage_table_state: TableState,
    pub migrations_idx: usize,
    pub migrations_table_state: TableState,
    pub env_idx: usize,
    pub env_table_state: TableState,
    pub release_notes_scroll: u16,
    pub update_check: Option<updater_service::UpdateCheckResult>,
    pub service_status: Option<Result<StartupOutcome, String>>,

    pub modal: Option<ModalState>,
    pub status: Option<StatusMessage>,
    pub hit_map: UiHitMap,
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
            service_in_flight: false,
            spinner_tick: 0,
            stats_tick_counter: 1,
            overview_focus: OverviewFocus::Alerts,
            overview_alert_idx: 0,
            overview_recent_idx: 0,
            settings,
            category_idx: 0,
            item_idx: 0,
            settings_focus: SettingsFocus::Categories,
            settings_search: String::new(),
            settings_search_active: false,
            settings_cat_state: TableState::default().with_selected(Some(0)),
            settings_item_state: TableState::default().with_selected(Some(0)),
            branding_owner_username,
            users,
            users_total,
            users_page: 0,
            users_idx: 0,
            users_search: String::new(),
            users_search_active: false,
            users_search_buf: String::new(),
            users_filter: UserFilter::All,
            users_sort: UserSort::Newest,
            users_focus: UsersFocus::List,
            user_detail_tab: UserDetailTab::Profile,
            user_detail_idx: 0,
            user_snapshot,
            users_list_state: TableState::default(),
            users_detail_state: TableState::default(),
            guilds,
            guilds_total,
            guilds_page: 0,
            guilds_idx: 0,
            guilds_search: String::new(),
            guilds_search_active: false,
            guilds_search_buf: String::new(),
            guilds_filter: GuildFilter::All,
            guilds_sort: GuildSort::PendingFirst,
            guilds_focus: GuildsFocus::List,
            guild_detail_tab: GuildDetailTab::Info,
            guild_detail_idx: 0,
            guild_snapshot,
            guilds_list_state: TableState::default(),
            guilds_detail_state: TableState::default(),
            system_section: SystemSection::Updates,
            system_focus: SystemFocus::Sections,
            database_focus: DatabaseFocus::Storage,
            storage_focus: StorageFocus::Categories,
            storage_consumer_scope: ConsumerScope::Guilds,
            storage_scanning: false,
            storage_report: None,
            storage_cat_idx: 0,
            storage_cat_state: TableState::default().with_selected(Some(0)),
            storage_consumer_idx: 0,
            storage_consumer_state: TableState::default().with_selected(Some(0)),
            system_snapshot,
            system_menu_state: TableState::default().with_selected(Some(0)),
            storage_idx: 0,
            storage_table_state: TableState::default().with_selected(Some(0)),
            migrations_idx: 0,
            migrations_table_state: TableState::default().with_selected(Some(0)),
            env_idx: 0,
            env_table_state: TableState::default().with_selected(Some(0)),
            release_notes_scroll: 0,
            update_check: None,
            service_status: None,
            modal: None,
            status: Some(StatusMessage {
                text: "Connected to MySQL. Settings reload live on the running server (~2s)."
                    .to_string(),
                is_error: false,
            }),
            hit_map: UiHitMap::default(),
            should_quit: false,
        })
    }

    pub fn is_busy(&self) -> bool {
        self.update_checking
            || self.update_installing
            || self.stats_in_flight
            || self.service_in_flight
            || self.storage_scanning
    }

    pub fn is_inline_search_active(&self) -> bool {
        (self.tab == ActiveTab::Settings && self.settings_search_active)
            || (self.tab == ActiveTab::Users && self.users_search_active)
            || (self.tab == ActiveTab::Guilds && self.guilds_search_active)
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
        self.spawn_storage_report_load();
        self.spawn_service_action(ServiceAction::Status);
        self.refresh_branding_owner_name().await;
        self.set_ok(format!(
            "Refreshed (settings v{}, schema v{}).",
            self.stats.settings_version, self.stats.schema_version
        ));
    }

    pub fn spawn_user_snapshot_load(&mut self) {
        self.user_detail_idx = 0;
        *self.users_detail_state.offset_mut() = 0;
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

    pub fn spawn_guild_snapshot_load(&mut self) {
        self.guild_detail_idx = 0;
        *self.guilds_detail_state.offset_mut() = 0;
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

    pub fn spawn_system_snapshot_load(&mut self) {
        let db = self.db.clone();
        let tx = self.event_tx.clone();
        tokio::spawn(async move {
            if let Ok(snap) = admin::system::fetch_system_snapshot(&db).await {
                let _ = tx.send(AppEvent::SystemSnapshotLoaded(snap));
            }
        });
    }

    pub fn spawn_storage_report_load(&mut self) {
        if self.storage_scanning {
            return;
        }
        self.storage_scanning = true;
        let db = self.db.clone();
        let media_dir = self.config.media_dir.clone();
        let tx = self.event_tx.clone();
        tokio::spawn(async move {
            let res = storage_service::fetch_storage_report(&db, &media_dir)
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(AppEvent::StorageReportLoaded(res));
        });
    }

    pub async fn refresh_branding_owner_name(&mut self) {
        self.branding_owner_username = match self.settings.branding.owner_id.as_deref() {
            Some(uid) => admin::system::resolve_username_by_id(&self.db, uid)
                .await
                .ok()
                .flatten(),
            None => None,
        };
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
                        UserDetailTab::Apps => {
                            let app_count = if !snap.owned_applications.is_empty() {
                                snap.owned_applications.len()
                            } else {
                                usize::from(snap.bot_application.is_some())
                            };
                            app_count.saturating_sub(1)
                        }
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
                        GuildDetailTab::AuditLogs => snap.audit_logs.len().saturating_sub(1),
                        GuildDetailTab::Info | GuildDetailTab::Discovery => 0,
                    };
                    self.guild_detail_idx = self.guild_detail_idx.min(max_idx);
                    self.guild_snapshot = Some(snap);
                }
            }
            AppEvent::SystemSnapshotLoaded(snap) => {
                let st_max = snap.tables.len().saturating_sub(1);
                let mig_max = snap.migrations.len().saturating_sub(1);
                self.storage_idx = self.storage_idx.min(st_max);
                self.migrations_idx = self.migrations_idx.min(mig_max);
                self.system_snapshot = Some(snap);
            }
            AppEvent::StorageReportLoaded(res) => {
                self.storage_scanning = false;
                match res {
                    Ok(report) => {
                        let cat_max = report.categories.len().saturating_sub(1);
                        self.storage_cat_idx = self.storage_cat_idx.min(cat_max);
                        let cons_max = match self.storage_consumer_scope {
                            ConsumerScope::Guilds => report.top_guilds.len().saturating_sub(1),
                            ConsumerScope::Users => report.top_users.len().saturating_sub(1),
                        };
                        self.storage_consumer_idx = self.storage_consumer_idx.min(cons_max);
                        self.storage_report = Some(report);
                    }
                    Err(err) => self.set_err(format!("Storage scan failed: {err}")),
                }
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
                                "Use [System -> OS Service] or restart via CLI.".to_string(),
                            ],
                        });
                    }
                    Err(err) => self.set_err(format!("Update failed: {err}")),
                }
            }
            AppEvent::ServiceActionFinished { action, result } => {
                self.service_in_flight = false;
                match &result {
                    Ok(outcome) => {
                        if action != ServiceAction::Status {
                            self.set_ok(outcome.summary.clone());
                        } else {
                            self.set_ok("Updated OS service status.");
                        }
                    }
                    Err(err) => {
                        if action != ServiceAction::Status {
                            self.set_err(err.clone());
                        }
                    }
                }
                self.service_status = Some(result);
            }
            AppEvent::ServiceSetupFinished { installed, result } => {
                self.service_in_flight = false;
                match &result {
                    Ok(outcome) => {
                        self.set_ok(outcome.summary.clone());
                        if !outcome.notes.is_empty() {
                            let mut lines = vec![outcome.summary.clone(), String::new()];
                            lines.extend(outcome.notes.iter().cloned());
                            self.modal = Some(ModalState::Notice {
                                title: if installed {
                                    "OS Service Installed".to_string()
                                } else {
                                    "OS Service Uninstalled".to_string()
                                },
                                lines,
                            });
                        }
                    }
                    Err(err) => self.set_err(err.clone()),
                }
                self.service_status = Some(result);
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

        if self.is_inline_search_active() {
            self.handle_inline_search_key(code, modifiers).await;
            return;
        }

        match code {
            KeyCode::Char('q') => self.should_quit = true,
            KeyCode::Char('?') => self.modal = Some(ModalState::Help { scroll: 0 }),
            KeyCode::Char('1') => self.switch_tab(ActiveTab::Overview),
            KeyCode::Char('2') => self.switch_tab(ActiveTab::Monitor),
            KeyCode::Char('3') => self.switch_tab(ActiveTab::Settings),
            KeyCode::Char('4') => self.switch_tab(ActiveTab::Users),
            KeyCode::Char('5') => self.switch_tab(ActiveTab::Guilds),
            KeyCode::Char('6') => self.switch_tab(ActiveTab::System),
            KeyCode::Tab => {
                let next = self.tab.next();
                self.switch_tab(next);
            }
            KeyCode::BackTab => {
                let prev = self.tab.prev();
                self.switch_tab(prev);
            }
            KeyCode::Char('r') => self.refresh_all().await,
            _ => match self.tab {
                ActiveTab::Overview => self.handle_overview_key(code).await,
                ActiveTab::Monitor => {
                    if code == KeyCode::Char(' ') {
                        let paused = self.monitor.toggle_pause();
                        self.set_ok(if paused {
                            "Live monitoring paused."
                        } else {
                            "Live monitoring resumed."
                        });
                    }
                }
                ActiveTab::Settings => self.handle_settings_key(code).await,
                ActiveTab::Users => self.handle_users_key(code).await,
                ActiveTab::Guilds => self.handle_guilds_key(code).await,
                ActiveTab::System => self.handle_system_key(code).await,
            },
        }
    }

    pub fn switch_tab(&mut self, tab: ActiveTab) {
        self.tab = tab;
        self.settings_search_active = false;
        self.users_search_active = false;
        self.guilds_search_active = false;
        if tab == ActiveTab::System {
            self.spawn_system_snapshot_load();
            if self.system_section == SystemSection::Storage && self.storage_report.is_none() {
                self.spawn_storage_report_load();
            }
            if self.system_section == SystemSection::Service && self.service_status.is_none() {
                self.spawn_service_action(ServiceAction::Status);
            }
        }
    }

    pub async fn handle_mouse(&mut self, mouse: MouseEvent) {
        if self.modal.is_some() {
            if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
                && let Some(ModalState::Help { .. }) = self.modal
            {
                self.modal = None;
            }
            return;
        }

        let pos = ratatui::layout::Position::new(mouse.column, mouse.row);
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                for &(rect, tab) in &self.hit_map.tab_rects.clone() {
                    if rect.contains(pos) {
                        self.switch_tab(tab);
                        return;
                    }
                }
                self.handle_mouse_click(pos).await;
            }
            MouseEventKind::ScrollUp => self.handle_mouse_scroll(pos, true),
            MouseEventKind::ScrollDown => self.handle_mouse_scroll(pos, false),
            _ => {}
        }
    }

    pub async fn jump_to_guild(&mut self, guild_id: &str, guild_name: &str) {
        self.tab = ActiveTab::Guilds;
        self.guilds_focus = GuildsFocus::List;
        self.guilds_filter = GuildFilter::All;
        self.guilds_search_active = false;
        if let Some(idx) = self.guilds.iter().position(|g| g.id == guild_id) {
            self.guilds_idx = idx;
            self.spawn_guild_snapshot_load();
        } else {
            self.guilds_search = guild_id.to_string();
            self.guilds_search_buf = guild_id.to_string();
            self.guilds_page = 0;
            self.guilds_idx = 0;
            self.reload_guilds_and_discovery().await;
        }
        self.set_ok(format!("Jumped to community '{guild_name}'."));
    }

    pub async fn jump_to_user(&mut self, user_id: &str, username: &str) {
        self.tab = ActiveTab::Users;
        self.users_focus = UsersFocus::List;
        self.users_filter = UserFilter::All;
        self.users_search_active = false;
        if let Some(idx) = self.users.iter().position(|u| u.id == user_id) {
            self.users_idx = idx;
            self.spawn_user_snapshot_load();
        } else {
            self.users_search = user_id.to_string();
            self.users_search_buf = user_id.to_string();
            self.users_page = 0;
            self.users_idx = 0;
            self.reload_users().await;
        }
        self.set_ok(format!("Jumped to user '{username}'."));
    }
}
