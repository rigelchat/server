use std::sync::Arc;

use ratatui::crossterm::event::{KeyCode, KeyModifiers};
use sqlx::mysql::MySqlPool;

use crate::config::AppConfig;
use crate::services::{admin_service, settings_service};
use crate::settings::{RuntimeSettings, SettingsStore};
use crate::tui::settings_catalog::{
    SettingCategory, SettingKind, SettingSpec, specs_for_category, value_for_key,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveTab {
    Overview,
    Settings,
}

impl ActiveTab {
    pub const ALL: [Self; 2] = [Self::Overview, Self::Settings];

    pub const fn index(self) -> usize {
        match self {
            Self::Overview => 0,
            Self::Settings => 1,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Overview => "[1] Overview",
            Self::Settings => "[2] Settings",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Overview => Self::Settings,
            Self::Settings => Self::Overview,
        }
    }

    pub const fn prev(self) -> Self {
        match self {
            Self::Overview => Self::Settings,
            Self::Settings => Self::Overview,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsFocus {
    Categories,
    Items,
}

#[derive(Debug, Clone)]
pub struct EditModal {
    pub key: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub nullable: bool,
    pub input: String,
    pub cursor_char: usize,
}

impl EditModal {
    pub fn new(spec: &'static SettingSpec, initial: String) -> Self {
        let cursor_char = initial.chars().count();
        Self {
            key: spec.key,
            label: spec.label,
            description: spec.description,
            nullable: matches!(spec.kind, SettingKind::Text { nullable: true }),
            input: initial,
            cursor_char,
        }
    }

    fn byte_index_at_char(&self, char_idx: usize) -> usize {
        self.input
            .char_indices()
            .nth(char_idx)
            .map_or(self.input.len(), |(idx, _)| idx)
    }

    pub fn insert_char(&mut self, ch: char) {
        let byte_idx = self.byte_index_at_char(self.cursor_char);
        self.input.insert(byte_idx, ch);
        self.cursor_char += 1;
    }

    pub fn backspace(&mut self) {
        if self.cursor_char == 0 {
            return;
        }
        let prev_char = self.cursor_char - 1;
        let start = self.byte_index_at_char(prev_char);
        let end = self.byte_index_at_char(self.cursor_char);
        self.input.replace_range(start..end, "");
        self.cursor_char = prev_char;
    }

    pub fn delete(&mut self) {
        let len = self.input.chars().count();
        if self.cursor_char >= len {
            return;
        }
        let start = self.byte_index_at_char(self.cursor_char);
        let end = self.byte_index_at_char(self.cursor_char + 1);
        self.input.replace_range(start..end, "");
    }

    pub fn move_left(&mut self) {
        self.cursor_char = self.cursor_char.saturating_sub(1);
    }

    pub fn move_right(&mut self) {
        let len = self.input.chars().count();
        if self.cursor_char < len {
            self.cursor_char += 1;
        }
    }

    pub fn move_home(&mut self) {
        self.cursor_char = 0;
    }

    pub fn move_end(&mut self) {
        self.cursor_char = self.input.chars().count();
    }

    pub fn clear(&mut self) {
        self.input.clear();
        self.cursor_char = 0;
    }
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
    pub stats: admin_service::DashboardStats,
    pub settings: RuntimeSettings,
    pub category_idx: usize,
    pub item_idx: usize,
    pub settings_focus: SettingsFocus,
    pub edit_modal: Option<EditModal>,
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
        let stats = admin_service::fetch_dashboard_stats(&db, &store)
            .await
            .map_err(|e| format!("Failed to load dashboard stats: {e}"))?;

        Ok(Self {
            config,
            store,
            db,
            tab: ActiveTab::Overview,
            stats,
            settings,
            category_idx: 0,
            item_idx: 0,
            settings_focus: SettingsFocus::Categories,
            edit_modal: None,
            status: Some(StatusMessage {
                text: "Connected to MySQL. Changes reload live on the running server (~2s)."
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
        let specs = self.current_specs();
        specs.get(self.item_idx).copied()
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

    pub async fn refresh(&mut self) {
        if let Err(err) = settings_service::reload_if_changed(&self.store, &self.db).await {
            self.set_err(format!("Reload failed: {err}"));
            return;
        }
        self.settings = (*self.store.get()).clone();
        match admin_service::fetch_dashboard_stats(&self.db, &self.store).await {
            Ok(stats) => {
                self.stats = stats;
                self.set_ok(format!(
                    "Refreshed (settings v{}, schema v{}).",
                    self.stats.settings_version, self.stats.schema_version
                ));
            }
            Err(err) => self.set_err(format!("Failed to refresh stats: {err}")),
        }
    }

    pub async fn handle_key(&mut self, code: KeyCode, modifiers: KeyModifiers) {
        if modifiers.contains(KeyModifiers::CONTROL) && code == KeyCode::Char('c') {
            self.should_quit = true;
            return;
        }

        if self.edit_modal.is_some() {
            self.handle_modal_key(code, modifiers).await;
            return;
        }

        match code {
            KeyCode::Char('q') => self.should_quit = true,
            KeyCode::Char('1') => self.tab = ActiveTab::Overview,
            KeyCode::Char('2') => self.tab = ActiveTab::Settings,
            KeyCode::Tab => self.tab = self.tab.next(),
            KeyCode::BackTab => self.tab = self.tab.prev(),
            KeyCode::Char('r') => self.refresh().await,
            _ => {
                if self.tab == ActiveTab::Settings {
                    self.handle_settings_key(code).await;
                }
            }
        }
    }

    async fn handle_settings_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Left | KeyCode::Char('h') => {
                self.settings_focus = SettingsFocus::Categories;
            }
            KeyCode::Right | KeyCode::Char('l') => {
                self.settings_focus = SettingsFocus::Items;
            }
            KeyCode::Up | KeyCode::Char('k') => match self.settings_focus {
                SettingsFocus::Categories => {
                    if self.category_idx > 0 {
                        self.category_idx -= 1;
                        self.item_idx = 0;
                    }
                }
                SettingsFocus::Items => {
                    if self.item_idx > 0 {
                        self.item_idx -= 1;
                    }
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
                SettingsFocus::Categories => {
                    self.settings_focus = SettingsFocus::Items;
                }
                SettingsFocus::Items => {
                    self.activate_selected_setting().await;
                }
            },
            KeyCode::Char('d') if self.settings_focus == SettingsFocus::Items => {
                self.reset_selected_setting().await;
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
                    && admin_service::has_human_accounts(&self.db)
                        .await
                        .unwrap_or(false)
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
                self.edit_modal = Some(EditModal::new(spec, current.unwrap_or_default()));
            }
        }
    }

    async fn reset_selected_setting(&mut self) {
        let Some(spec) = self.selected_spec() else {
            return;
        };
        if spec.key == "auth.login_mode"
            && admin_service::has_human_accounts(&self.db)
                .await
                .unwrap_or(false)
        {
            self.set_err("Cannot reset auth.login_mode once user accounts already exist.");
            return;
        }
        match admin_service::reset_setting_to_default(&self.store, &self.db, spec.key).await {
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
        match admin_service::apply_setting_value(&self.store, &self.db, key, raw_value).await {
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
        match code {
            KeyCode::Esc => {
                self.edit_modal = None;
                self.set_ok("Edit cancelled.");
            }
            KeyCode::Enter => {
                if let Some(modal) = self.edit_modal.take() {
                    let trimmed = modal.input.trim().to_string();
                    let opt = (!trimmed.is_empty()).then_some(trimmed.as_str());
                    match admin_service::apply_setting_value(&self.store, &self.db, modal.key, opt)
                        .await
                    {
                        Ok(updated) => {
                            self.settings = updated;
                            self.stats.settings_version = self.store.version();
                            self.set_ok(format!(
                                "Saved '{}' (settings v{}).",
                                modal.key, self.stats.settings_version
                            ));
                        }
                        Err(err) => {
                            self.set_err(format!("{err}"));
                            self.edit_modal = Some(modal);
                        }
                    }
                }
            }
            KeyCode::Backspace => {
                if let Some(modal) = self.edit_modal.as_mut() {
                    modal.backspace();
                }
            }
            KeyCode::Delete => {
                if let Some(modal) = self.edit_modal.as_mut() {
                    modal.delete();
                }
            }
            KeyCode::Left => {
                if let Some(modal) = self.edit_modal.as_mut() {
                    modal.move_left();
                }
            }
            KeyCode::Right => {
                if let Some(modal) = self.edit_modal.as_mut() {
                    modal.move_right();
                }
            }
            KeyCode::Home => {
                if let Some(modal) = self.edit_modal.as_mut() {
                    modal.move_home();
                }
            }
            KeyCode::End => {
                if let Some(modal) = self.edit_modal.as_mut() {
                    modal.move_end();
                }
            }
            KeyCode::Char('u') if modifiers.contains(KeyModifiers::CONTROL) => {
                if let Some(modal) = self.edit_modal.as_mut() {
                    modal.clear();
                }
            }
            KeyCode::Char(ch) if !modifiers.contains(KeyModifiers::CONTROL) => {
                if let Some(modal) = self.edit_modal.as_mut() {
                    modal.insert_char(ch);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::settings_catalog::SETTINGS_CATALOG;

    #[test]
    fn edit_modal_handles_multibyte_utf8_safely() {
        let spec = SETTINGS_CATALOG
            .iter()
            .find(|s| s.key == "branding.name")
            .unwrap();
        let mut modal = EditModal::new(spec, "Café".to_string());
        assert_eq!(modal.cursor_char, 4);
        modal.move_left();
        modal.insert_char('é');
        assert_eq!(modal.input, "Caféé");
        modal.backspace();
        assert_eq!(modal.input, "Café");
        modal.move_home();
        modal.delete();
        assert_eq!(modal.input, "afé");
        modal.clear();
        assert!(modal.input.is_empty());
        assert_eq!(modal.cursor_char, 0);
    }
}
