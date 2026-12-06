use std::time::Duration;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

use crate::AppState;
use crate::config::AppConfig;
use crate::constants::flags::PermissionFlags;
use crate::constants::gateway::{close_codes, events};
use crate::models::gateway::events::{
    GuildBanEvent, GuildDeleteEvent, GuildMemberRemoveEvent, GuildMemberRemoveUser,
    GuildMemberUpdateEvent, GuildRoleBulkEvent,
};
use crate::models::guild::{Guild, GuildRow};
use crate::models::user::PartialUser;
use crate::services::permission_service;

type HmacSha256 = Hmac<Sha256>;

pub const INTERNAL_ADMIN_SYNC_PATH: &str = "/_internal/admin/sync";
pub const INTERNAL_ADMIN_HEADER: &str = "x-rigel-admin-token";
const ADMIN_TOKEN_DOMAIN: &[u8] = b"rigel-internal-admin-v1";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum AdminSyncEvent {
    CloseUserSessions {
        user_id: String,
    },
    CloseAuthSession {
        user_id: String,
        session_id: String,
    },
    RefreshUser {
        user_id: String,
    },
    GuildUpdated {
        guild_id: String,
    },
    GuildDeleted {
        guild_id: String,
    },
    GuildMemberRemoved {
        guild_id: String,
        user_id: String,
    },
    ChannelDeleted {
        guild_id: String,
        channel_id: String,
    },
    GuildMemberAdded {
        guild_id: String,
        user_id: String,
    },
    GuildMemberUpdated {
        guild_id: String,
        user_id: String,
    },
    GuildRolesUpdated {
        guild_id: String,
    },
    GuildBanUpdated {
        guild_id: String,
        user_id: String,
        banned: bool,
    },
    RefreshStorageStats,
}

#[derive(Serialize)]
struct MinimalChannelDeleteEvent<'a> {
    id: &'a str,
    guild_id: &'a str,
}

pub fn admin_sync_token(secret: &str) -> Result<String, &'static str> {
    let mut mac =
        HmacSha256::new_from_slice(secret.as_bytes()).map_err(|_| "Invalid HMAC secret")?;
    mac.update(ADMIN_TOKEN_DOMAIN);
    Ok(URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes()))
}

pub fn verify_admin_sync_token(secret: &str, candidate: &str) -> bool {
    let Ok(mut mac) = HmacSha256::new_from_slice(secret.as_bytes()) else {
        return false;
    };
    mac.update(ADMIN_TOKEN_DOMAIN);
    let Ok(raw) = URL_SAFE_NO_PAD.decode(candidate.trim()) else {
        return false;
    };
    mac.verify_slice(&raw).is_ok()
}

pub fn local_admin_sync_url(config: &AppConfig) -> String {
    let trimmed = config.host.trim();
    let host = match trimmed {
        "" | "0.0.0.0" => "127.0.0.1".to_string(),
        "::" | "[::]" | "::1" | "[::1]" => "[::1]".to_string(),
        other if other.contains(':') && !other.starts_with('[') => format!("[{other}]"),
        other => other.to_string(),
    };
    format!("http://{host}:{}{INTERNAL_ADMIN_SYNC_PATH}", config.port)
}

#[derive(Clone)]
pub struct AdminSyncClient {
    client: reqwest::Client,
    url: String,
    token: String,
}

impl AdminSyncClient {
    pub fn new(config: &AppConfig) -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_millis(500))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            client,
            url: local_admin_sync_url(config),
            token: admin_sync_token(&config.auth_secret).unwrap_or_default(),
        }
    }

    pub fn notify(&self, event: AdminSyncEvent) {
        let client = self.client.clone();
        let url = self.url.clone();
        let token = self.token.clone();
        tokio::spawn(async move {
            let Ok(body) = serde_json::to_vec(&event) else {
                return;
            };
            let _ = client
                .post(&url)
                .header(INTERNAL_ADMIN_HEADER, &token)
                .header("content-type", "application/json")
                .body(body)
                .send()
                .await;
        });
    }
}

pub async fn apply_event(state: &AppState, event: AdminSyncEvent) {
    match event {
        AdminSyncEvent::CloseUserSessions { user_id } => {
            state.caches.sessions.invalidate_user(&user_id);
            for session in state.hub.sessions_for_user(&user_id) {
                session.close(close_codes::AUTHENTICATION_FAILED);
            }
        }
        AdminSyncEvent::CloseAuthSession {
            user_id,
            session_id,
        } => {
            state.caches.sessions.invalidate_session(&session_id);
            state.hub.close_auth_session(&user_id, &session_id);
        }
        AdminSyncEvent::RefreshUser { user_id } => {
            if let Ok(current) = crate::services::user::get_current_user(state, &user_id).await {
                state.hub.update_partial_user(&PartialUser::from(&current));
                state
                    .dispatch_user(events::USER_UPDATE, &current, &user_id)
                    .await;
                let guild_ids: Vec<String> =
                    sqlx::query_scalar("SELECT guild_id FROM guild_members WHERE user_id = ?")
                        .bind(&user_id)
                        .fetch_all(&state.db)
                        .await
                        .unwrap_or_default();
                for gid in guild_ids {
                    crate::gateway::handlers::lazy_request::refresh_guild_member_lists(state, &gid)
                        .await;
                }
            }
        }
        AdminSyncEvent::GuildUpdated { guild_id } => {
            if let Ok(Some(row)) =
                sqlx::query_as::<_, GuildRow>("SELECT * FROM guilds WHERE id = ?")
                    .bind(&guild_id)
                    .fetch_optional(&state.db)
                    .await
            {
                let settings = state.settings();
                let updated = Guild::from_row_with_settings(&settings, row);
                state
                    .dispatch_guild(events::GUILD_UPDATE, &updated, &guild_id)
                    .await;
                crate::gateway::handlers::lazy_request::refresh_guild_member_lists(
                    state, &guild_id,
                )
                .await;
            }
        }
        AdminSyncEvent::GuildDeleted { guild_id } => {
            state
                .dispatch_guild(
                    events::GUILD_DELETE,
                    &GuildDeleteEvent { id: &guild_id },
                    &guild_id,
                )
                .await;
            state.remove_guild(&guild_id).await;
        }
        AdminSyncEvent::GuildMemberRemoved { guild_id, user_id } => {
            state.remove_user_guild(&user_id, &guild_id).await;
            crate::gateway::handlers::lazy_request::refresh_guild_member_lists(state, &guild_id)
                .await;
            state
                .dispatch_user(
                    events::GUILD_DELETE,
                    &GuildDeleteEvent { id: &guild_id },
                    &user_id,
                )
                .await;
            state
                .dispatch_guild(
                    events::GUILD_MEMBER_REMOVE,
                    &GuildMemberRemoveEvent {
                        guild_id: &guild_id,
                        user: GuildMemberRemoveUser { id: &user_id },
                    },
                    &guild_id,
                )
                .await;
        }
        AdminSyncEvent::ChannelDeleted {
            guild_id,
            channel_id,
        } => {
            for (session, sub_cid, _) in state.hub.guild_member_list_subscribers(&guild_id) {
                if sub_cid == channel_id {
                    session.remove_member_list_subscription(&guild_id);
                }
            }
            permission_service::dispatch_guild_with_permission(
                state,
                &guild_id,
                PermissionFlags::VIEW_CHANNEL,
                false,
                events::CHANNEL_DELETE,
                &MinimalChannelDeleteEvent {
                    id: &channel_id,
                    guild_id: &guild_id,
                },
            )
            .await;
        }
        AdminSyncEvent::GuildMemberAdded { guild_id, user_id } => {
            let _ =
                crate::services::member_service::on_member_joined(state, &user_id, &guild_id).await;
        }
        AdminSyncEvent::GuildMemberUpdated { guild_id, user_id } => {
            if let Ok(member) = crate::services::member_service::fetch_member_response_with_roles(
                state, &guild_id, &user_id, None,
            )
            .await
            {
                state
                    .dispatch_guild(
                        events::GUILD_MEMBER_UPDATE,
                        &GuildMemberUpdateEvent {
                            guild_id: guild_id.clone(),
                            member,
                        },
                        &guild_id,
                    )
                    .await;
                crate::gateway::handlers::lazy_request::refresh_guild_member_lists(
                    state, &guild_id,
                )
                .await;
            }
        }
        AdminSyncEvent::GuildRolesUpdated { guild_id } => {
            if let Ok(roles) = crate::services::role::fetch_guild_roles(state, &guild_id).await {
                state
                    .dispatch_guild(
                        events::GUILD_ROLE_UPDATE_BULK,
                        &GuildRoleBulkEvent {
                            guild_id: &guild_id,
                            roles: &roles,
                        },
                        &guild_id,
                    )
                    .await;
                crate::gateway::handlers::lazy_request::refresh_guild_member_lists(
                    state, &guild_id,
                )
                .await;
            }
        }
        AdminSyncEvent::GuildBanUpdated {
            guild_id,
            user_id,
            banned,
        } => {
            let event_name = if banned {
                events::GUILD_BAN_ADD
            } else {
                events::GUILD_BAN_REMOVE
            };
            permission_service::dispatch_guild_with_permission(
                state,
                &guild_id,
                PermissionFlags::BAN_MEMBERS,
                false,
                event_name,
                &GuildBanEvent {
                    guild_id: &guild_id,
                    user: GuildMemberRemoveUser { id: &user_id },
                },
            )
            .await;
        }
        AdminSyncEvent::RefreshStorageStats => {
            state
                .storage
                .trigger_refresh(state.config.media_dir.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admin_sync_token_is_domain_separated_and_verifies() {
        let secret = "super_secret_key_for_testing_32chars";
        let tok = admin_sync_token(secret).unwrap();
        let metrics_tok = crate::metrics::metrics_auth_token(secret).unwrap();
        assert_ne!(tok, metrics_tok);
        assert!(verify_admin_sync_token(secret, &tok));
        assert!(!verify_admin_sync_token(secret, &metrics_tok));
        assert!(!verify_admin_sync_token(
            "different_secret_key_32_characters",
            &tok
        ));
    }
}
