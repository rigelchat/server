mod app;
mod modals;
mod monitor;
mod settings_catalog;
mod ui;
mod ui_tabs;

use std::io::{self, Stdout};
use std::sync::Arc;
use std::time::Duration;

use ratatui::Terminal;
use ratatui::crossterm::{
    event::{self, Event, KeyEventKind},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use ratatui::prelude::CrosstermBackend;
use sqlx::mysql::MySqlPool;

use crate::config::AppConfig;
use crate::settings::SettingsStore;
use crate::tui::app::App;

struct TerminalGuard {
    terminal: Terminal<CrosstermBackend<Stdout>>,
}

impl TerminalGuard {
    fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        execute!(stdout, EnterAlternateScreen)?;
        let backend = CrosstermBackend::new(stdout);
        let terminal = Terminal::new(backend)?;
        Ok(Self { terminal })
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(self.terminal.backend_mut(), LeaveAlternateScreen);
        let _ = self.terminal.show_cursor();
    }
}

pub async fn run(
    config: Arc<AppConfig>,
    store: SettingsStore,
    db: MySqlPool,
) -> Result<(), String> {
    let mut app = App::new(config, store, db).await?;

    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen);
        prev_hook(info);
    }));

    let mut guard = TerminalGuard::enter().map_err(|e| format!("Failed to init terminal: {e}"))?;
    let mut last_tick = tokio::time::Instant::now() - Duration::from_secs(1);

    while !app.should_quit {
        if last_tick.elapsed() >= Duration::from_secs(1) {
            app.on_monitor_tick().await;
            last_tick = tokio::time::Instant::now();
        }

        guard
            .terminal
            .draw(|frame| ui::render(frame, &app))
            .map_err(|e| format!("Terminal draw error: {e}"))?;

        let maybe_event = tokio::task::spawn_blocking(|| {
            if event::poll(Duration::from_millis(100))? {
                Ok(Some(event::read()?))
            } else {
                Ok::<Option<Event>, io::Error>(None)
            }
        })
        .await
        .map_err(|e| format!("Input task error: {e}"))?
        .map_err(|e| format!("Input read error: {e}"))?;

        if let Some(Event::Key(key)) = maybe_event
            && key.kind == KeyEventKind::Press
        {
            app.handle_key(key.code, key.modifiers).await;
        }
    }

    Ok(())
}
