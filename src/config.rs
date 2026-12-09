use std::env;
use std::fmt;
use std::net::IpAddr;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrustedProxyNet {
    V4 { network: u32, mask: u32 },
    V6 { network: u128, mask: u128 },
}

impl TrustedProxyNet {
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Some((ip_part, prefix_part)) = trimmed.split_once('/') {
            let ip: IpAddr = ip_part.trim().parse().ok()?;
            let prefix: u32 = prefix_part.trim().parse().ok()?;
            match ip {
                IpAddr::V4(v4) if prefix <= 32 => {
                    let mask = if prefix == 0 {
                        0
                    } else {
                        !0u32 << (32 - prefix)
                    };
                    Some(Self::V4 {
                        network: u32::from(v4) & mask,
                        mask,
                    })
                }
                IpAddr::V6(v6) if prefix <= 128 => {
                    let mask = if prefix == 0 {
                        0
                    } else {
                        !0u128 << (128 - prefix)
                    };
                    Some(Self::V6 {
                        network: u128::from(v6) & mask,
                        mask,
                    })
                }
                _ => None,
            }
        } else {
            let ip: IpAddr = trimmed.parse().ok()?;
            Some(match ip {
                IpAddr::V4(v4) => Self::V4 {
                    network: u32::from(v4),
                    mask: !0u32,
                },
                IpAddr::V6(v6) => Self::V6 {
                    network: u128::from(v6),
                    mask: !0u128,
                },
            })
        }
    }

    pub fn contains(self, ip: IpAddr) -> bool {
        match (self, ip) {
            (Self::V4 { network, mask }, IpAddr::V4(v4)) => (u32::from(v4) & mask) == network,
            (Self::V6 { network, mask }, IpAddr::V6(v6)) => (u128::from(v6) & mask) == network,
            (Self::V4 { network, mask }, IpAddr::V6(v6)) => v6
                .to_ipv4_mapped()
                .is_some_and(|v4| (u32::from(v4) & mask) == network),
            (Self::V6 { network, mask }, IpAddr::V4(v4)) => {
                (u128::from(v4.to_ipv6_mapped()) & mask) == network
            }
        }
    }
}

#[derive(Clone)]
pub struct AppConfig {
    pub host: String,
    pub port: u16,
    pub public_http_url: String,
    pub public_ws_url: String,
    pub cors_allowed_origins: Vec<String>,
    pub trusted_proxies: Vec<TrustedProxyNet>,
    pub database_url: String,
    pub db_max_connections: u32,
    pub media_dir: String,
    pub auth_secret: String,
    pub klipy_api_key: Option<String>,
}

impl fmt::Debug for AppConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppConfig")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("public_http_url", &self.public_http_url)
            .field("public_ws_url", &self.public_ws_url)
            .field("cors_allowed_origins", &self.cors_allowed_origins)
            .field("trusted_proxies", &self.trusted_proxies)
            .field("database_url", &"[REDACTED]")
            .field("db_max_connections", &self.db_max_connections)
            .field("media_dir", &self.media_dir)
            .field("auth_secret", &"[REDACTED]")
            .field(
                "klipy_api_key",
                &self.klipy_api_key.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

impl AppConfig {
    pub fn is_trusted_proxy(&self, ip: IpAddr) -> bool {
        self.trusted_proxies.iter().any(|net| net.contains(ip))
    }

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

        let trusted_proxies = optional_env("TRUSTED_PROXIES")
            .map(|raw| {
                raw.split(',')
                    .filter_map(|entry| {
                        let trimmed = entry.trim();
                        if trimmed.is_empty() {
                            return None;
                        }
                        let parsed = TrustedProxyNet::parse(trimmed);
                        if parsed.is_none() {
                            tracing::warn!(entry = %trimmed, "Ignoring invalid TRUSTED_PROXIES entry");
                        }
                        parsed
                    })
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
            trusted_proxies,
            database_url: require_env("DATABASE_URL"),
            db_max_connections: env_parse("DB_MAX_CONNECTIONS", 32),
            media_dir: optional_env("MEDIA_DIR")
                .map(|raw| raw.trim().to_string())
                .unwrap_or_else(|| "static/media".to_string()),
            auth_secret,
            klipy_api_key: optional_env("KLIPY_API_KEY")
                .map(|raw| raw.trim().to_string())
                .filter(|raw| !raw.is_empty()),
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    #[test]
    fn trusted_proxy_net_parses_single_ips_and_cidrs() {
        let lo4 = TrustedProxyNet::parse("127.0.0.1").unwrap();
        assert!(lo4.contains(IpAddr::V4(Ipv4Addr::LOCALHOST)));
        assert!(!lo4.contains(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2))));

        let docker = TrustedProxyNet::parse("172.16.0.0/12").unwrap();
        assert!(docker.contains(IpAddr::V4(Ipv4Addr::new(172, 18, 0, 5))));
        assert!(!docker.contains(IpAddr::V4(Ipv4Addr::new(172, 32, 0, 1))));

        let lo6 = TrustedProxyNet::parse("::1/128").unwrap();
        assert!(lo6.contains(IpAddr::V6(Ipv6Addr::LOCALHOST)));
        assert!(TrustedProxyNet::parse("127.0.0.1/33").is_none());
        assert!(TrustedProxyNet::parse("not-an-ip").is_none());
    }

    #[test]
    fn app_config_debug_redacts_secrets() {
        let cfg = AppConfig {
            host: "127.0.0.1".to_string(),
            port: 3000,
            public_http_url: "http://localhost:3000".to_string(),
            public_ws_url: "ws://localhost:3000".to_string(),
            cors_allowed_origins: vec![],
            trusted_proxies: vec![],
            database_url: "mysql://user:supersecret@localhost/rigel".to_string(),
            db_max_connections: 32,
            media_dir: "static/media".to_string(),
            auth_secret: "my_top_secret_key_that_must_not_leak_in_debug".to_string(),
            klipy_api_key: Some("klipy_secret_token_should_not_leak".to_string()),
        };
        let dbg = format!("{cfg:?}");
        assert!(!dbg.contains("supersecret"));
        assert!(!dbg.contains("my_top_secret_key"));
        assert!(!dbg.contains("klipy_secret_token"));
        assert!(dbg.contains("[REDACTED]"));
    }
}
