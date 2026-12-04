use reqwest::StatusCode;
use serde_json::Value;

use rigel_server::{
    metrics::{INTERNAL_METRICS_HEADER, INTERNAL_METRICS_PATH, metrics_auth_token},
    settings::RegistrationMode,
};

use crate::spawn_test_server;

#[tokio::test]
async fn discovery_and_well_known_endpoints_respond_with_expected_schema() {
    let base = spawn_test_server(RegistrationMode::Open, vec!["*".to_string()]).await;
    let client = reqwest::Client::new();

    let ping_res = client.get(format!("{base}/api/ping")).send().await.unwrap();
    assert_eq!(ping_res.status(), StatusCode::OK);
    assert_eq!(
        ping_res
            .headers()
            .get("x-content-type-options")
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );
    assert_eq!(
        ping_res
            .headers()
            .get("x-frame-options")
            .and_then(|v| v.to_str().ok()),
        Some("DENY")
    );
    assert_eq!(
        ping_res
            .headers()
            .get("referrer-policy")
            .and_then(|v| v.to_str().ok()),
        Some("no-referrer")
    );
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
    assert_eq!(
        aliased
            .headers()
            .get("content-security-policy")
            .and_then(|v| v.to_str().ok()),
        Some("sandbox; default-src 'none'")
    );
    assert_eq!(aliased.bytes().await.unwrap(), direct_bytes);

    let dotfile = client
        .get(format!("{base}/static/emoji/.ready"))
        .send()
        .await
        .unwrap();
    assert_eq!(dotfile.status(), StatusCode::NOT_FOUND);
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
    assert_eq!(body["media_used_bytes"], 0);
    assert_eq!(body["media_used_files"], 0);
    assert!(body["media_quota_bytes"].is_null());
    assert!(body["disk_total_bytes"].is_null());
    assert_eq!(body["media_min_free_bytes"], 512 * 1024 * 1024);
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
        .header(INTERNAL_ADMIN_HEADER, &valid_token)
        .header("content-type", "application/json")
        .body(payload)
        .send()
        .await
        .unwrap();
    assert_eq!(ok.status(), StatusCode::NO_CONTENT);

    let storage_sync = client
        .post(format!("{base}{INTERNAL_ADMIN_SYNC_PATH}"))
        .header(INTERNAL_ADMIN_HEADER, valid_token)
        .header("content-type", "application/json")
        .body(r#"{"op":"refresh_storage_stats"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(storage_sync.status(), StatusCode::NO_CONTENT);
}
