mod app;
mod handlers_directory;
mod handlers_instance;
mod handlers_modals;
mod modals;
mod monitor;
mod settings_catalog;
mod theme;
mod ui;
mod ui_guilds;
mod ui_modals;
mod ui_monitor;
mod ui_overview;
mod ui_settings;
mod ui_storage;
mod ui_system;
mod ui_users;

use std::io::{self, Stdout};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use ratatui::Terminal;
use ratatui::crossterm::{
    event::{self, DisableMouseCapture, EnableMouseCapture, Event, KeyEventKind},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use ratatui::prelude::CrosstermBackend;
use sqlx::mysql::MySqlPool;
use tokio::sync::mpsc;

use crate::config::AppConfig;
use crate::settings::SettingsStore;
use crate::tui::app::{App, AppEvent};

struct TerminalGuard {
    terminal: Terminal<CrosstermBackend<Stdout>>,
}

impl TerminalGuard {
    fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        execute!(stdout, EnterAlternateScreen, EnableMouseCapture)?;
        let backend = CrosstermBackend::new(stdout);
        let terminal = Terminal::new(backend)?;
        Ok(Self { terminal })
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(
            self.terminal.backend_mut(),
            DisableMouseCapture,
            LeaveAlternateScreen
        );
        let _ = self.terminal.show_cursor();
    }
}

pub async fn run(
    config: Arc<AppConfig>,
    store: SettingsStore,
    db: MySqlPool,
) -> Result<(), String> {
    let (app_tx, mut app_rx) = mpsc::unbounded_channel::<AppEvent>();
    let mut app = App::new(config, store, db, app_tx).await?;
    app.trigger_monitor_tick();
    app.spawn_storage_report_load();

    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), DisableMouseCapture, LeaveAlternateScreen);
        prev_hook(info);
    }));

    let mut guard = TerminalGuard::enter().map_err(|e| format!("Failed to init terminal: {e}"))?;

    let (term_tx, mut term_rx) = mpsc::unbounded_channel::<Event>();
    let stop_input = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::clone(&stop_input);
    let input_handle = std::thread::spawn(move || {
        while !stop_flag.load(Ordering::Relaxed) {
            match event::poll(Duration::from_millis(80)) {
                Ok(true) => match event::read() {
                    Ok(ev) => {
                        if term_tx.send(ev).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                },
                Ok(false) => {}
                Err(_) => break,
            }
        }
    });

    let mut monitor_interval = tokio::time::interval(Duration::from_secs(1));
    monitor_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let mut spinner_interval = tokio::time::interval(Duration::from_millis(150));
    spinner_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    while !app.should_quit {
        guard
            .terminal
            .draw(|frame| ui::render(frame, &mut app))
            .map_err(|e| format!("Terminal draw error: {e}"))?;

        tokio::select! {
            Some(ev) = term_rx.recv() => {
                match ev {
                    Event::Key(key) if key.kind == KeyEventKind::Press => {
                        app.handle_key(key.code, key.modifiers).await;
                    }
                    Event::Mouse(mouse) => {
                        app.handle_mouse(mouse).await;
                    }
                    _ => {}
                }
            }
            Some(app_ev) = app_rx.recv() => {
                app.handle_app_event(app_ev);
            }
            _ = monitor_interval.tick() => {
                app.trigger_monitor_tick();
            }
            _ = spinner_interval.tick(), if app.is_busy() => {
                app.spinner_tick = app.spinner_tick.wrapping_add(1);
            }
        }
    }

    stop_input.store(true, Ordering::Relaxed);
    let _ = input_handle.join();

    Ok(())
}
