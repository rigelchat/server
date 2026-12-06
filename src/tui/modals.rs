use std::collections::HashSet;

use crate::constants::flags::{PermissionFlags, UserFlags};
use crate::constants::guild::GuildPerkFlags;
use crate::constants::limits::{MAX_INVITE_AGE_SECONDS, MAX_INVITE_USES};
use crate::services::admin::guild_detail::GuildRolePreview;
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
    BanUserById {
        guild_id: String,
        guild_name: String,
    },
    EditMemberNick {
        guild_id: String,
        user_id: String,
        username: String,
    },
    SetMemberTimeout {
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
    ResetBotToken {
        user_id: String,
        username: String,
    },
    DeleteApplication {
        app_id: String,
        app_name: String,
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
    InstallService,
    UninstallService,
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
    pub owner: String,
    pub show_password: bool,
    pub is_bot: bool,
    pub is_staff: bool,
    pub email_required: bool,
    pub selected: usize,
    pub error: Option<String>,
}

impl CreateUserModal {
    pub const FIELD_COUNT: usize = 6;

    pub fn with_owner_hint(email_required: bool, is_staff: bool, owner: Option<String>) -> Self {
        Self {
            username: String::new(),
            email: String::new(),
            password: String::new(),
            owner: owner.unwrap_or_default(),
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
        match self.selected {
            0 => true,
            1 | 2 => !self.is_bot,
            5 => self.is_bot,
            _ => false,
        }
    }

    fn active_text_mut(&mut self) -> Option<&mut String> {
        match self.selected {
            0 => Some(&mut self.username),
            1 if !self.is_bot => Some(&mut self.email),
            2 if !self.is_bot => Some(&mut self.password),
            5 if self.is_bot => Some(&mut self.owner),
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
pub struct MemberRoleOption {
    pub id: String,
    pub name: String,
    pub is_admin: bool,
}

#[derive(Debug, Clone)]
pub struct MemberRolesModal {
    pub guild_id: String,
    pub guild_name: String,
    pub user_id: String,
    pub username: String,
    pub roles: Vec<MemberRoleOption>,
    pub assigned: HashSet<String>,
    pub selected: usize,
    pub error: Option<String>,
}

impl MemberRolesModal {
    pub fn new(
        guild_id: String,
        guild_name: String,
        user_id: String,
        username: String,
        guild_roles: &[GuildRolePreview],
        current_role_ids: &[String],
    ) -> Self {
        let roles = guild_roles
            .iter()
            .filter(|r| r.id != guild_id)
            .map(|r| MemberRoleOption {
                id: r.id.clone(),
                name: r.name.clone(),
                is_admin: r.is_admin(),
            })
            .collect();
        let assigned = current_role_ids.iter().cloned().collect();
        Self {
            guild_id,
            guild_name,
            user_id,
            username,
            roles,
            assigned,
            selected: 0,
            error: None,
        }
    }

    pub fn move_up(&mut self) {
        self.selected = self.selected.saturating_sub(1);
    }

    pub fn move_down(&mut self) {
        if self.selected + 1 < self.roles.len() {
            self.selected += 1;
        }
    }

    pub fn toggle_selected(&mut self) {
        if let Some(role) = self.roles.get(self.selected) {
            if !self.assigned.remove(&role.id) {
                self.assigned.insert(role.id.clone());
            }
            self.error = None;
        }
    }

    pub fn selected_role_ids(&self) -> Vec<String> {
        self.roles
            .iter()
            .filter(|r| self.assigned.contains(&r.id))
            .map(|r| r.id.clone())
            .collect()
    }
}

#[derive(Debug, Clone)]
pub struct AddGuildMemberModal {
    pub guild_id: String,
    pub guild_name: String,
    pub target: String,
    pub create_bot_role: bool,
    pub bot_role_perms: String,
    pub selected: usize,
    pub error: Option<String>,
}

impl AddGuildMemberModal {
    pub const FIELD_COUNT: usize = 3;

    pub fn new(guild_id: String, guild_name: String) -> Self {
        Self {
            guild_id,
            guild_name,
            target: String::new(),
            create_bot_role: false,
            bot_role_perms: String::new(),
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
        self.selected == 0 || (self.selected == 2 && self.create_bot_role)
    }

    fn active_text_mut(&mut self) -> Option<&mut String> {
        match self.selected {
            0 => Some(&mut self.target),
            2 if self.create_bot_role => Some(&mut self.bot_role_perms),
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
        if self.selected == 1 {
            self.create_bot_role = !self.create_bot_role;
            self.error = None;
        }
    }

    pub fn parse_bot_role_perms(&self) -> Result<Option<u64>, String> {
        if !self.create_bot_role {
            return Ok(None);
        }
        let trimmed = self.bot_role_perms.trim();
        if trimmed.is_empty() {
            return Ok(Some(PermissionFlags::ADMINISTRATOR.bits()));
        }
        if trimmed.eq_ignore_ascii_case("admin") || trimmed.eq_ignore_ascii_case("administrator") {
            return Ok(Some(PermissionFlags::ADMINISTRATOR.bits()));
        }
        let bits = if let Some(hex) = trimmed
            .strip_prefix("0x")
            .or_else(|| trimmed.strip_prefix("0X"))
        {
            u64::from_str_radix(hex, 16)
        } else {
            trimmed.parse::<u64>()
        }
        .map_err(|_| {
            "Permissions must be a positive integer, hex (0x...), or 'admin'.".to_string()
        })?;
        Ok(Some(PermissionFlags::from_bits_truncate(bits).bits()))
    }
}

#[derive(Debug, Clone)]
pub struct CreateInviteModal {
    pub guild_id: String,
    pub guild_name: String,
    pub channel: String,
    pub max_uses: String,
    pub max_age: String,
    pub selected: usize,
    pub error: Option<String>,
}

impl CreateInviteModal {
    pub const FIELD_COUNT: usize = 3;

    pub fn new(guild_id: String, guild_name: String) -> Self {
        Self {
            guild_id,
            guild_name,
            channel: String::new(),
            max_uses: String::new(),
            max_age: String::new(),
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

    fn active_text_mut(&mut self) -> &mut String {
        match self.selected {
            0 => &mut self.channel,
            1 => &mut self.max_uses,
            _ => &mut self.max_age,
        }
    }

    pub fn insert_char(&mut self, ch: char) {
        self.active_text_mut().push(ch);
        self.error = None;
    }

    pub fn backspace(&mut self) {
        self.active_text_mut().pop();
        self.error = None;
    }

    pub fn clear_field(&mut self) {
        self.active_text_mut().clear();
        self.error = None;
    }

    pub fn parse_max_uses(&self) -> Result<Option<u32>, String> {
        let trimmed = self.max_uses.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let val = trimmed
            .parse::<u32>()
            .map_err(|_| format!("Max uses must be an integer between 0 and {MAX_INVITE_USES}."))?;
        if val > MAX_INVITE_USES {
            return Err(format!("Max uses must be between 0 and {MAX_INVITE_USES}."));
        }
        Ok(Some(val))
    }

    pub fn parse_max_age_secs(&self) -> Result<Option<u32>, String> {
        let trimmed = self.max_age.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let (digits, mult) = match trimmed.as_bytes().last().copied() {
            Some(b's' | b'S') => (&trimmed[..trimmed.len() - 1], 1u64),
            Some(b'm' | b'M') => (&trimmed[..trimmed.len() - 1], 60u64),
            Some(b'h' | b'H') => (&trimmed[..trimmed.len() - 1], 3600u64),
            Some(b'd' | b'D') => (&trimmed[..trimmed.len() - 1], 86_400u64),
            _ => (trimmed, 1u64),
        };
        let qty = digits
            .trim()
            .parse::<u64>()
            .map_err(|_| "Max age must be seconds or e.g. 30m, 1h, 1d, 7d.".to_string())?;
        let secs = qty
            .checked_mul(mult)
            .filter(|&s| s <= u64::from(MAX_INVITE_AGE_SECONDS))
            .ok_or_else(|| {
                format!("Max age must not exceed {MAX_INVITE_AGE_SECONDS} seconds (7d).")
            })?;
        Ok(Some(secs as u32))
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
    MemberRoles(MemberRolesModal),
    AddGuildMember(AddGuildMemberModal),
    CreateInvite(CreateInviteModal),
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

    #[test]
    fn create_user_modal_switches_editable_fields_for_bot_and_owner() {
        let mut cm = CreateUserModal::with_owner_hint(true, true, Some("admin".into()));
        assert!(cm.is_text_field());
        cm.insert_char('b');
        assert_eq!(cm.username, "b");

        cm.selected = 3; // Bot toggle
        cm.toggle_current();
        assert!(cm.is_bot);
        assert!(!cm.is_staff);

        cm.selected = 1; // Email disabled for bot
        assert!(!cm.is_text_field());
        cm.selected = 5; // Owner editable for bot
        assert!(cm.is_text_field());
        cm.clear_field();
        cm.insert_char('o');
        assert_eq!(cm.owner, "o");
    }

    #[test]
    fn member_roles_modal_filters_everyone_and_toggles() {
        let roles = vec![
            GuildRolePreview {
                id: "g1".into(),
                name: "@everyone".into(),
                position: 0,
                color: 0,
                hoist: false,
                permissions: 0,
                member_count: 2,
            },
            GuildRolePreview {
                id: "r1".into(),
                name: "Mods".into(),
                position: 2,
                color: 0,
                hoist: true,
                permissions: 0,
                member_count: 1,
            },
            GuildRolePreview {
                id: "r2".into(),
                name: "VIP".into(),
                position: 1,
                color: 0,
                hoist: false,
                permissions: 0,
                member_count: 0,
            },
        ];
        let mut mr = MemberRolesModal::new(
            "g1".into(),
            "Guild".into(),
            "u1".into(),
            "alice".into(),
            &roles,
            &["r1".into()],
        );
        assert_eq!(mr.roles.len(), 2);
        assert_eq!(mr.selected_role_ids(), vec!["r1"]);
        mr.toggle_selected();
        mr.move_down();
        mr.toggle_selected();
        assert_eq!(mr.selected_role_ids(), vec!["r2"]);
    }

    #[test]
    fn add_guild_member_and_create_invite_modals_parse_inputs() {
        let mut add = AddGuildMemberModal::new("g1".into(), "Rigel".into());
        assert_eq!(add.parse_bot_role_perms().unwrap(), None);
        add.selected = 1;
        add.toggle_current();
        assert_eq!(
            add.parse_bot_role_perms().unwrap(),
            Some(PermissionFlags::ADMINISTRATOR.bits())
        );
        add.bot_role_perms = "0x800".into();
        assert_eq!(add.parse_bot_role_perms().unwrap(), Some(0x800));
        add.bot_role_perms = "bad".into();
        assert!(add.parse_bot_role_perms().is_err());

        let mut inv = CreateInviteModal::new("g1".into(), "Rigel".into());
        assert_eq!(inv.parse_max_uses().unwrap(), None);
        assert_eq!(inv.parse_max_age_secs().unwrap(), None);
        inv.max_uses = "25".into();
        inv.max_age = "2h".into();
        assert_eq!(inv.parse_max_uses().unwrap(), Some(25));
        assert_eq!(inv.parse_max_age_secs().unwrap(), Some(7200));
        inv.max_age = "8d".into();
        assert!(inv.parse_max_age_secs().is_err());
    }
}
