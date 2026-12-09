use reqwest::StatusCode;
use serde_json::Value;

use rigel_server::settings::RegistrationMode;

use crate::spawn_test_server;

#[tokio::test]
async fn auth_rejection_validation_and_closed_registration_work_deterministically() {
    let client = reqwest::Client::new();

    let unauth_routes = [
        (reqwest::Method::GET, "/api/users/@me"),
        (reqwest::Method::GET, "/api/users/check-tag?username=alice"),
        (
            reqwest::Method::GET,
            "/api/users/check-tag?username=alice&discriminator=0000",
        ),
        (
            reqwest::Method::GET,
            "/api/v9/users/check-tag?username=alice&discriminator=0000",
        ),
        (
            reqwest::Method::POST,
            "/api/users/@me/profile-badges/preview",
        ),
        (
            reqwest::Method::POST,
            "/api/v9/users/@me/profile-badges/preview",
        ),
        (reqwest::Method::GET, "/api/users/@me/guilds"),
        (reqwest::Method::PATCH, "/api/users/@me/settings"),
        (reqwest::Method::POST, "/api/guilds"),
        (reqwest::Method::GET, "/api/guilds/123456/invites"),
        (reqwest::Method::GET, "/api/v9/guilds/123456/invites"),
        (reqwest::Method::DELETE, "/api/guilds/123456/members/789012"),
        (
            reqwest::Method::DELETE,
            "/api/v9/guilds/123456/members/789012",
        ),
        (reqwest::Method::PATCH, "/api/guilds/123456/members/789012"),
        (reqwest::Method::PATCH, "/api/guilds/123456/members/@me"),
        (reqwest::Method::POST, "/api/guilds/123456/members-search"),
        (
            reqwest::Method::POST,
            "/api/v9/guilds/123456/members-search",
        ),
        (reqwest::Method::GET, "/api/guilds/123456/bans"),
        (reqwest::Method::GET, "/api/v9/guilds/123456/bans"),
        (reqwest::Method::GET, "/api/guilds/123456/bans/789012"),
        (reqwest::Method::PUT, "/api/guilds/123456/bans/789012"),
        (reqwest::Method::DELETE, "/api/guilds/123456/bans/789012"),
        (reqwest::Method::GET, "/api/channels/123456/invites"),
        (reqwest::Method::GET, "/api/v9/channels/123456/invites"),
        (reqwest::Method::GET, "/api/channels/123456/messages"),
        (
            reqwest::Method::POST,
            "/api/channels/123456/messages/bulk-delete",
        ),
        (
            reqwest::Method::POST,
            "/api/v9/channels/123456/messages/bulk-delete",
        ),
        (reqwest::Method::GET, "/api/guilds/123456/audit-logs"),
        (reqwest::Method::GET, "/api/v9/guilds/123456/audit-logs"),
        (reqwest::Method::GET, "/api/guilds/123456/emojis"),
        (reqwest::Method::POST, "/api/guilds/123456/emojis"),
        (reqwest::Method::POST, "/api/guilds/123456/emojis/bulk"),
        (reqwest::Method::POST, "/api/guilds/123456/emojis/clone"),
        (reqwest::Method::PATCH, "/api/guilds/123456/emojis/789012"),
        (reqwest::Method::DELETE, "/api/guilds/123456/emojis/789012"),
        (reqwest::Method::GET, "/api/emojis/789012/metadata"),
        (reqwest::Method::GET, "/api/emojis/789012/source"),
        (reqwest::Method::GET, "/api/users/@me/channels"),
        (reqwest::Method::GET, "/api/v9/users/@me/channels"),
        (reqwest::Method::GET, "/api/users/@me/applications"),
        (reqwest::Method::GET, "/api/v9/users/@me/sudo/mfa-methods"),
        (reqwest::Method::POST, "/api/oauth2/applications"),
        (reqwest::Method::GET, "/api/oauth2/applications/@me"),
        (reqwest::Method::GET, "/api/applications/@me"),
        (reqwest::Method::GET, "/api/oauth2/applications/123456"),
        (reqwest::Method::PATCH, "/api/oauth2/applications/123456"),
        (
            reqwest::Method::PATCH,
            "/api/oauth2/applications/123456/bot",
        ),
        (reqwest::Method::DELETE, "/api/oauth2/applications/123456"),
        (reqwest::Method::POST, "/api/oauth2/authorize/consent"),
        (
            reqwest::Method::POST,
            "/api/oauth2/applications/123456/bot/reset-token",
        ),
        (
            reqwest::Method::POST,
            "/api/v9/oauth2/applications/123456/bot/reset-token",
        ),
    ];

    // Chunk below the 50 req/s global rate limit so fast test runs stay deterministic.
    let mut base = String::new();
    for chunk in unauth_routes.chunks(40) {
        base = spawn_test_server(RegistrationMode::Closed, vec!["*".to_string()]).await;
        for (method, path) in chunk {
            let res = client
                .request(method.clone(), format!("{base}{path}"))
                .send()
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
            let body: Value = serde_json::from_slice(&res.bytes().await.unwrap()).unwrap();
            assert_eq!(body["code"], "MISSING_AUTHORIZATION");
        }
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
async fn application_endpoints_enforce_dedicated_rate_limits() {
    let base = spawn_test_server(RegistrationMode::Open, vec!["*".to_string()]).await;
    let client = reqwest::Client::new();

    for idx in 0..10 {
        let prefix = if idx % 2 == 0 { "/api" } else { "/api/v9" };
        let res = client
            .post(format!("{base}{prefix}/oauth2/applications"))
            .header("content-type", "application/json")
            .body(r#"{"name":"MyBot"}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }

    let create_throttled = client
        .post(format!("{base}/api/oauth2/applications"))
        .header("content-type", "application/json")
        .body(r#"{"name":"MyBot"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(create_throttled.status(), StatusCode::TOO_MANY_REQUESTS);

    for _ in 0..10 {
        let res = client
            .post(format!(
                "{base}/api/oauth2/applications/123456/bot/reset-token"
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }

    let reset_throttled = client
        .post(format!(
            "{base}/api/v9/oauth2/applications/123456/bot/reset-token"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(reset_throttled.status(), StatusCode::TOO_MANY_REQUESTS);

    let other_app = client
        .post(format!(
            "{base}/api/oauth2/applications/789012/bot/reset-token"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(other_app.status(), StatusCode::UNAUTHORIZED);

    let bad_public_auth = client
        .get(format!("{base}/api/oauth2/applications/123456/public"))
        .header("authorization", "Bearer invalid.session.sig")
        .send()
        .await
        .unwrap();
    assert_eq!(bad_public_auth.status(), StatusCode::UNAUTHORIZED);

    // Use a dedicated test server so the 31 update checks stay below the 50 req/s global limit.
    let update_base = spawn_test_server(RegistrationMode::Open, vec!["*".to_string()]).await;
    for idx in 0..30 {
        let path = if idx % 2 == 0 {
            "/api/oauth2/applications/123456"
        } else {
            "/api/v9/oauth2/applications/123456/bot"
        };
        let res = client
            .patch(format!("{update_base}{path}"))
            .header("content-type", "application/json")
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }

    let update_throttled = client
        .patch(format!("{update_base}/api/oauth2/applications/123456"))
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(update_throttled.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn ownership_transfer_gifs_and_favorite_resolve_require_auth_and_enforce_rate_limits() {
    let base = spawn_test_server(RegistrationMode::Open, vec!["*".to_string()]).await;
    let client = reqwest::Client::new();

    for (method, path) in [
        (reqwest::Method::GET, "/api/gifs/search?q=cat"),
        (reqwest::Method::GET, "/api/gifs/featured"),
        (reqwest::Method::GET, "/api/gifs/trending"),
        (reqwest::Method::GET, "/api/gifs/suggest?q=cat"),
        (reqwest::Method::POST, "/api/gifs/register-share"),
        (reqwest::Method::GET, "/api/klipy/search?q=cat"),
        (reqwest::Method::GET, "/api/klipy/featured"),
        (reqwest::Method::GET, "/api/klipy/trending-gifs"),
        (reqwest::Method::GET, "/api/tenor/trending-gifs"),
        (
            reqwest::Method::POST,
            "/api/users/@me/favorite-gifs/resolve",
        ),
        (
            reqwest::Method::POST,
            "/api/v9/guilds/123456/transfer-ownership",
        ),
    ] {
        let res = client
            .request(method, format!("{base}{path}"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED, "path={path}");
        let body: Value = serde_json::from_slice(&res.bytes().await.unwrap()).unwrap();
        assert_eq!(body["code"], "MISSING_AUTHORIZATION");
    }

    // Verify GuildUpdate bucket limit (20 req / 10s, scoped per guild_id)
    for idx in 0..20 {
        let path = if idx % 2 == 0 {
            "/api/guilds/999888/transfer-ownership"
        } else {
            "/api/v9/guilds/999888"
        };
        let method = if idx % 2 == 0 {
            reqwest::Method::POST
        } else {
            reqwest::Method::PATCH
        };
        let res = client
            .request(method, format!("{base}{path}"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }

    let throttled = client
        .post(format!("{base}/api/guilds/999888/transfer-ownership"))
        .send()
        .await
        .unwrap();
    assert_eq!(throttled.status(), StatusCode::TOO_MANY_REQUESTS);
    let body: Value = serde_json::from_slice(&throttled.bytes().await.unwrap()).unwrap();
    assert_eq!(body["code"], "RATE_LIMITED");
    assert_eq!(body["global"], false);
}
