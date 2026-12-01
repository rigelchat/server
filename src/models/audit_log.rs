use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::FromRow;

use crate::models::serde_helpers::deserialize_present_value;
use crate::models::thread::ThreadResponse;
use crate::models::user::PartialUser;

#[derive(Debug, Clone, FromRow)]
pub struct GuildAuditLogRow {
    pub id: String,
    pub guild_id: String,
    pub user_id: String,
    pub target_id: Option<String>,
    pub action_type: u32,
    pub reason: Option<String>,
    pub options_json: Option<String>,
    pub changes_json: Option<String>,
    pub created_at: u64,
}

impl GuildAuditLogRow {
    pub const SELECT_COLS: &'static str = "id, guild_id, user_id, target_id, action_type, reason, options_json, changes_json, created_at";
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AuditLogChange {
    pub key: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_present_value"
    )]
    pub old_value: Option<Value>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_present_value"
    )]
    pub new_value: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct AuditLogOptions {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delete_member_days: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delete_message_seconds: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub integration_type: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inviter_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_age: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_uses: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub members_removed: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temporary: Option<bool>,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub kind: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uses: Option<u32>,
    /// Internal marker for actions targeting or scoped inside thread/forum channels.
    /// Persisted in DB `options_json` and stripped by `into_public()` before external serialization.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_scoped: Option<bool>,
}

impl AuditLogOptions {
    pub fn is_empty_public(&self) -> bool {
        self.channel_id.is_none()
            && self.count.is_none()
            && self.delete_member_days.is_none()
            && self.delete_message_seconds.is_none()
            && self.id.is_none()
            && self.integration_type.is_none()
            && self.inviter_id.is_none()
            && self.max_age.is_none()
            && self.max_uses.is_none()
            && self.members_removed.is_none()
            && self.message_id.is_none()
            && self.role_name.is_none()
            && self.temporary.is_none()
            && self.kind.is_none()
            && self.uses.is_none()
    }

    pub fn into_public(self) -> Option<Self> {
        (!self.is_empty_public()).then_some(Self {
            thread_scoped: None,
            ..self
        })
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct AuditLogEntry {
    pub id: String,
    pub action_type: u32,
    pub user_id: String,
    pub target_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub options: Option<AuditLogOptions>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changes: Option<Vec<AuditLogChange>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AuditLogWebhook {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: u32,
    pub guild_id: Option<String>,
    pub channel_id: Option<String>,
    pub name: String,
    pub avatar_hash: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GuildAuditLogResponse {
    pub audit_log_entries: Vec<AuditLogEntry>,
    pub users: Vec<PartialUser>,
    pub webhooks: Vec<AuditLogWebhook>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub threads: Option<Vec<ThreadResponse>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn change_value_distinguishes_omitted_and_explicit_null_roundtrip() {
        let changes = vec![
            AuditLogChange {
                key: "name".to_string(),
                old_value: None,
                new_value: Some(Value::String("Mods".to_string())),
            },
            AuditLogChange {
                key: "icon_hash".to_string(),
                old_value: Some(Value::Null),
                new_value: Some(Value::String("abc".to_string())),
            },
        ];

        let encoded = serde_json::to_string(&changes).unwrap();
        assert!(!encoded.contains(r#""old_value":null,"new_value":"Mods""#));
        assert!(encoded.contains(r#""old_value":null,"new_value":"abc""#));

        let decoded: Vec<AuditLogChange> = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, changes);
    }

    #[test]
    fn thread_scoped_marker_is_persisted_without_leaking_in_public_options() {
        let opts = AuditLogOptions {
            thread_scoped: Some(true),
            channel_id: Some("123".to_string()),
            ..Default::default()
        };
        let stored_only = AuditLogOptions {
            thread_scoped: Some(true),
            ..Default::default()
        };
        assert!(stored_only.clone().into_public().is_none());

        let raw_stored = serde_json::to_string(&opts).unwrap();
        let reloaded: AuditLogOptions = serde_json::from_str(&raw_stored).unwrap();
        assert_eq!(reloaded.thread_scoped, Some(true));

        let pub_opts = reloaded.into_public().unwrap();
        let val = serde_json::to_value(&pub_opts).unwrap();
        assert_eq!(val["channel_id"], "123");
        assert!(val.get("thread_scoped").is_none());
    }
}
