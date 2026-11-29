use crate::constants::flags::UserFlags;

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

#[derive(Debug, Clone)]
pub enum InputPurpose {
    EditSetting { key: &'static str },
    SearchUsers,
    SearchGuilds,
    RejectDiscovery { guild_id: String },
    RemoveDiscovery { guild_id: String },
}

#[derive(Debug, Clone)]
pub enum ConfirmAction {
    RevokeUserSessions { user_id: String, username: String },
    DeleteUser { user_id: String, username: String },
    DeleteGuild { guild_id: String, name: String },
    InstallUpdate,
}

#[derive(Debug, Clone)]
pub struct FlagsModal {
    pub user_id: String,
    pub username: String,
    pub flags: UserFlags,
    pub selected: usize,
}

impl FlagsModal {
    pub fn new(user_id: String, username: String, flags: UserFlags) -> Self {
        Self {
            user_id,
            username,
            flags,
            selected: 0,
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
pub struct TextInputModal {
    pub purpose: InputPurpose,
    pub title: String,
    pub description: String,
    pub nullable: bool,
    pub input: String,
    pub cursor_char: usize,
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
        }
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
    }

    pub fn delete(&mut self) {
        let len = self.input.chars().count();
        if self.cursor_char >= len {
            return;
        }
        let start = self.byte_index_at_char(self.cursor_char);
        let end = self.byte_index_at_char(self.cursor_char + 1);
        self.input.replace_range(start..end, "");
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
    }
}

#[derive(Debug, Clone)]
pub enum ModalState {
    Input(TextInputModal),
    Flags(FlagsModal),
    Confirm {
        action: ConfirmAction,
        title: String,
        message: String,
    },
    Notice {
        title: String,
        lines: Vec<String>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_input_modal_handles_multibyte_utf8_safely() {
        let mut modal = TextInputModal::new(
            InputPurpose::SearchUsers,
            "Search",
            "Filter",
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
}
