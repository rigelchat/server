mod auth;
mod core;
mod discovery;
mod media;
mod moderation;

use std::sync::Arc;

use sqlx::mysql::MySqlPoolOptions;
use tokio::net::TcpListener;

use rigel_server::{
    build_app,
    config::AppConfig,
    gateway::hub::GatewayHub,
    metrics::ServerMetrics,
    services::storage_service::MediaStorageTracker,
    settings::{RegistrationMode, RuntimeSettings, SettingsStore},
    state::AppState,
};

pub(crate) fn test_config(cors_allowed_origins: Vec<String>) -> AppConfig {
    test_config_with_media_dir(cors_allowed_origins, "static/media".to_string())
}

pub(crate) fn test_config_with_media_dir(
    cors_allowed_origins: Vec<String>,
    media_dir: String,
) -> AppConfig {
    AppConfig {
        host: "127.0.0.1".to_string(),
        port: 0,
        public_http_url: "http://127.0.0.1:3000".to_string(),
        public_ws_url: "ws://127.0.0.1:3000".to_string(),
        cors_allowed_origins,
        trusted_proxies: vec![],
        database_url: "mysql://rigel:rigel@127.0.0.1:3306/rigel".to_string(),
        db_max_connections: 1,
        media_dir,
        auth_secret: "test_secret_with_at_least_32_characters_for_hmac".to_string(),
        klipy_api_key: None,
    }
}

pub(crate) fn test_settings(registration_mode: RegistrationMode) -> RuntimeSettings {
    let mut settings = RuntimeSettings::default();
    settings.auth.registration_mode = registration_mode;
    settings.branding.name = "Rigel Test".to_string();
    settings.branding.description = Some("Test instance".to_string());
    settings.branding.color = Some("#112233".to_string());
    settings
}

pub(crate) async fn spawn_test_server_with_settings(
    cors_allowed_origins: Vec<String>,
    settings: RuntimeSettings,
) -> (String, SettingsStore) {
    spawn_test_server_with_config(test_config(cors_allowed_origins), settings).await
}

pub(crate) async fn spawn_test_server_with_config(
    cfg: AppConfig,
    settings: RuntimeSettings,
) -> (String, SettingsStore) {
    let db = MySqlPoolOptions::new()
        .connect_lazy(&cfg.database_url)
        .expect("valid lazy mysql url");
    let store = SettingsStore::new(settings);
    let state = AppState {
        config: Arc::new(cfg),
        settings: store.clone(),
        metrics: ServerMetrics::new(),
        storage: MediaStorageTracker::new(),
        db,
        hub: GatewayHub::new(),
        caches: rigel_server::cache::RuntimeCaches::default(),
    };

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral port");
    let addr = listener.local_addr().expect("local addr");
    let app = build_app(state);

    tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await;
    });

    (format!("http://{addr}"), store)
}

pub(crate) async fn spawn_test_server(
    registration_mode: RegistrationMode,
    cors_allowed_origins: Vec<String>,
) -> String {
    spawn_test_server_with_settings(cors_allowed_origins, test_settings(registration_mode))
        .await
        .0
}
