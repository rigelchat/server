use std::env;

#[derive(Clone, Debug)]
pub struct AppConfig {
    pub host: String,
    pub port: u16,
    pub public_http_url: String,
    pub public_ws_url: String,
    pub cors_allowed_origins: Vec<String>,
    pub database_url: String,
    pub db_max_connections: u32,
    pub auth_secret: String,
}

impl AppConfig {
    pub fn from_env() -> Self {
        let cors_allowed_origins = optional_env("CORS_ALLOWED_ORIGINS")
            .map(|raw| {
                raw.split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();

        let auth_secret = require_env("AUTH_SECRET");
        assert!(
            auth_secret != "replace_with_a_secure_random_secret" && auth_secret.trim().len() >= 32,
            "AUTH_SECRET must be changed from the example placeholder and be at least 32 characters long"
        );

        Self {
            host: optional_env("HOST").unwrap_or_else(|| "127.0.0.1".to_string()),
            port: env_parse("PORT", 3000),
            public_http_url: require_env("PUBLIC_HTTP_URL")
                .trim_end_matches('/')
                .to_string(),
            public_ws_url: require_env("PUBLIC_WS_URL")
                .trim_end_matches('/')
                .to_string(),
            cors_allowed_origins,
            database_url: require_env("DATABASE_URL"),
            db_max_connections: env_parse("DB_MAX_CONNECTIONS", 16),
            auth_secret,
        }
    }
}

fn optional_env(key: &str) -> Option<String> {
    env::var(key).ok().filter(|v| !v.trim().is_empty())
}

fn require_env(key: &str) -> String {
    optional_env(key).unwrap_or_else(|| panic!("Environment variable '{key}' must be set"))
}

fn env_parse<T: std::str::FromStr>(key: &str, default: T) -> T {
    optional_env(key)
        .and_then(|v| v.parse::<T>().ok())
        .unwrap_or(default)
}
