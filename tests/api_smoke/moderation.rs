use reqwest::StatusCode;
use serde_json::Value;

use rigel_server::settings::RegistrationMode;

use crate::spawn_test_server;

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

#[tokio::test]
async fn moderation_search_bulk_delete_and_audit_logs_enforce_dedicated_rate_limits() {
    let base = spawn_test_server(RegistrationMode::Open, vec!["*".to_string()]).await;
    let client = reqwest::Client::new();

    // Shared bucket across /api and /api/v9 on the same channel (10 req / 10s).
    for idx in 0..10 {
        let prefix = if idx % 2 == 0 { "/api" } else { "/api/v9" };
        let res = client
            .post(format!(
                "{base}{prefix}/channels/123456/messages/bulk-delete"
            ))
            .header("content-type", "application/json")
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }

    let bulk_throttled = client
        .post(format!("{base}/api/channels/123456/messages/bulk-delete"))
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(bulk_throttled.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(bulk_throttled.headers().contains_key("retry-after"));
    assert_eq!(
        bulk_throttled
            .headers()
            .get("x-ratelimit-scope")
            .and_then(|v| v.to_str().ok()),
        Some("user")
    );
    assert_eq!(
        bulk_throttled
            .headers()
            .get("x-ratelimit-limit")
            .and_then(|v| v.to_str().ok()),
        Some("10")
    );
    assert_eq!(
        bulk_throttled
            .headers()
            .get("x-ratelimit-remaining")
            .and_then(|v| v.to_str().ok()),
        Some("0")
    );
    assert!(bulk_throttled.headers().contains_key("x-ratelimit-bucket"));
    let body: Value = serde_json::from_slice(&bulk_throttled.bytes().await.unwrap()).unwrap();
    assert_eq!(body["code"], "RATE_LIMITED");
    assert_eq!(body["global"], false);

    // Another channel's bulk-delete and guild moderation endpoints have independent buckets.
    let other_channel = client
        .post(format!("{base}/api/channels/789012/messages/bulk-delete"))
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(other_channel.status(), StatusCode::UNAUTHORIZED);

    for _ in 0..10 {
        let res = client
            .put(format!("{base}/api/guilds/123456/bans/999000"))
            .header("content-type", "application/json")
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }
    let ban_throttled = client
        .put(format!("{base}/api/v9/guilds/123456/bans/999000"))
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(ban_throttled.status(), StatusCode::TOO_MANY_REQUESTS);

    for _ in 0..15 {
        let res = client
            .post(format!("{base}/api/guilds/123456/members-search"))
            .header("content-type", "application/json")
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }
    let search_throttled = client
        .post(format!("{base}/api/v9/guilds/123456/members-search"))
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(search_throttled.status(), StatusCode::TOO_MANY_REQUESTS);

    // Bot callers receive route headers even on auth/handler responses.
    let bot_audit_res = client
        .get(format!("{base}/api/guilds/123456/audit-logs"))
        .header("authorization", "Bot invalid.bot.token")
        .send()
        .await
        .unwrap();
    assert_eq!(bot_audit_res.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        bot_audit_res
            .headers()
            .get("x-ratelimit-limit")
            .and_then(|v| v.to_str().ok()),
        Some("20")
    );
    assert_eq!(
        bot_audit_res
            .headers()
            .get("x-ratelimit-remaining")
            .and_then(|v| v.to_str().ok()),
        Some("19")
    );
}
