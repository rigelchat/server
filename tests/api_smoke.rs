use std::sync::Arc;

use reqwest::StatusCode;
use serde_json::Value;
use sqlx::mysql::MySqlPoolOptions;
use tokio::net::TcpListener;

use rigel_server::{
    build_app,
    config::AppConfig,
    gateway::hub::GatewayHub,
    metrics::{INTERNAL_METRICS_HEADER, INTERNAL_METRICS_PATH, ServerMetrics, metrics_auth_token},
    settings::{RegistrationMode, RuntimeSettings, SettingsStore},
    state::AppState,
};

fn test_config(cors_allowed_origins: Vec<String>) -> AppConfig {
    AppConfig {
        host: "127.0.0.1".to_string(),
        port: 0,
        public_http_url: "http://127.0.0.1:3000".to_string(),
        public_ws_url: "ws://127.0.0.1:3000".to_string(),
        cors_allowed_origins,
        database_url: "mysql://rigel:rigel@127.0.0.1:3306/rigel".to_string(),
        db_max_connections: 1,
        auth_secret: "test_secret_with_at_least_32_characters_for_hmac".to_string(),
    }
}

fn test_settings(registration_mode: RegistrationMode) -> RuntimeSettings {
    let mut settings = RuntimeSettings::default();
    settings.auth.registration_mode = registration_mode;
    settings.branding.name = "Rigel Test".to_string();
    settings.branding.description = Some("Test instance".to_string());
    settings.branding.color = Some("#112233".to_string());
    settings
}

async fn spawn_test_server_with_settings(
    cors_allowed_origins: Vec<String>,
    settings: RuntimeSettings,
) -> (String, SettingsStore) {
    let cfg = test_config(cors_allowed_origins);
    let db = MySqlPoolOptions::new()
        .connect_lazy(&cfg.database_url)
        .expect("valid lazy mysql url");
    let store = SettingsStore::new(settings);
    let state = AppState {
        config: Arc::new(cfg),
        settings: store.clone(),
        metrics: ServerMetrics::new(),
        db,
        hub: GatewayHub::new(),
    };

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral port");
    let addr = listener.local_addr().expect("local addr");
    let app = build_app(state);

    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (format!("http://{addr}"), store)
}

async fn spawn_test_server(
    registration_mode: RegistrationMode,
    cors_allowed_origins: Vec<String>,
) -> String {
    spawn_test_server_with_settings(cors_allowed_origins, test_settings(registration_mode))
        .await
        .0
}

#[tokio::test]
async fn discovery_and_well_known_endpoints_respond_with_expected_schema() {
    let base = spawn_test_server(RegistrationMode::Open, vec!["*".to_string()]).await;
    let client = reqwest::Client::new();

    let ping_res = client.get(format!("{base}/api/ping")).send().await.unwrap();
    assert_eq!(ping_res.status(), StatusCode::OK);
    let ping_json: Value = serde_json::from_slice(&ping_res.bytes().await.unwrap()).unwrap();
    assert_eq!(ping_json["ping"], "pong!");
    assert_eq!(ping_json["instance"]["name"], "Rigel Test");

    let ping_v9 = client
        .get(format!("{base}/api/v9/ping"))
        .send()
        .await
        .unwrap();
    assert_eq!(ping_v9.status(), StatusCode::OK);

    let fluxer_res = client
        .get(format!("{base}/.well-known/fluxer"))
        .send()
        .await
        .unwrap();
    assert_eq!(fluxer_res.status(), StatusCode::OK);
    let fluxer_json: Value = serde_json::from_slice(&fluxer_res.bytes().await.unwrap()).unwrap();
    assert_eq!(fluxer_json["api_code_version"], 9);
    assert_eq!(fluxer_json["features"]["account_identity"], "username");

    let spacebar_res = client
        .get(format!("{base}/.well-known/spacebar/client"))
        .send()
        .await
        .unwrap();
    assert_eq!(spacebar_res.status(), StatusCode::OK);
    let spacebar_json: Value =
        serde_json::from_slice(&spacebar_res.bytes().await.unwrap()).unwrap();
    assert_eq!(spacebar_json["api"]["apiVersions"]["default"], 9);

    let cats_res = client
        .get(format!("{base}/api/discovery/categories"))
        .send()
        .await
        .unwrap();
    assert_eq!(cats_res.status(), StatusCode::OK);
    let cats: Vec<Value> = serde_json::from_slice(&cats_res.bytes().await.unwrap()).unwrap();
    assert_eq!(cats.len(), 9);

    let gw_res = client
        .get(format!("{base}/api/gateway/bot"))
        .send()
        .await
        .unwrap();
    assert_eq!(gw_res.status(), StatusCode::OK);
    let gw_json: Value = serde_json::from_slice(&gw_res.bytes().await.unwrap()).unwrap();
    assert_eq!(gw_json["url"], "ws://127.0.0.1:3000/gateway");
    assert_eq!(gw_json["shards"], 1);
}

#[tokio::test]
async fn auth_rejection_validation_and_closed_registration_work_deterministically() {
    let base = spawn_test_server(RegistrationMode::Closed, vec!["*".to_string()]).await;
    let client = reqwest::Client::new();

    for (method, path) in [
        (reqwest::Method::GET, "/api/users/@me"),
        (reqwest::Method::GET, "/api/users/@me/guilds"),
        (reqwest::Method::PATCH, "/api/users/@me/settings"),
        (reqwest::Method::POST, "/api/guilds"),
        (reqwest::Method::GET, "/api/guilds/123456/invites"),
        (reqwest::Method::GET, "/api/v9/guilds/123456/invites"),
        (reqwest::Method::GET, "/api/channels/123456/invites"),
        (reqwest::Method::GET, "/api/v9/channels/123456/invites"),
        (reqwest::Method::GET, "/api/channels/123456/messages"),
    ] {
        let res = client
            .request(method, format!("{base}{path}"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
        let body: Value = serde_json::from_slice(&res.bytes().await.unwrap()).unwrap();
        assert_eq!(body["code"], "MISSING_AUTHORIZATION");
    }

    let bad_token = client
        .get(format!("{base}/api/users/@me"))
        .header("authorization", "Bearer invalid.session.sig")
        .send()
        .await
        .unwrap();
    assert_eq!(bad_token.status(), StatusCode::UNAUTHORIZED);
    let body: Value = serde_json::from_slice(&bad_token.bytes().await.unwrap()).unwrap();
    assert_eq!(body["code"], "INVALID_AUTH_TOKEN");

    let bad_json = client
        .post(format!("{base}/api/auth/login"))
        .header("content-type", "application/json")
        .body("{not valid json")
        .send()
        .await
        .unwrap();
    assert_eq!(bad_json.status(), StatusCode::BAD_REQUEST);
    let body: Value = serde_json::from_slice(&bad_json.bytes().await.unwrap()).unwrap();
    assert_eq!(body["code"], "INVALID_FORM_BODY");

    let reg_closed = client
        .post(format!("{base}/api/auth/register"))
        .header("content-type", "application/json")
        .body(r#"{"username":"alice","password":"strongpassword"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(reg_closed.status(), StatusCode::FORBIDDEN);
    let body: Value = serde_json::from_slice(&reg_closed.bytes().await.unwrap()).unwrap();
    assert_eq!(body["code"], "REGISTRATION_CLOSED");

    let suggest = client
        .post(format!("{base}/api/auth/username-suggestions"))
        .header("content-type", "application/json")
        .body(r#"{"global_name":"Jean Dupont!"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(suggest.status(), StatusCode::OK);
    let body: Value = serde_json::from_slice(&suggest.bytes().await.unwrap()).unwrap();
    assert_eq!(body["suggestions"][0], "jean_dupont");
}

#[tokio::test]
async fn cors_allows_only_configured_origins_and_auth_rate_limit_triggers_429() {
    let base = spawn_test_server(
        RegistrationMode::Open,
        vec!["https://app.example.com".to_string()],
    )
    .await;
    let client = reqwest::Client::new();

    let allowed = client
        .get(format!("{base}/api/ping"))
        .header("origin", "https://app.example.com")
        .send()
        .await
        .unwrap();
    assert_eq!(
        allowed
            .headers()
            .get("access-control-allow-origin")
            .and_then(|v| v.to_str().ok()),
        Some("https://app.example.com")
    );

    let disallowed = client
        .get(format!("{base}/api/ping"))
        .header("origin", "https://evil.example")
        .send()
        .await
        .unwrap();
    assert!(
        disallowed
            .headers()
            .get("access-control-allow-origin")
            .is_none()
    );

    for _ in 0..15 {
        let res = client
            .post(format!("{base}/api/auth/login"))
            .header("content-type", "application/json")
            .body("{bad")
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    }

    let throttled = client
        .post(format!("{base}/api/auth/login"))
        .header("content-type", "application/json")
        .body("{bad")
        .send()
        .await
        .unwrap();
    assert_eq!(throttled.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(throttled.headers().contains_key("retry-after"));
    let body: Value = serde_json::from_slice(&throttled.bytes().await.unwrap()).unwrap();
    assert_eq!(body["code"], "RATE_LIMITED");
    assert_eq!(body["global"], false);
    assert!(body["retry_after"].as_f64().is_some_and(|v| v > 0.0));
}

#[tokio::test]
async fn read_states_endpoints_require_auth_and_enforce_ack_bulk_rate_limit() {
    let base = spawn_test_server(RegistrationMode::Open, vec!["*".to_string()]).await;
    let client = reqwest::Client::new();

    for path in [
        "/api/read-states/ack",
        "/api/read-states/ack-bulk",
        "/api/channels/123456/messages/789012/ack",
    ] {
        let res = client
            .post(format!("{base}{path}"))
            .header("content-type", "application/json")
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
        let body: Value = serde_json::from_slice(&res.bytes().await.unwrap()).unwrap();
        assert_eq!(body["code"], "MISSING_AUTHORIZATION");
    }

    for _ in 0..18 {
        let res = client
            .post(format!("{base}/api/read-states/ack-bulk"))
            .header("content-type", "application/json")
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }

    let throttled = client
        .post(format!("{base}/api/read-states/ack-bulk"))
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(throttled.status(), StatusCode::TOO_MANY_REQUESTS);
    let body: Value = serde_json::from_slice(&throttled.bytes().await.unwrap()).unwrap();
    assert_eq!(body["code"], "RATE_LIMITED");
}

#[tokio::test]
async fn discovery_endpoints_validate_live_settings_queries_auth_and_rate_limits() {
    let (base, store) = spawn_test_server_with_settings(
        vec!["*".to_string()],
        test_settings(RegistrationMode::Open),
    )
    .await;
    let client = reqwest::Client::new();

    let well_known = client
        .get(format!("{base}/.well-known/fluxer"))
        .send()
        .await
        .unwrap();
    assert_eq!(well_known.status(), StatusCode::OK);
    let wk_json: Value = serde_json::from_slice(&well_known.bytes().await.unwrap()).unwrap();
    assert_eq!(wk_json["features"]["discovery_enabled"], true);

    let mut disabled = (*store.get()).clone();
    disabled.discovery.enabled = false;
    disabled.branding.name = "Rigel Live Reloaded".to_string();
    store.replace(2, disabled);

    let wk_reloaded = client
        .get(format!("{base}/.well-known/fluxer"))
        .send()
        .await
        .unwrap();
    let wk_reloaded_json: Value =
        serde_json::from_slice(&wk_reloaded.bytes().await.unwrap()).unwrap();
    assert_eq!(wk_reloaded_json["features"]["discovery_enabled"], false);
    assert_eq!(
        wk_reloaded_json["app_public"]["branding"]["product_name"],
        "Rigel Live Reloaded"
    );

    let search_off = client
        .get(format!("{base}/api/discovery/guilds"))
        .send()
        .await
        .unwrap();
    assert_eq!(search_off.status(), StatusCode::BAD_REQUEST);
    let body: Value = serde_json::from_slice(&search_off.bytes().await.unwrap()).unwrap();
    assert_eq!(body["code"], "DISCOVERY_DISABLED");

    let mut enabled = (*store.get()).clone();
    enabled.discovery.enabled = true;
    store.replace(3, enabled);

    for query in ["category=99", "language=xx-YY", "sort_by=invalid"] {
        let res = client
            .get(format!("{base}/api/discovery/guilds?{query}"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        let body: Value = serde_json::from_slice(&res.bytes().await.unwrap()).unwrap();
        assert_eq!(body["code"], "INVALID_FORM_BODY");
    }

    for (method, path) in [
        (reqwest::Method::GET, "/api/guilds/123456/discovery"),
        (reqwest::Method::GET, "/api/v9/guilds/123456/discovery"),
        (
            reqwest::Method::GET,
            "/api/discovery/guilds/123456/channels/789012",
        ),
        (reqwest::Method::POST, "/api/guilds/123456/discovery"),
        (reqwest::Method::PATCH, "/api/guilds/123456/discovery"),
        (reqwest::Method::DELETE, "/api/guilds/123456/discovery"),
    ] {
        let res = client
            .request(method, format!("{base}{path}"))
            .header("content-type", "application/json")
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
        let body: Value = serde_json::from_slice(&res.bytes().await.unwrap()).unwrap();
        assert_eq!(body["code"], "MISSING_AUTHORIZATION");
    }

    for _ in 0..2 {
        let res = client
            .post(format!("{base}/api/guilds/123456/discovery"))
            .header("content-type", "application/json")
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }

    let apply_throttled = client
        .post(format!("{base}/api/guilds/123456/discovery"))
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(apply_throttled.status(), StatusCode::TOO_MANY_REQUESTS);
    let body: Value = serde_json::from_slice(&apply_throttled.bytes().await.unwrap()).unwrap();
    assert_eq!(body["code"], "RATE_LIMITED");

    for _ in 0..10 {
        let res = client
            .post(format!("{base}/api/discovery/guilds/123456/join"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }

    let join_throttled = client
        .post(format!("{base}/api/discovery/guilds/123456/join"))
        .send()
        .await
        .unwrap();
    assert_eq!(join_throttled.status(), StatusCode::TOO_MANY_REQUESTS);
    let body: Value = serde_json::from_slice(&join_throttled.bytes().await.unwrap()).unwrap();
    assert_eq!(body["code"], "RATE_LIMITED");
}

#[tokio::test]
async fn static_avatar_routes_share_single_directory() {
    let base = spawn_test_server(RegistrationMode::Open, vec!["*".to_string()]).await;
    let client = reqwest::Client::new();

    let direct = client
        .get(format!("{base}/static/avatars/0.png"))
        .send()
        .await
        .unwrap();
    assert_eq!(direct.status(), StatusCode::OK);
    let direct_bytes = direct.bytes().await.unwrap();

    let aliased = client
        .get(format!("{base}/static/embed/avatars/0.png"))
        .send()
        .await
        .unwrap();
    assert_eq!(aliased.status(), StatusCode::OK);
    assert_eq!(aliased.bytes().await.unwrap(), direct_bytes);
}

#[tokio::test]
async fn internal_metrics_endpoint_enforces_hmac_token_and_tracks_http_counts() {
    let base = spawn_test_server(RegistrationMode::Open, vec!["*".to_string()]).await;
    let client = reqwest::Client::new();

    let unauth = client
        .get(format!("{base}{INTERNAL_METRICS_PATH}"))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    let wrong = client
        .get(format!("{base}{INTERNAL_METRICS_PATH}"))
        .header(INTERNAL_METRICS_HEADER, "bad-token")
        .send()
        .await
        .unwrap();
    assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);

    let _ = client.get(format!("{base}/api/ping")).send().await.unwrap();

    let valid_token =
        metrics_auth_token("test_secret_with_at_least_32_characters_for_hmac").unwrap();
    let ok = client
        .get(format!("{base}{INTERNAL_METRICS_PATH}"))
        .header(INTERNAL_METRICS_HEADER, valid_token)
        .send()
        .await
        .unwrap();
    assert_eq!(ok.status(), StatusCode::OK);
    let body: Value = serde_json::from_slice(&ok.bytes().await.unwrap()).unwrap();
    assert!(body["http_requests_total"].as_u64().is_some_and(|n| n >= 1));
    assert_eq!(body["ws_sessions"], 0);
}

#[tokio::test]
async fn internal_admin_sync_endpoint_enforces_hmac_token() {
    use rigel_server::services::admin::live_sync::{
        INTERNAL_ADMIN_HEADER, INTERNAL_ADMIN_SYNC_PATH, admin_sync_token,
    };

    let base = spawn_test_server(RegistrationMode::Open, vec!["*".to_string()]).await;
    let client = reqwest::Client::new();
    let payload = r#"{"op":"close_user_sessions","user_id":"123456"}"#;

    let unauth = client
        .post(format!("{base}{INTERNAL_ADMIN_SYNC_PATH}"))
        .header("content-type", "application/json")
        .body(payload)
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    let wrong = client
        .post(format!("{base}{INTERNAL_ADMIN_SYNC_PATH}"))
        .header(INTERNAL_ADMIN_HEADER, "invalid-token")
        .header("content-type", "application/json")
        .body(payload)
        .send()
        .await
        .unwrap();
    assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);

    let valid_token = admin_sync_token("test_secret_with_at_least_32_characters_for_hmac").unwrap();
    let ok = client
        .post(format!("{base}{INTERNAL_ADMIN_SYNC_PATH}"))
        .header(INTERNAL_ADMIN_HEADER, valid_token)
        .header("content-type", "application/json")
        .body(payload)
        .send()
        .await
        .unwrap();
    assert_eq!(ok.status(), StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn channel_typing_endpoint_requires_auth_and_enforces_rate_limit() {
    let base = spawn_test_server(RegistrationMode::Open, vec!["*".to_string()]).await;
    let client = reqwest::Client::new();

    for path in [
        "/api/channels/123456/typing",
        "/api/v9/channels/123456/typing",
    ] {
        let res = client.post(format!("{base}{path}")).send().await.unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
        let body: Value = serde_json::from_slice(&res.bytes().await.unwrap()).unwrap();
        assert_eq!(body["code"], "MISSING_AUTHORIZATION");
    }

    let bad_token = client
        .post(format!("{base}/api/channels/123456/typing"))
        .header("authorization", "Bearer invalid.session.sig")
        .send()
        .await
        .unwrap();
    assert_eq!(bad_token.status(), StatusCode::UNAUTHORIZED);
    let body: Value = serde_json::from_slice(&bad_token.bytes().await.unwrap()).unwrap();
    assert_eq!(body["code"], "INVALID_AUTH_TOKEN");

    for _ in 0..17 {
        let res = client
            .post(format!("{base}/api/channels/123456/typing"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }

    let throttled = client
        .post(format!("{base}/api/channels/123456/typing"))
        .send()
        .await
        .unwrap();
    assert_eq!(throttled.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(throttled.headers().contains_key("retry-after"));
    let body: Value = serde_json::from_slice(&throttled.bytes().await.unwrap()).unwrap();
    assert_eq!(body["code"], "RATE_LIMITED");
    assert_eq!(body["global"], false);
}
