use crate::constants::flags::UserFlags;
use crate::constants::guild::GuildPerkFlags;
use crate::services::startup_service::ServiceAction;

pub const USER_FLAG_ITEMS: &[(UserFlags, &str, &str)] = &[
    (UserFlags::STAFF, "STAFF", "Instance staff member"),
    (UserFlags::PARTNER, "PARTNER", "Partner badge"),
    (UserFlags::BUG_HUNTER, "BUG_HUNTER", "Bug hunter badge"),
    (
        UserFlags::FRIENDLY_BOT,
        "FRIENDLY_BOT",
        "Bot accepts friend requests",
    ),
    (
        UserFlags::FRIENDLY_BOT_MANUAL_APPROVAL,
        "FRIENDLY_BOT_MANUAL_APPROVAL",
        "Bot requires manual approval for friend requests",
    ),
    (UserFlags::SPAMMER, "SPAMMER", "Account flagged as spammer"),
    (
        UserFlags::PROFILE_HIDDEN,
        "PROFILE_HIDDEN",
        "Profile details hidden from other users",
    ),
];

pub const GUILD_FEATURE_ITEMS: &[(GuildPerkFlags, &str, &str)] = &[
    (
        GuildPerkFlags::AUDIO_BITRATE_128_KBPS,
        "AUDIO_BITRATE_128_KBPS",
        "Voice channel bitrate up to 128 kbps",
    ),
    (
        GuildPerkFlags::AUDIO_BITRATE_256_KBPS,
        "AUDIO_BITRATE_256_KBPS",
        "Voice channel bitrate up to 256 kbps",
    ),
    (
        GuildPerkFlags::AUDIO_BITRATE_384_KBPS,
        "AUDIO_BITRATE_384_KBPS",
        "Voice channel bitrate up to 384 kbps",
    ),
    (
        GuildPerkFlags::MORE_EMOJI,
        "MORE_EMOJI",
        "500 static + 500 animated emoji slots",
    ),
    (
        GuildPerkFlags::UNLIMITED_EMOJI,
        "UNLIMITED_EMOJI",
        "Unlimited guild emoji slots",
    ),
    (
        GuildPerkFlags::UNLIMITED_STICKERS,
        "UNLIMITED_STICKERS",
        "Unlimited guild sticker slots",
    ),
    (
        GuildPerkFlags::EXPRESSION_PURGE_ALLOWED,
        "EXPRESSION_PURGE_ALLOWED",
        "Allow bulk expression purge",
    ),
    (
        GuildPerkFlags::VERY_LARGE_GUILD,
        "VERY_LARGE_GUILD",
        "Raise community member cap to 10M",
    ),
    (
        GuildPerkFlags::VIP_VOICE,
        "VIP_VOICE",
        "VIP voice routing priority",
    ),
];

#[derive(Debug, Clone)]
pub enum InputPurpose {
    EditSetting {
        key: &'static str,
    },
    ResetPassword {
        user_id: String,
        username: String,
    },
    RejectDiscovery {
        guild_id: String,
    },
    RemoveDiscovery {
        guild_id: String,
    },
    BanGuildMember {
        guild_id: String,
        user_id: String,
        username: String,
    },
    PurgeOldAttachments,
}

#[derive(Debug, Clone)]
pub enum ConfirmAction {
    RevokeSingleSession {
        user_id: String,
        username: String,
        session_id: String,
    },
    RevokeUserSessions {
        user_id: String,
        username: String,
    },
    ClearUserProfile {
        user_id: String,
        username: String,
    },
    DeleteUser {
        user_id: String,
        username: String,
    },
    DeleteGuild {
        guild_id: String,
        name: String,
    },
    TransferGuildOwnership {
        guild_id: String,
        guild_name: String,
        new_owner_id: String,
        new_owner_name: String,
    },
    KickGuildMember {
        guild_id: String,
        user_id: String,
        username: String,
    },
    UnbanGuildUser {
        guild_id: String,
        user_id: String,
        username: String,
    },
    RevokeGuildInvite {
        guild_id: String,
        code: String,
    },
    DeleteGuildChannel {
        guild_id: String,
        channel_id: String,
        channel_name: String,
    },
    ResetSetting {
        key: &'static str,
        label: &'static str,
    },
    PurgeExpiredSessions,
    PurgeExpiredInvites,
    PurgeMediaTmp,
    PurgeGuildAttachments {
        guild_id: String,
        name: String,
    },
    PurgeUserAttachments {
        user_id: String,
        username: String,
    },
    PurgeChannelAttachments {
        guild_id: String,
        channel_id: String,
        channel_name: String,
    },
    ResetEmojiCache,
    InstallUpdate,
    ControlService {
        action: ServiceAction,
    },
}

#[derive(Debug, Clone)]
pub struct EnumSelectModal {
    pub key: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub options: &'static [&'static str],
    pub selected: usize,
    pub error: Option<String>,
}

impl EnumSelectModal {
    pub fn new(
        key: &'static str,
        label: &'static str,
        description: &'static str,
        options: &'static [&'static str],
        current: Option<&str>,
    ) -> Self {
        let selected = current
            .and_then(|cur| options.iter().position(|v| *v == cur))
            .unwrap_or(0);
        Self {
            key,
            label,
            description,
            options,
            selected,
            error: None,
        }
    }

    pub fn move_up(&mut self) {
        self.selected = self.selected.saturating_sub(1);
    }

    pub fn move_down(&mut self) {
        if self.selected + 1 < self.options.len() {
            self.selected += 1;
        }
    }

    pub fn selected_value(&self) -> Option<&'static str> {
        self.options.get(self.selected).copied()
    }
}

#[derive(Debug, Clone)]
pub struct CreateUserModal {
    pub username: String,
    pub email: String,
    pub password: String,
    pub show_password: bool,
    pub is_bot: bool,
    pub is_staff: bool,
    pub email_required: bool,
    pub selected: usize,
    pub error: Option<String>,
}

impl CreateUserModal {
    pub const FIELD_COUNT: usize = 5;

    pub fn new(email_required: bool) -> Self {
        Self::with_staff(email_required, false)
    }

    pub fn with_staff(email_required: bool, is_staff: bool) -> Self {
        Self {
            username: String::new(),
            email: String::new(),
            password: String::new(),
            show_password: false,
            is_bot: false,
            is_staff,
            email_required,
            selected: 0,
            error: None,
        }
    }

    pub fn move_up(&mut self) {
        self.selected = self.selected.saturating_sub(1);
    }

    pub fn move_down(&mut self) {
        if self.selected + 1 < Self::FIELD_COUNT {
            self.selected += 1;
        }
    }

    pub fn is_text_field(&self) -> bool {
        self.selected < 3
    }

    fn active_text_mut(&mut self) -> Option<&mut String> {
        match self.selected {
            0 => Some(&mut self.username),
            1 => Some(&mut self.email),
            2 => Some(&mut self.password),
            _ => None,
        }
    }

    pub fn insert_char(&mut self, ch: char) {
        if let Some(buf) = self.active_text_mut() {
            buf.push(ch);
            self.error = None;
        }
    }

    pub fn backspace(&mut self) {
        if let Some(buf) = self.active_text_mut() {
            buf.pop();
            self.error = None;
        }
    }

    pub fn clear_field(&mut self) {
        if let Some(buf) = self.active_text_mut() {
            buf.clear();
            self.error = None;
        }
    }

    pub fn toggle_current(&mut self) {
        match self.selected {
            3 => {
                self.is_bot = !self.is_bot;
                if self.is_bot {
                    self.is_staff = false;
                }
                self.error = None;
            }
            4 if !self.is_bot => {
                self.is_staff = !self.is_staff;
                self.error = None;
            }
            _ => {}
        }
    }
}

#[derive(Debug, Clone)]
pub struct FlagsModal {
    pub user_id: String,
    pub username: String,
    pub flags: UserFlags,
    pub selected: usize,
    pub error: Option<String>,
}

impl FlagsModal {
    pub fn new(user_id: String, username: String, flags: UserFlags) -> Self {
        Self {
            user_id,
            username,
            flags,
            selected: 0,
            error: None,
        }
    }

    pub fn move_up(&mut self) {
        self.selected = self.selected.saturating_sub(1);
    }

    pub fn move_down(&mut self) {
        if self.selected + 1 < USER_FLAG_ITEMS.len() {
            self.selected += 1;
        }
    }

    pub fn toggle_selected(&mut self) {
        if let Some((flag, _, _)) = USER_FLAG_ITEMS.get(self.selected) {
            self.flags.toggle(*flag);
        }
    }
}

#[derive(Debug, Clone)]
pub struct GuildFeaturesModal {
    pub guild_id: String,
    pub guild_name: String,
    pub flags: GuildPerkFlags,
    pub selected: usize,
    pub error: Option<String>,
}

impl GuildFeaturesModal {
    pub fn new(guild_id: String, guild_name: String, flags: GuildPerkFlags) -> Self {
        Self {
            guild_id,
            guild_name,
            flags,
            selected: 0,
            error: None,
        }
    }

    pub fn move_up(&mut self) {
        self.selected = self.selected.saturating_sub(1);
    }

    pub fn move_down(&mut self) {
        if self.selected + 1 < GUILD_FEATURE_ITEMS.len() {
            self.selected += 1;
        }
    }

    pub fn toggle_selected(&mut self) {
        if let Some((flag, _, _)) = GUILD_FEATURE_ITEMS.get(self.selected) {
            self.flags.toggle(*flag);
        }
    }
}

#[derive(Debug, Clone)]
pub struct TextInputModal {
    pub purpose: InputPurpose,
    pub title: String,
    pub description: String,
    pub nullable: bool,
    pub input: String,
    pub cursor_char: usize,
    pub show_secret: bool,
    pub error: Option<String>,
}

impl TextInputModal {
    pub fn new(
        purpose: InputPurpose,
        title: impl Into<String>,
        description: impl Into<String>,
        nullable: bool,
        initial: String,
    ) -> Self {
        let cursor_char = initial.chars().count();
        Self {
            purpose,
            title: title.into(),
            description: description.into(),
            nullable,
            input: initial,
            cursor_char,
            show_secret: false,
            error: None,
        }
    }

    pub fn is_secret(&self) -> bool {
        matches!(self.purpose, InputPurpose::ResetPassword { .. })
    }

    fn byte_index_at_char(&self, char_idx: usize) -> usize {
        self.input
            .char_indices()
            .nth(char_idx)
            .map_or(self.input.len(), |(idx, _)| idx)
    }

    pub fn insert_char(&mut self, ch: char) {
        let byte_idx = self.byte_index_at_char(self.cursor_char);
        self.input.insert(byte_idx, ch);
        self.cursor_char += 1;
        self.error = None;
    }

    pub fn backspace(&mut self) {
        if self.cursor_char == 0 {
            return;
        }
        let prev_char = self.cursor_char - 1;
        let start = self.byte_index_at_char(prev_char);
        let end = self.byte_index_at_char(self.cursor_char);
        self.input.replace_range(start..end, "");
        self.cursor_char = prev_char;
        self.error = None;
    }

    pub fn delete(&mut self) {
        let len = self.input.chars().count();
        if self.cursor_char >= len {
            return;
        }
        let start = self.byte_index_at_char(self.cursor_char);
        let end = self.byte_index_at_char(self.cursor_char + 1);
        self.input.replace_range(start..end, "");
        self.error = None;
    }

    pub fn move_left(&mut self) {
        self.cursor_char = self.cursor_char.saturating_sub(1);
    }

    pub fn move_right(&mut self) {
        let len = self.input.chars().count();
        if self.cursor_char < len {
            self.cursor_char += 1;
        }
    }

    pub fn move_home(&mut self) {
        self.cursor_char = 0;
    }

    pub fn move_end(&mut self) {
        self.cursor_char = self.input.chars().count();
    }

    pub fn clear(&mut self) {
        self.input.clear();
        self.cursor_char = 0;
        self.error = None;
    }
}

#[derive(Debug, Clone)]
pub enum ModalState {
    Input(TextInputModal),
    Flags(FlagsModal),
    GuildFeatures(GuildFeaturesModal),
    EnumSelect(EnumSelectModal),
    CreateUser(CreateUserModal),
    Confirm {
        action: ConfirmAction,
        title: String,
        message: String,
    },
    Notice {
        title: String,
        lines: Vec<String>,
    },
    Help {
        scroll: u16,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_input_modal_handles_multibyte_utf8_safely() {
        let mut modal = TextInputModal::new(
            InputPurpose::EditSetting {
                key: "branding.name",
            },
            "Edit",
            "Name",
            true,
            "Café".to_string(),
        );
        assert_eq!(modal.cursor_char, 4);
        modal.move_left();
        modal.insert_char('é');
        assert_eq!(modal.input, "Caféé");
        modal.backspace();
        assert_eq!(modal.input, "Café");
        modal.move_home();
        modal.delete();
        assert_eq!(modal.input, "afé");
        modal.clear();
        assert!(modal.input.is_empty());
        assert_eq!(modal.cursor_char, 0);
    }

    #[test]
    fn flags_modal_toggles_individual_bits() {
        let mut fm = FlagsModal::new("1".into(), "alice".into(), UserFlags::STAFF);
        assert!(fm.flags.contains(UserFlags::STAFF));
        fm.toggle_selected();
        assert!(!fm.flags.contains(UserFlags::STAFF));
        fm.move_down();
        fm.toggle_selected();
        assert!(fm.flags.contains(UserFlags::PARTNER));
    }

    #[test]
    fn guild_features_modal_toggles_individual_bits() {
        let mut gm = GuildFeaturesModal::new(
            "1".into(),
            "Rigel".into(),
            GuildPerkFlags::AUDIO_BITRATE_128_KBPS,
        );
        assert!(gm.flags.contains(GuildPerkFlags::AUDIO_BITRATE_128_KBPS));
        gm.toggle_selected();
        assert!(!gm.flags.contains(GuildPerkFlags::AUDIO_BITRATE_128_KBPS));
        gm.move_down();
        gm.toggle_selected();
        assert!(gm.flags.contains(GuildPerkFlags::AUDIO_BITRATE_256_KBPS));
    }
}
