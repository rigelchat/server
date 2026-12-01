use reqwest::StatusCode;
use serde_json::Value;

use rigel_server::settings::RegistrationMode;

use crate::{spawn_test_server_with_settings, test_settings};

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
