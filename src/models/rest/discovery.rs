use serde::{Deserialize, Serialize};

use crate::constants::guild::{DiscoveryApplicationStatus, DiscoveryCategory, VerificationLevel};
use crate::models::serde_helpers::{
    deserialize_double_option, serialize_millis_iso, serialize_millis_iso_opt,
};

#[derive(Debug, Default, Deserialize)]
pub struct DiscoverySearchQuery {
    pub query: Option<String>,
    pub category: Option<u8>,
    pub language: Option<String>,
    pub tag: Option<String>,
    pub sort_by: Option<String>,
    pub limit: Option<u64>,
    pub offset: Option<u64>,
}

#[derive(Debug, Serialize)]
pub struct GuildDiscoveryResponse {
    pub guilds: Vec<DiscoverableGuild>,
    pub total: u64,
    pub category_counts: Vec<CategoryCount>,
}

#[derive(Debug, Serialize)]
pub struct DiscoverableGuild {
    pub id: String,
    pub name: String,
    pub icon: Option<String>,
    pub banner: Option<String>,
    pub description: Option<String>,
    pub category_type: DiscoveryCategory,
    pub primary_language: Option<String>,
    pub custom_tags: Vec<String>,
    pub member_count: u64,
    pub online_count: u64,
    pub features: Vec<String>,
    pub badge_ids: Vec<String>,
    pub verification_level: VerificationLevel,
}

#[derive(Debug, Serialize)]
pub struct CategoryCount {
    pub category_type: DiscoveryCategory,
    pub count: u64,
}

#[derive(Debug, Serialize)]
pub struct DiscoveryCategoryResponse {
    pub id: u8,
    pub name: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiscoveryApplicationResponse {
    pub guild_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guild_nsfw_level: Option<u8>,
    pub status: DiscoveryApplicationStatus,
    pub description: String,
    pub category_type: DiscoveryCategory,
    pub primary_language: Option<String>,
    pub custom_tags: Vec<String>,
    #[serde(serialize_with = "serialize_millis_iso")]
    pub applied_at: u64,
    #[serde(serialize_with = "serialize_millis_iso_opt")]
    pub reviewed_at: Option<u64>,
    pub review_reason: Option<String>,
    #[serde(serialize_with = "serialize_millis_iso_opt")]
    pub removed_at: Option<u64>,
    pub removal_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiscoveryStatusResponse {
    pub application: Option<DiscoveryApplicationResponse>,
    pub eligible: bool,
    pub min_member_count: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiscoveryPreviewGuild {
    pub id: String,
    pub name: String,
    pub icon: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiscoveryPreviewChannel {
    pub id: String,
    pub name: Option<String>,
    #[serde(rename = "type")]
    pub kind: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiscoveryChannelPreviewResponse {
    pub guild: DiscoveryPreviewGuild,
    pub channel: DiscoveryPreviewChannel,
}

#[derive(Debug, Deserialize)]
pub struct ApplyDiscoveryRequest {
    pub description: String,
    pub category_type: u8,
    pub primary_language: Option<String>,
    pub custom_tags: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
pub struct EditDiscoveryApplicationRequest {
    pub description: Option<String>,
    pub category_type: Option<u8>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub primary_language: Option<Option<String>>,
    pub custom_tags: Option<Vec<String>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_discovery_application_and_status_per_fluxer_spec() {
        let app = DiscoveryApplicationResponse {
            guild_id: "1489002177550843904".into(),
            guild_nsfw_level: None,
            status: DiscoveryApplicationStatus::Approved,
            description: "A place to talk about the example project.".into(),
            category_type: DiscoveryCategory::ScienceAndTechnology,
            primary_language: Some("en-US".into()),
            custom_tags: vec!["open source".into(), "rust".into()],
            applied_at: 1_700_000_000_000,
            reviewed_at: Some(1_700_000_000_000),
            review_reason: None,
            removed_at: None,
            removal_reason: None,
        };

        let val = serde_json::to_value(&app).unwrap();
        assert_eq!(val["guild_id"], "1489002177550843904");
        assert!(val.get("guild_nsfw_level").is_none());
        assert_eq!(val["status"], "approved");
        assert_eq!(val["category_type"], 4);
        assert_eq!(val["primary_language"], "en-US");
        assert_eq!(val["applied_at"], "2023-11-14T22:13:20.000Z");
        assert_eq!(val["reviewed_at"], "2023-11-14T22:13:20.000Z");
        assert!(val["review_reason"].is_null());
        assert!(val["removed_at"].is_null());
        assert!(val["removal_reason"].is_null());

        let status = serde_json::to_value(DiscoveryStatusResponse {
            application: Some(app),
            eligible: true,
            min_member_count: 1,
        })
        .unwrap();
        assert_eq!(status["eligible"], true);
        assert_eq!(status["min_member_count"], 1);
        assert_eq!(status["application"]["status"], "approved");
    }

    #[test]
    fn edit_request_distinguishes_omitted_and_null_primary_language() {
        let omitted: EditDiscoveryApplicationRequest = serde_json::from_str("{}").unwrap();
        assert_eq!(omitted.primary_language, None);

        let cleared: EditDiscoveryApplicationRequest =
            serde_json::from_str(r#"{"primary_language":null}"#).unwrap();
        assert_eq!(cleared.primary_language, Some(None));

        let set: EditDiscoveryApplicationRequest =
            serde_json::from_str(r#"{"primary_language":"fr"}"#).unwrap();
        assert_eq!(set.primary_language, Some(Some("fr".to_string())));
    }
}
