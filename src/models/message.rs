use serde::{Deserialize, Serialize};
use sqlx::FromRow;

use crate::constants::flags::MessageFlags;
use crate::constants::message::MessageType;
use crate::models::attachment::MessageAttachment;
use crate::models::serde_helpers::{serialize_millis_iso, serialize_millis_iso_opt};
use crate::models::sticker::GuildSticker;
use crate::models::thread::ThreadResponse;
use crate::models::user::PartialUser;
use crate::settings::RuntimeSettings;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "u8")]
pub enum MessageReferenceType {
    Default = 0,
    Forward = 1,
}

impl From<MessageReferenceType> for u8 {
    fn from(value: MessageReferenceType) -> Self {
        value as u8
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageReference {
    pub channel_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guild_id: Option<String>,
    #[serde(rename = "type")]
    pub kind: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbedFooter {
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proxy_icon_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbedAuthor {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proxy_icon_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbedProvider {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbedField {
    pub name: String,
    pub value: String,
    #[serde(default)]
    pub inline: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbedMedia {
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proxy_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flags: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MessageEmbed {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<EmbedAuthor>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<EmbedMedia>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumbnail: Option<EmbedMedia>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub footer: Option<EmbedFooter>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub fields: Vec<EmbedField>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<EmbedProvider>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video: Option<EmbedMedia>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio: Option<EmbedMedia>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nsfw: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flags: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub children: Option<Vec<MessageEmbed>>,
}

#[derive(Debug, Clone, FromRow)]
pub struct MessageRow {
    pub id: String,
    pub channel_id: String,
    pub content: Option<String>,
    pub embeds_json: Option<String>,
    pub timestamp: u64,
    pub edited_timestamp: Option<u64>,
    pub kind: u32,
    pub flags: u32,
    pub mention_everyone: bool,
    pub referenced_message_id: Option<String>,
    pub referenced_channel_id: Option<String>,
    pub referenced_guild_id: Option<String>,
    pub reference_type: Option<u8>,
    pub author_id: String,
    pub username: String,
    pub discriminator: String,
    pub global_name: Option<String>,
    pub avatar: Option<String>,
    pub avatar_color: Option<u32>,
    pub bot: bool,
    pub author_deleted: bool,
    pub public_flags: u32,
    pub premium_flags: u32,
}

impl MessageRow {
    pub const SELECT_FROM: &'static str = r#"
        SELECT
            m.id, m.channel_id, m.content, m.embeds_json, m.timestamp, m.edited_timestamp,
            m.type AS kind, m.flags, m.mention_everyone,
            m.referenced_message_id, m.referenced_channel_id,
            m.referenced_guild_id, m.reference_type,
            u.id AS author_id, u.username, u.discriminator, u.global_name, u.avatar, u.avatar_color,
            u.bot, u.deleted AS author_deleted, u.public_flags, u.premium_flags
        FROM messages m
        INNER JOIN users u ON u.id = m.author_id
    "#;
}

#[derive(Debug, Clone, Serialize)]
pub struct Message {
    pub id: String,
    pub channel_id: String,
    pub author: PartialUser,
    #[serde(rename = "type")]
    pub kind: u32,
    pub flags: u32,
    pub content: String,
    #[serde(serialize_with = "serialize_millis_iso")]
    pub timestamp: u64,
    #[serde(serialize_with = "serialize_millis_iso_opt")]
    pub edited_timestamp: Option<u64>,
    pub pinned: bool,
    pub mention_everyone: bool,
    pub tts: bool,
    pub mentions: Vec<PartialUser>,
    pub mention_roles: Vec<String>,
    pub embeds: Vec<MessageEmbed>,
    pub attachments: Vec<MessageAttachment>,
    pub stickers: Vec<GuildSticker>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_reference: Option<MessageReference>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nonce: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub referenced_message: Option<Option<Box<Message>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread: Option<Box<ThreadResponse>>,
}

impl MessageRow {
    pub fn into_message_with_settings(self, settings: &RuntimeSettings) -> Message {
        let message_reference = self
            .referenced_channel_id
            .map(|channel_id| MessageReference {
                channel_id,
                message_id: self.referenced_message_id,
                guild_id: self.referenced_guild_id,
                kind: self
                    .reference_type
                    .unwrap_or(MessageReferenceType::Default as u8),
            });
        let referenced_message = if self.kind == MessageType::Reply as u32 {
            Some(None)
        } else {
            None
        };

        let author = if self.author_deleted {
            PartialUser::deleted(self.author_id)
        } else {
            PartialUser {
                id: self.author_id,
                username: self.username,
                discriminator: self.discriminator,
                global_name: self.global_name,
                avatar: self.avatar,
                avatar_color: self.avatar_color,
                bot: self.bot,
                flags: self.public_flags,
            }
            .with_visible_avatar(settings, self.premium_flags)
        };

        let embeds = if (self.flags & MessageFlags::SUPPRESS_EMBEDS.bits()) != 0 {
            Vec::new()
        } else {
            self.embeds_json
                .as_deref()
                .and_then(|raw| serde_json::from_str::<Vec<MessageEmbed>>(raw).ok())
                .unwrap_or_default()
        };

        Message {
            id: self.id,
            channel_id: self.channel_id,
            author,
            kind: self.kind,
            flags: self.flags,
            content: self.content.unwrap_or_default(),
            timestamp: self.timestamp,
            edited_timestamp: self.edited_timestamp,
            pinned: false,
            mention_everyone: self.mention_everyone,
            tts: false,
            mentions: vec![],
            mention_roles: vec![],
            embeds,
            attachments: vec![],
            stickers: vec![],
            message_reference,
            nonce: None,
            referenced_message,
            thread: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_row(kind: u32, ref_id: Option<&str>) -> MessageRow {
        MessageRow {
            id: "100".to_string(),
            channel_id: "200".to_string(),
            content: Some("hello".to_string()),
            embeds_json: None,
            timestamp: 1_700_000_000_000,
            edited_timestamp: None,
            kind,
            flags: 0,
            mention_everyone: false,
            referenced_message_id: ref_id.map(str::to_string),
            referenced_channel_id: ref_id.map(|_| "200".to_string()),
            referenced_guild_id: ref_id.map(|_| "1".to_string()),
            reference_type: ref_id.map(|_| 0),
            author_id: "300".to_string(),
            username: "alice".to_string(),
            discriminator: "0000".to_string(),
            global_name: None,
            avatar: None,
            avatar_color: None,
            bot: false,
            author_deleted: false,
            public_flags: 0,
            premium_flags: 0,
        }
    }

    #[test]
    fn message_serializes_discord_compatible_fields_and_reply_states() {
        let settings = RuntimeSettings::default();
        let normal =
            serde_json::to_value(sample_row(0, None).into_message_with_settings(&settings))
                .unwrap();
        assert_eq!(normal["type"], 0);
        assert_eq!(normal["content"], "hello");
        assert_eq!(normal["author"]["id"], "300");
        assert!(normal.get("nonce").is_none());
        assert!(normal.get("message_reference").is_none());
        assert!(normal.get("referenced_message").is_none());
        assert!(normal["author"].get("bot").is_none());

        let deleted_target_reply =
            serde_json::to_value(sample_row(19, Some("99")).into_message_with_settings(&settings))
                .unwrap();
        assert_eq!(deleted_target_reply["type"], 19);
        assert_eq!(
            deleted_target_reply["message_reference"]["message_id"],
            "99"
        );
        assert_eq!(deleted_target_reply["message_reference"]["type"], 0);
        assert_eq!(
            deleted_target_reply.get("referenced_message"),
            Some(&serde_json::Value::Null)
        );

        let mut hydrated_reply = sample_row(19, Some("99")).into_message_with_settings(&settings);
        hydrated_reply.referenced_message = Some(Some(Box::new(
            sample_row(0, None).into_message_with_settings(&settings),
        )));
        let hydrated_val = serde_json::to_value(hydrated_reply).unwrap();
        assert_eq!(hydrated_val["referenced_message"]["id"], "100");
    }

    #[test]
    fn message_row_deserializes_embeds_and_respects_suppress_embeds_flag() {
        let settings = RuntimeSettings::default();
        let embed_json = serde_json::json!([{
            "type": "gifv",
            "url": "https://klipy.com/gifs/happy-cat",
            "provider": { "name": "KLIPY", "url": "https://klipy.com" },
            "thumbnail": { "url": "https://cdn.klipy.com/a.webp", "width": 320, "height": 180 },
            "video": { "url": "https://cdn.klipy.com/a.webm", "width": 320, "height": 180 }
        }])
        .to_string();

        let mut row = sample_row(0, None);
        row.embeds_json = Some(embed_json);

        let visible = row.clone().into_message_with_settings(&settings);
        assert_eq!(visible.embeds.len(), 1);
        assert_eq!(visible.embeds[0].kind, "gifv");
        assert_eq!(
            visible.embeds[0].video.as_ref().unwrap().url,
            "https://cdn.klipy.com/a.webm"
        );

        let mut suppressed_row = row;
        suppressed_row.flags = MessageFlags::SUPPRESS_EMBEDS.bits();
        let suppressed = suppressed_row.into_message_with_settings(&settings);
        assert!(suppressed.embeds.is_empty());
    }
}
