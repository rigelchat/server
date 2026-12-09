use std::collections::HashSet;
use std::time::Duration;

use futures_util::stream::{self, StreamExt};
use url::Url;

use crate::AppState;
use crate::constants::channel::ChannelType;
use crate::constants::flags::{EmbedMediaFlags, MessageFlags};
use crate::constants::gateway::events;
use crate::constants::limits::MAX_EMBEDS_PER_MESSAGE;
use crate::models::gateway::events::GatewayMessageEvent;
use crate::models::message::{EmbedMedia, MessageEmbed, MessageRow};
use crate::services::{
    external_media_service, gif_service, member_service, message_service, permission_service,
};

const DEFERRED_EMBED_TIMEOUT: Duration = Duration::from_secs(15);
const DEFERRED_EMBED_CONCURRENCY: usize = 3;

fn strip_code_and_spoilers(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        // Skip fenced code blocks ```...```
        if bytes[i..].starts_with(b"```") {
            if let Some(end_rel) = input[i + 3..].find("```") {
                i += 3 + end_rel + 3;
                out.push(' ');
                continue;
            }
            break;
        }

        // Skip inline code spans `...`
        if bytes[i] == b'`'
            && let Some(end_rel) = input[i + 1..].find('`')
        {
            i += 1 + end_rel + 1;
            out.push(' ');
            continue;
        }

        // Unwrap ||spoiler|| delimiters
        if bytes[i..].starts_with(b"||") {
            i += 2;
            out.push(' ');
            continue;
        }

        let ch = input[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

fn replace_suppressed_and_markdown_links(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<(usize, char)> = input.char_indices().collect();
    let mut idx = 0;

    while idx < chars.len() {
        let (byte_pos, ch) = chars[idx];
        let rest = &input[byte_pos..];

        // Remove angle-bracket suppressed links: <http://...> or <https://...>
        if ch == '<'
            && (rest.starts_with("<http://") || rest.starts_with("<https://"))
            && let Some(close_rel) = rest.find('>')
            && !rest[..close_rel].chars().any(char::is_whitespace)
        {
            let close_byte = byte_pos + close_rel + 1;
            while idx < chars.len() && chars[idx].0 < close_byte {
                idx += 1;
            }
            out.push(' ');
            continue;
        }

        // Extract [label](https://...) URL targets
        if ch == '['
            && let Some(mid_rel) = rest.find("](")
        {
            let after_mid = &rest[mid_rel + 2..];
            if (after_mid.starts_with("http://") || after_mid.starts_with("https://"))
                && let Some(end_rel) = after_mid.find(')')
                && !after_mid[..end_rel].chars().any(char::is_whitespace)
            {
                let target = &after_mid[..end_rel];
                out.push(' ');
                out.push_str(target);
                out.push(' ');
                let total_byte = byte_pos + mid_rel + 2 + end_rel + 1;
                while idx < chars.len() && chars[idx].0 < total_byte {
                    idx += 1;
                }
                continue;
            }
        }

        out.push(ch);
        idx += 1;
    }

    out
}

/// Extracts unique HTTP(S) embed candidate URLs from message content, ignoring code spans and `<url>` suppressions.
pub fn extract_embed_candidate_urls(content: &str) -> Vec<String> {
    if !content.contains("http://") && !content.contains("https://") {
        return Vec::new();
    }

    let stripped = replace_suppressed_and_markdown_links(&strip_code_and_spoilers(content));
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    let mut search_from = 0;

    while search_from < stripped.len() {
        let slice = &stripped[search_from..];
        let next_http = slice.find("http://");
        let next_https = slice.find("https://");
        let rel_start = match (next_http, next_https) {
            (Some(a), Some(b)) => a.min(b),
            (Some(a), None) | (None, Some(a)) => a,
            (None, None) => break,
        };

        let start = search_from + rel_start;
        let tail = &stripped[start..];
        let end_rel = tail
            .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\'' | '`'))
            .unwrap_or(tail.len());
        search_from = start + end_rel;

        let mut candidate = tail[..end_rel].trim_end_matches(['.', ',', ';', ':', '!', '?']);
        while candidate.ends_with(')') {
            let opens = candidate.bytes().filter(|&b| b == b'(').count();
            let closes = candidate.bytes().filter(|&b| b == b')').count();
            if closes > opens {
                candidate = &candidate[..candidate.len() - 1];
            } else {
                break;
            }
        }
        candidate = candidate.trim_end_matches(['.', ',', ';', ':', '!', '?']);

        let Ok(mut parsed) = Url::parse(candidate) else {
            continue;
        };
        if !matches!(parsed.scheme(), "http" | "https") {
            continue;
        }
        if !parsed.username().is_empty() || parsed.password().is_some() {
            continue;
        }
        let canonical = parsed.to_string();
        let _ = &mut parsed;
        if seen.insert(canonical.clone()) {
            result.push(canonical);
            if result.len() >= MAX_EMBEDS_PER_MESSAGE {
                break;
            }
        }
    }

    result
}

fn is_direct_gif_url(raw_url: &str) -> bool {
    let Ok(parsed) = Url::parse(raw_url) else {
        return false;
    };
    parsed.path().to_ascii_lowercase().ends_with(".gif")
}

fn is_supported_gif_embed_url(state: &AppState, raw_url: &str) -> bool {
    if gif_service::parse_klipy_share_path(raw_url).is_some() {
        return state.settings().gif.enabled && state.config.klipy_api_key.is_some();
    }
    is_direct_gif_url(raw_url) && external_media_service::validate_public_http_url(raw_url).is_ok()
}

pub fn prepare_initial_gif_embeds(
    state: &AppState,
    content: &str,
    can_embed: bool,
    suppress_embeds: bool,
) -> (Vec<MessageEmbed>, bool) {
    if !can_embed || suppress_embeds {
        return (Vec::new(), false);
    }

    let candidates = extract_embed_candidate_urls(content);
    let supported: Vec<String> = candidates
        .into_iter()
        .filter(|u| is_supported_gif_embed_url(state, u))
        .collect();
    if supported.is_empty() {
        return (Vec::new(), false);
    }

    let mut embeds = Vec::with_capacity(supported.len());
    let mut has_uncached = false;

    for url in supported {
        if gif_service::parse_klipy_share_path(&url).is_some() {
            if let Some(gif) = gif_service::resolve_klipy_cached(&url) {
                embeds.push(gif_service::build_embed_from_gif_item(&gif));
            } else {
                has_uncached = true;
            }
        } else {
            has_uncached = true;
        }
    }

    embeds.truncate(MAX_EMBEDS_PER_MESSAGE);
    (embeds, has_uncached)
}

async fn resolve_direct_gif_embed(state: &AppState, raw_url: &str) -> Option<MessageEmbed> {
    let meta = external_media_service::probe_external_media(raw_url)
        .await
        .ok()?;
    let ct = meta.content_type.as_deref()?;
    if !matches!(ct, "image/gif" | "image/webp" | "image/apng") {
        return None;
    }
    let proxy_url = external_media_service::build_external_media_proxy_url(
        &state.config.public_http_url,
        &state.config.auth_secret,
        &meta.url,
    )?;

    Some(MessageEmbed {
        kind: "image".to_string(),
        url: Some(meta.url.clone()),
        thumbnail: Some(EmbedMedia {
            url: meta.url,
            proxy_url: Some(proxy_url),
            width: meta.width,
            height: meta.height,
            content_type: meta.content_type,
            content_hash: None,
            description: None,
            placeholder: None,
            duration: None,
            flags: meta.animated.then_some(EmbedMediaFlags::IS_ANIMATED.bits()),
        }),
        ..Default::default()
    })
}

async fn resolve_single_gif_embed(state: &AppState, url: &str) -> Option<MessageEmbed> {
    if gif_service::parse_klipy_share_path(url).is_some() {
        let gif = gif_service::resolve_klipy_by_url(state, url)
            .await
            .ok()
            .flatten()?;
        return Some(gif_service::build_embed_from_gif_item(&gif));
    }
    if is_direct_gif_url(url) {
        return resolve_direct_gif_embed(state, url).await;
    }
    None
}

#[allow(clippy::too_many_arguments)]
pub fn spawn_deferred_gif_embeds(
    state: AppState,
    channel_id: String,
    guild_id: String,
    channel_type: u32,
    parent_id: Option<String>,
    message_id: String,
    expected_content: String,
    viewer_id: String,
    can_use_threads: bool,
) {
    tokio::spawn(async move {
        let _ = tokio::time::timeout(DEFERRED_EMBED_TIMEOUT, async move {
            let urls: Vec<String> = extract_embed_candidate_urls(&expected_content)
                .into_iter()
                .filter(|u| is_supported_gif_embed_url(&state, u))
                .take(MAX_EMBEDS_PER_MESSAGE)
                .collect();
            if urls.is_empty() {
                return;
            }

            let resolved: Vec<MessageEmbed> = stream::iter(urls.into_iter().map(|url| {
                let state = &state;
                async move { resolve_single_gif_embed(state, &url).await }
            }))
            .buffered(DEFERRED_EMBED_CONCURRENCY)
            .filter_map(|opt| async move { opt })
            .take(MAX_EMBEDS_PER_MESSAGE)
            .collect()
            .await;

            if resolved.is_empty() {
                return;
            }

            let Ok(embeds_json) = serde_json::to_string(&resolved) else {
                return;
            };

            let update_res = sqlx::query(
                "UPDATE messages SET embeds_json = ? WHERE id = ? AND channel_id = ? AND content = ? AND (flags & ?) = 0",
            )
            .bind(&embeds_json)
            .bind(&message_id)
            .bind(&channel_id)
            .bind(&expected_content)
            .bind(MessageFlags::SUPPRESS_EMBEDS.bits())
            .execute(&state.db)
            .await;

            let Ok(res) = update_res else {
                return;
            };
            if res.rows_affected() == 0 {
                return;
            }

            let Ok(Some(row)) = sqlx::query_as::<_, MessageRow>(&format!(
                "{} WHERE m.id = ? AND m.channel_id = ?",
                MessageRow::SELECT_FROM
            ))
            .bind(&message_id)
            .bind(&channel_id)
            .fetch_optional(&state.db)
            .await
            else {
                return;
            };

            let author_id = row.author_id.clone();
            let Ok(mut hydrated) =
                message_service::hydrate_messages(&state, vec![row], &viewer_id, can_use_threads)
                    .await
            else {
                return;
            };
            let Some(message) = hydrated.pop() else {
                return;
            };

            let member =
                member_service::fetch_message_member_fields(&state, &guild_id, &author_id, None)
                    .await;
            let event = GatewayMessageEvent {
                message,
                channel_type,
                guild_id: Some(guild_id.clone()),
                member,
            };

            if ChannelType::is_thread(channel_type) {
                if let Some(ref pid) = parent_id {
                    permission_service::dispatch_thread_with_ctx(
                        &state,
                        &guild_id,
                        pid,
                        &channel_id,
                        channel_type,
                        None,
                        events::MESSAGE_UPDATE,
                        &event,
                    )
                    .await;
                }
            } else {
                permission_service::dispatch_channel_with_ctx(
                    &state,
                    &guild_id,
                    &channel_id,
                    None,
                    events::MESSAGE_UPDATE,
                    &event,
                )
                .await;
            }
        })
        .await;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_embed_urls_ignores_code_and_angle_brackets_and_keeps_spoilers_and_markdown() {
        let content = concat!(
            "check `https://klipy.com/gifs/inline-ignored` and ",
            "```\nhttps://klipy.com/gifs/block-ignored\n``` ",
            "<https://klipy.com/gifs/suppressed> ",
            "||https://klipy.com/gifs/in-spoiler|| ",
            "[watch](https://klipy.com/gifs/in-markdown) ",
            "https://klipy.com/gifs/plain-one, ",
            "https://media.example.org/cat.gif!"
        );

        let urls = extract_embed_candidate_urls(content);
        assert_eq!(
            urls,
            vec![
                "https://klipy.com/gifs/in-spoiler",
                "https://klipy.com/gifs/in-markdown",
                "https://klipy.com/gifs/plain-one",
                "https://media.example.org/cat.gif",
            ]
        );
    }

    #[test]
    fn extract_embed_urls_caps_at_max_embeds() {
        let content = (0..10)
            .map(|i| format!("https://klipy.com/gifs/g{i}"))
            .collect::<Vec<_>>()
            .join(" ");
        let urls = extract_embed_candidate_urls(&content);
        assert_eq!(urls.len(), MAX_EMBEDS_PER_MESSAGE);
    }
}
