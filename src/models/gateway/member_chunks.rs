use std::collections::HashSet;

use serde_json::Value;

use crate::constants::gateway::{
    REQUEST_GUILD_MEMBERS_MAX_GUILDS, REQUEST_GUILD_MEMBERS_MAX_QUERY_LEN,
};
use crate::constants::limits::MAX_SNOWFLAKE_LENGTH;

const MAX_REQUEST_USER_IDS: usize = 100;
const MAX_QUERY_LIMIT: u32 = 100;
const MAX_NONCE_BYTES: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestGuildMembersCommand {
    pub guild_ids: Vec<String>,
    pub query: String,
    pub limit: u32,
    pub has_explicit_user_ids: bool,
    pub user_ids: Vec<String>,
    pub presences: bool,
    pub nonce: Option<String>,
}

impl RequestGuildMembersCommand {
    /// Parses a Gateway Opcode 8 (`Request Guild Members`) payload leniently per Fluxer rules.
    pub fn parse(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;

        let guild_ids = match obj.get("guild_ids").and_then(Value::as_array) {
            Some(items) if !items.is_empty() => {
                if items.len() > REQUEST_GUILD_MEMBERS_MAX_GUILDS {
                    return None;
                }
                let mut seen = HashSet::with_capacity(items.len());
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    let gid = parse_snowflake_value(item)?;
                    if seen.insert(gid.clone()) {
                        out.push(gid);
                    }
                }
                out
            }
            _ => {
                let gid = obj.get("guild_id").and_then(parse_snowflake_value)?;
                vec![gid]
            }
        };

        let (has_explicit_user_ids, user_ids) = match obj.get("user_ids").and_then(Value::as_array)
        {
            Some(items) => {
                if items.len() > MAX_REQUEST_USER_IDS {
                    return None;
                }
                let mut seen = HashSet::with_capacity(items.len());
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    if let Some(uid) = parse_snowflake_value(item)
                        && seen.insert(uid.clone())
                    {
                        out.push(uid);
                    }
                }
                (!items.is_empty(), out)
            }
            None => (false, Vec::new()),
        };

        let query: String = obj
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or("")
            .chars()
            .take(REQUEST_GUILD_MEMBERS_MAX_QUERY_LEN)
            .collect();

        let limit = match obj.get("limit").and_then(Value::as_i64) {
            Some(n) if n >= 0 => (n as u64).min(MAX_QUERY_LIMIT as u64) as u32,
            _ => 0,
        };

        let presences = obj
            .get("presences")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let nonce = if guild_ids.len() == 1 {
            obj.get("nonce")
                .and_then(Value::as_str)
                .filter(|s| s.len() <= MAX_NONCE_BYTES)
                .map(str::to_string)
        } else {
            None
        };

        Some(Self {
            guild_ids,
            query,
            limit,
            has_explicit_user_ids,
            user_ids,
            presences,
            nonce,
        })
    }

    pub fn is_full_list(&self) -> bool {
        self.query.is_empty() && self.limit == 0 && !self.has_explicit_user_ids
    }
}

fn parse_snowflake_value(val: &Value) -> Option<String> {
    match val {
        Value::String(s)
            if !s.is_empty()
                && s.len() <= MAX_SNOWFLAKE_LENGTH
                && s.bytes().all(|b| b.is_ascii_digit())
                && s.parse::<u64>().is_ok() =>
        {
            Some(s.clone())
        }
        Value::Number(n) => n.as_u64().map(|u| u.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn parses_single_and_multi_guild_requests() {
        let single = RequestGuildMembersCommand::parse(&json!({
            "guild_id": "1189375284394692608",
            "query": "ann",
            "limit": 250,
            "presences": true,
            "nonce": "abc"
        }))
        .unwrap();
        assert_eq!(single.guild_ids, vec!["1189375284394692608"]);
        assert_eq!(single.query, "ann");
        assert_eq!(single.limit, 100);
        assert!(single.presences);
        assert_eq!(single.nonce.as_deref(), Some("abc"));
        assert!(!single.is_full_list());

        let multi = RequestGuildMembersCommand::parse(&json!({
            "guild_id": "111",
            "guild_ids": ["222", 333, "222"],
            "nonce": "ignored-multi"
        }))
        .unwrap();
        assert_eq!(multi.guild_ids, vec!["222", "333"]);
        assert_eq!(multi.nonce, None);
        assert!(multi.is_full_list());
    }

    #[test]
    fn rejects_excessive_user_ids_and_drops_oversized_nonce() {
        let over_users: Vec<String> = (1..=101).map(|i| i.to_string()).collect();
        assert!(
            RequestGuildMembersCommand::parse(&json!({
                "guild_id": "111",
                "user_ids": over_users
            }))
            .is_none()
        );

        let long_nonce = "a".repeat(33);
        let parsed = RequestGuildMembersCommand::parse(&json!({
            "guild_id": "111",
            "user_ids": ["222", "bad"],
            "nonce": long_nonce
        }))
        .unwrap();
        assert!(parsed.has_explicit_user_ids);
        assert_eq!(parsed.user_ids, vec!["222"]);
        assert_eq!(parsed.nonce, None);
        assert!(!parsed.is_full_list());
    }
}
