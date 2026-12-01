pub mod events;
pub mod lazy_request;
pub mod member_chunks;
pub mod presence;
pub mod ready;

use serde::{Deserialize, Serialize};

use crate::constants::gateway::Opcode;

#[derive(Debug, Deserialize)]
pub struct GatewayQuery {
    pub compress: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct GatewayPayload<T = serde_json::Value> {
    pub op: Opcode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub d: Option<T>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub s: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub t: Option<String>,
}

impl<T> GatewayPayload<T> {
    pub fn new(op: Opcode, d: Option<T>) -> Self {
        Self {
            op,
            d,
            s: None,
            t: None,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct HelloPayload {
    pub heartbeat_interval: u32,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct IdentifyPresence {
    pub status: Option<String>,
    pub afk: Option<bool>,
    pub mobile: Option<bool>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct IdentifyPayload {
    pub token: String,
    pub properties: serde_json::Value,
    pub presence: Option<IdentifyPresence>,
    #[serde(default)]
    pub ignored_events: Option<Vec<String>>,
    pub flags: Option<u32>,
    #[serde(default)]
    pub initial_guild_id: Option<serde_json::Value>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opcode_and_payload_serde_roundtrip() {
        assert_eq!(Opcode::try_from(10).unwrap(), Opcode::Hello);
        assert_eq!(Opcode::try_from(14).unwrap(), Opcode::LazyRequest);
        assert!(Opcode::try_from(255).is_err());

        let hb = serde_json::to_string(&GatewayPayload::<serde_json::Value>::new(
            Opcode::HeartbeatAck,
            None,
        ))
        .unwrap();
        assert_eq!(hb, r#"{"op":11}"#);
    }

    #[test]
    fn identify_payload_parses_ignored_events_and_initial_guild_id() {
        let json = r#"{
            "token": "tok",
            "properties": {"os":"Linux"},
            "ignored_events": ["TYPING_START"],
            "flags": 4,
            "initial_guild_id": "1189375284394692608"
        }"#;
        let payload: IdentifyPayload = serde_json::from_str(json).unwrap();
        assert_eq!(
            payload.ignored_events.as_deref(),
            Some(&["TYPING_START".to_string()][..])
        );
        assert_eq!(
            payload.initial_guild_id.as_ref().and_then(|v| v.as_str()),
            Some("1189375284394692608")
        );

        let bad_ignored = r#"{
            "token": "tok",
            "properties": {"os":"Linux"},
            "ignored_events": [123]
        }"#;
        assert!(serde_json::from_str::<IdentifyPayload>(bad_ignored).is_err());
    }
}
