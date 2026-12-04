use crate::constants::channel::ChannelType;
use crate::constants::limits::{
    MAX_ASSET_HASH_LENGTH, MAX_AUDIT_LOG_REASON_LENGTH, MAX_COLOR_VALUE, MAX_EMAIL_LENGTH,
    MAX_FORUM_TAG_EMOJI_NAME_LENGTH,
};
use crate::error::{AppError, ValidationCode};

fn decode_hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn percent_decode_utf8(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hi = decode_hex_nibble(*bytes.get(i + 1)?)?;
            let lo = decode_hex_nibble(*bytes.get(i + 2)?)?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Percent-encodes a single URL path segment per RFC 3986 unreserved characters.
pub fn percent_encode_path_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push('%');
            let hi = (byte >> 4) & 0x0f;
            let lo = byte & 0x0f;
            out.push(char::from(if hi < 10 {
                b'0' + hi
            } else {
                b'A' + (hi - 10)
            }));
            out.push(char::from(if lo < 10 {
                b'0' + lo
            } else {
                b'A' + (lo - 10)
            }));
        }
    }
    out
}

/// Percent-decodes an `X-Audit-Log-Reason` header value like `decodeURIComponent`,
/// falling back to the raw string if invalid, then trims and enforces the 512-char limit.
pub fn parse_audit_log_reason(raw: &str) -> Option<String> {
    let decoded = percent_decode_utf8(raw).unwrap_or_else(|| raw.to_string());
    let trimmed = decoded.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > MAX_AUDIT_LOG_REASON_LENGTH
        || trimmed.chars().any(char::is_control)
    {
        return None;
    }
    Some(trimmed.to_string())
}

#[allow(dead_code)]
pub fn validate_asset_opt(field: &str, value: Option<&str>) -> Result<Option<String>, AppError> {
    let Some(trimmed) = value.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if trimmed.len() > MAX_ASSET_HASH_LENGTH
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(AppError::validation(
            field,
            ValidationCode::InvalidFormat,
            format!("Invalid {field} identifier."),
        ));
    }
    Ok(Some(trimmed.to_string()))
}

pub fn validate_color_opt(field: &str, color: Option<u32>) -> Result<(), AppError> {
    if let Some(c) = color
        && c > MAX_COLOR_VALUE
    {
        return Err(AppError::validation(
            field,
            ValidationCode::ColorValueTooHigh,
            "Color value must not exceed 0xffffff.",
        ));
    }
    Ok(())
}

pub fn reject_control_chars(field: &str, value: &str) -> Result<(), AppError> {
    if value.chars().any(char::is_control) {
        return Err(AppError::validation(
            field,
            ValidationCode::InvalidFormat,
            format!("{field} cannot contain control characters."),
        ));
    }
    Ok(())
}

/// Like [`reject_control_chars`], but permits `\n`, `\r`, and `\t` for multiline fields.
pub fn reject_multiline_control_chars(field: &str, value: &str) -> Result<(), AppError> {
    if value
        .chars()
        .any(|c| c == '\0' || (c.is_control() && !matches!(c, '\n' | '\r' | '\t')))
    {
        return Err(AppError::validation(
            field,
            ValidationCode::InvalidFormat,
            format!("{field} cannot contain control characters."),
        ));
    }
    Ok(())
}

pub fn is_valid_email(raw: &str) -> bool {
    if raw.is_empty()
        || raw.len() > MAX_EMAIL_LENGTH
        || raw.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return false;
    }
    let Some((local, domain)) = raw.split_once('@') else {
        return false;
    };
    if local.is_empty() || local.len() > 64 || domain.is_empty() || domain.contains('@') {
        return false;
    }
    if !domain.contains('.') {
        return false;
    }
    domain.split('.').all(|label| !label.is_empty())
}

pub fn normalize_optional_text(
    field: &str,
    input: Option<&str>,
    max_chars: usize,
) -> Result<Option<String>, AppError> {
    let value = input.map(str::trim).filter(|s| !s.is_empty());
    if let Some(text) = value
        && text.chars().count() > max_chars
    {
        return Err(AppError::validation(
            field,
            ValidationCode::ContentExceedsMaxLength,
            format!("Text must not exceed {max_chars} characters."),
        ));
    }
    Ok(value.map(str::to_string))
}

pub fn collapse_channel_whitespace(raw: &str) -> String {
    let mut collapsed = String::with_capacity(raw.len());
    let mut prev_space = true;
    for c in raw.chars() {
        if c.is_control() {
            continue;
        }
        if c.is_whitespace() {
            if !prev_space {
                collapsed.push(' ');
                prev_space = true;
            }
        } else {
            collapsed.push(c);
            prev_space = false;
        }
    }
    collapsed
}

pub fn slugify_channel_name(trimmed: &str, kind: u32) -> String {
    if kind == ChannelType::GuildText as u32 || kind == ChannelType::GuildAnnouncement as u32 {
        trimmed
            .to_lowercase()
            .chars()
            .filter_map(|c| {
                if c == ' ' {
                    Some('-')
                } else if !c.is_ascii_punctuation() || c == '-' || c == '.' || c == '_' {
                    Some(c)
                } else {
                    None
                }
            })
            .collect()
    } else {
        trimmed.to_string()
    }
}

fn is_emoji_base_char(c: char) -> bool {
    let cp = c as u32;
    matches!(
        cp,
        0x203C
            | 0x2049
            | 0x2122
            | 0x2139
            | 0x2194..=0x2199
            | 0x21A9..=0x21AA
            | 0x231A..=0x231B
            | 0x2328
            | 0x23CF
            | 0x23E9..=0x23F3
            | 0x23F8..=0x23FA
            | 0x24C2
            | 0x25AA..=0x25AB
            | 0x25B6
            | 0x25C0
            | 0x25FB..=0x25FE
            | 0x2600..=0x27BF
            | 0x2934..=0x2935
            | 0x2B05..=0x2B07
            | 0x2B1B..=0x2B1C
            | 0x2B50
            | 0x2B55
            | 0x3030
            | 0x303D
            | 0x3297
            | 0x3299
            | 0x1F000..=0x1FAFF
    )
}

fn is_regional_indicator(c: char) -> bool {
    ('\u{1F1E6}'..='\u{1F1FF}').contains(&c)
}

fn is_skin_tone(c: char) -> bool {
    ('\u{1F3FB}'..='\u{1F3FF}').contains(&c)
}

pub fn validate_unicode_emoji(field: &str, raw: &str) -> Result<String, AppError> {
    let trimmed = raw.trim();
    let invalid = || {
        AppError::validation(
            field,
            ValidationCode::NotAValidUnicodeEmoji,
            "Value must be a single Unicode emoji.",
        )
    };

    if trimmed.is_empty()
        || trimmed.chars().count() > MAX_FORUM_TAG_EMOJI_NAME_LENGTH
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(invalid());
    }

    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() == 2 && is_regional_indicator(chars[0]) && is_regional_indicator(chars[1]) {
        return Ok(trimmed.to_string());
    }
    if (chars.len() == 2 || (chars.len() == 3 && chars[1] == '\u{FE0F}'))
        && (chars[0].is_ascii_digit() || chars[0] == '#' || chars[0] == '*')
        && *chars.last().unwrap_or(&'\0') == '\u{20E3}'
    {
        return Ok(trimmed.to_string());
    }

    let mut idx = 0usize;
    loop {
        let Some(&base) = chars.get(idx) else {
            return Err(invalid());
        };
        if !is_emoji_base_char(base) || is_skin_tone(base) || is_regional_indicator(base) {
            return Err(invalid());
        }
        idx += 1;

        while let Some(&c) = chars.get(idx) {
            if c == '\u{FE0F}'
                || c == '\u{FE0E}'
                || is_skin_tone(c)
                || ('\u{E0020}'..='\u{E007F}').contains(&c)
            {
                idx += 1;
            } else {
                break;
            }
        }

        if idx == chars.len() {
            return Ok(trimmed.to_string());
        }
        if chars[idx] == '\u{200D}' {
            idx += 1;
            continue;
        }
        return Err(invalid());
    }
}

/// Escapes `!`, `%`, and `_` for SQL `LIKE ... ESCAPE '!'` patterns.
pub fn escape_like(input: &str) -> String {
    input
        .replace('!', "!!")
        .replace('%', "!%")
        .replace('_', "!_")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_assets_colors_and_control_chars() {
        assert_eq!(
            validate_asset_opt("avatar", Some("  abc_123-XYZ ")).unwrap(),
            Some("abc_123-XYZ".to_string())
        );
        assert_eq!(validate_asset_opt("avatar", Some("   ")).unwrap(), None);
        assert!(validate_asset_opt("avatar", Some("../etc/passwd")).is_err());

        assert!(validate_color_opt("accent_color", Some(MAX_COLOR_VALUE)).is_ok());
        assert!(validate_color_opt("accent_color", Some(MAX_COLOR_VALUE + 1)).is_err());

        assert!(reject_control_chars("name", "Alice").is_ok());
        assert!(reject_control_chars("name", "Alice\nBob").is_err());
        assert!(reject_control_chars("name", "Alice\0").is_err());
    }

    #[test]
    fn validates_email_format() {
        assert!(is_valid_email("alice@example.com"));
        assert!(is_valid_email("a+b@sub.example.co"));
        assert!(!is_valid_email(""));
        assert!(!is_valid_email("@example.com"));
        assert!(!is_valid_email("alice@"));
        assert!(!is_valid_email("alice@localhost"));
        assert!(!is_valid_email("alice@.com"));
        assert!(!is_valid_email("alice@a..b"));
        assert!(!is_valid_email("alice b@example.com"));
        assert!(!is_valid_email("alice@b\n.com"));
        assert!(!is_valid_email("a@b@c.com"));
    }

    #[test]
    fn normalizes_optional_text_by_char_count() {
        assert_eq!(
            normalize_optional_text("bio", Some("   "), 10).unwrap(),
            None
        );
        assert_eq!(
            normalize_optional_text("bio", Some("  ééé  "), 3).unwrap(),
            Some("ééé".to_string())
        );
        assert!(normalize_optional_text("bio", Some("éééé"), 3).is_err());
    }

    #[test]
    fn validates_single_unicode_emojis() {
        for ok in ["👍", "👍🏽", "🛡️", "❤️", "🇫🇷", "👨‍👩‍👧", "1️⃣", "🏴󠁧󠁢󠁥󠁮󠁧󠁿"]
        {
            assert!(validate_unicode_emoji("emoji_name", ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "not_emoji",
            "123",
            "a",
            "😀😁",
            "🇫🇷🇺🇸",
            "👍 hello",
            "👨\u{200D}",
        ] {
            assert!(validate_unicode_emoji("emoji_name", bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn parses_audit_log_reason_header() {
        assert_eq!(
            parse_audit_log_reason("  Spamming  ").as_deref(),
            Some("Spamming")
        );
        assert_eq!(
            parse_audit_log_reason("Raison%20sp%C3%A9ciale%20%F0%9F%9B%A1%EF%B8%8F%20100%25")
                .as_deref(),
            Some("Raison spéciale 🛡️ 100%")
        );
        assert_eq!(parse_audit_log_reason("a+b%20c").as_deref(), Some("a+b c"));
        assert_eq!(
            parse_audit_log_reason("100% raw %zz").as_deref(),
            Some("100% raw %zz")
        );
        assert_eq!(parse_audit_log_reason("%FF%FE").as_deref(), Some("%FF%FE"));
        assert_eq!(parse_audit_log_reason("   "), None);
        assert_eq!(parse_audit_log_reason("%20%20"), None);

        let exact = "é".repeat(MAX_AUDIT_LOG_REASON_LENGTH);
        assert_eq!(
            parse_audit_log_reason(&exact).as_deref(),
            Some(exact.as_str())
        );
        let too_long = "é".repeat(MAX_AUDIT_LOG_REASON_LENGTH + 1);
        assert_eq!(parse_audit_log_reason(&too_long), None);
        assert_eq!(parse_audit_log_reason("bad%1B%5B31mred"), None);
        assert_eq!(parse_audit_log_reason("null%00byte"), None);
        assert_eq!(parse_audit_log_reason("line1%0Aline2"), None);
    }

    #[test]
    fn multiline_control_char_validator_allows_newlines_and_rejects_nul_or_esc() {
        assert!(reject_multiline_control_chars("topic", "hello\nworld\t!").is_ok());
        assert!(reject_multiline_control_chars("topic", "bad\x00nul").is_err());
        assert!(reject_multiline_control_chars("topic", "bad\x1b[31m").is_err());
    }

    #[test]
    fn percent_encodes_path_segments_safely() {
        assert_eq!(percent_encode_path_segment("hello.png"), "hello.png");
        assert_eq!(percent_encode_path_segment("a_b-c.d~1"), "a_b-c.d~1");
        assert_eq!(
            percent_encode_path_segment("my file?#%.txt"),
            "my%20file%3F%23%25.txt"
        );
        assert_eq!(percent_encode_path_segment("café.png"), "caf%C3%A9.png");
    }
}
