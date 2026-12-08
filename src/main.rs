use std::sync::Arc;

use tokio::net::TcpListener;
use tracing::info;
use tracing_subscriber::EnvFilter;

use rigel_server::{
    build_app,
    cli::{Cli, Command, ScopeArgs, ServiceCommand},
    config::AppConfig,
    db,
    gateway::hub::GatewayHub,
    metrics::ServerMetrics,
    services::{
        settings_service,
        startup_service::{self, ServiceAction},
        storage_service::{self, MediaStorageTracker},
        updater_service,
    },
    state::AppState,
    tui, utils,
};

#[tokio::main]
async fn main() {
    dotenvy::dotenv().ok();

    let cli = Cli::parse_args();

    match cli.command {
        None => run_server().await,
        Some(Command::Admin) => run_tui().await,
        Some(Command::Service { action }) => run_service_command(action),
        Some(Command::Update {
            check,
            prerelease,
            force,
        }) => run_update(check, prerelease, force).await,
    }
}

async fn run_server() {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let config = Arc::new(AppConfig::from_env());
    if let Err(err) = rigel_server::services::media_service::ensure_media_dirs(&config.media_dir) {
        if matches!(
            err.kind(),
            std::io::ErrorKind::ReadOnlyFilesystem | std::io::ErrorKind::PermissionDenied
        ) {
            tracing::error!(
                media_dir = %config.media_dir,
                error = %err,
                "Media storage directory is not writable. If running via systemd with ProtectSystem=strict, allow-list MEDIA_DIR in ReadWritePaths= (or run `sudo rigel-server service install` / `sudo rigel-server service restart`)."
            );
        } else {
            tracing::error!(
                media_dir = %config.media_dir,
                error = %err,
                "Failed to initialize media storage directories"
            );
        }
        std::process::exit(1);
    }

    utils::assets::ensure_builtin_badges();
    utils::assets::spawn_emoji_sync();

    let db = db::init(&config.database_url, config.db_max_connections)
        .await
        .expect("Failed to connect to the database");

    let settings = settings_service::load_or_seed(&db)
        .await
        .expect("Failed to load runtime instance settings");
    settings_service::spawn_reloader(settings.clone(), db.clone());

    let (restart_tx, restart_rx) = tokio::sync::watch::channel(false);
    updater_service::spawn_auto_updater(settings.clone(), restart_tx);

    let addr = format!("{}:{}", config.host, config.port);
    let hub = GatewayHub::new();
    hub.spawn_heartbeat_reaper(db.clone());

    let storage = MediaStorageTracker::new();
    storage.spawn_reconciler(config.media_dir.clone());
    storage_service::spawn_retention_worker(
        db.clone(),
        settings.clone(),
        storage.clone(),
        config.media_dir.clone(),
    );

    let state = AppState {
        config,
        settings,
        metrics: ServerMetrics::new(),
        storage,
        db,
        hub,
        caches: rigel_server::cache::RuntimeCaches::default(),
    };
    let app = build_app(state);

    let listener = TcpListener::bind(&addr).await.unwrap();
    info!("API listening at http://{}", listener.local_addr().unwrap());
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal(restart_rx.clone()))
    .await
    .unwrap();

    if *restart_rx.borrow() {
        restart_current_process();
    }
}

async fn run_tui() {
    let config = Arc::new(AppConfig::from_env());

    let db = match db::init(&config.database_url, config.db_max_connections).await {
        Ok(pool) => pool,
        Err(err) => {
            eprintln!("Failed to connect to the database: {err}");
            std::process::exit(1);
        }
    };

    let settings = match settings_service::load_or_seed(&db).await {
        Ok(store) => store,
        Err(err) => {
            eprintln!("Failed to load runtime instance settings: {err}");
            std::process::exit(1);
        }
    };

    if let Err(err) = tui::run(config, settings, db).await {
        eprintln!("TUI error: {err}");
        std::process::exit(1);
    }
}

fn print_startup_outcome(res: Result<startup_service::StartupOutcome, String>, action_desc: &str) {
    match res {
        Ok(outcome) => {
            println!("{}", outcome.summary);
            for note in outcome.notes {
                println!("{note}");
            }
        }
        Err(err) => {
            eprintln!("Failed to {action_desc}: {err}");
            std::process::exit(1);
        }
    }
}

fn run_service_command(cmd: ServiceCommand) {
    match cmd {
        ServiceCommand::Install { scope, dir, now } => {
            let scope = startup_service::ScopeChoice::from_flags(scope.user, scope.system);
            print_startup_outcome(
                startup_service::install_startup(scope, dir, now),
                "install service",
            );
        }
        ServiceCommand::Uninstall { scope } => {
            let scope = startup_service::ScopeChoice::from_flags(scope.user, scope.system);
            print_startup_outcome(
                startup_service::uninstall_startup(scope),
                "uninstall service",
            );
        }
        other => {
            if let Some((scope, action)) = other.as_lifecycle_action() {
                run_service_action(scope, action);
            }
        }
    }
}

fn run_service_action(scope: ScopeArgs, action: ServiceAction) {
    let scope = startup_service::ScopeChoice::from_flags(scope.user, scope.system);
    let desc = format!("{} service", action.verb());
    print_startup_outcome(startup_service::control_service(scope, action), &desc);
}

async fn run_update(check_only: bool, include_prerelease: bool, force: bool) {
    println!(
        "Checking for updates (current: v{}, target: {})...",
        env!("CARGO_PKG_VERSION"),
        updater_service::current_target_triple().unwrap_or("unsupported")
    );

    let res = match updater_service::check_for_updates(include_prerelease).await {
        Ok(r) => r,
        Err(err) => {
            eprintln!("Update check failed: {err}");
            std::process::exit(1);
        }
    };

    println!(
        "Latest release: {} ({})",
        res.release.tag_name, res.release.html_url
    );

    if !res.update_available && !force {
        println!("rigel-server is already up to date.");
        return;
    }

    if check_only {
        if res.update_available {
            println!("Update available! Run `rigel-server update` to install.");
        }
        return;
    }

    println!("Downloading and verifying SHA-256 checksum...");
    match updater_service::apply_update(&res.release).await {
        Ok(exe_path) => {
            println!(
                "Successfully updated {} to {}.",
                exe_path.display(),
                res.release.tag_name
            );
            println!(
                "Restart rigel-server (e.g. `rigel-server service restart` if registered as a service) to run the new version (any DB migrations apply automatically on boot)."
            );
        }
        Err(err) => {
            eprintln!("Update failed: {err}");
            std::process::exit(1);
        }
    }
}

async fn shutdown_signal(mut restart_rx: tokio::sync::watch::Receiver<bool>) {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("Failed to install Ctrl+C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("Failed to install SIGTERM handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    let auto_restart = async {
        let _ = restart_rx.wait_for(|&v| v).await;
    };

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
        _ = auto_restart => {},
    }

    info!("Shutdown signal received, draining server...");
}

fn restart_current_process() {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        if let Ok(exe) = std::env::current_exe() {
            let mut cmd = std::process::Command::new(&exe);
            cmd.args(std::env::args_os().skip(1));
            let err = cmd.exec();
            tracing::error!(error = %err, path = %exe.display(), "Failed to exec updated binary");
        }
    }
    #[cfg(not(unix))]
    {
        info!("Updated binary ready; please restart rigel-server to apply.");
    }
}
