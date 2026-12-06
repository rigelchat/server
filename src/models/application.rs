use serde::Serialize;
use sqlx::FromRow;

use crate::models::user::PartialUser;
use crate::services::entitlement_service::UserEntitlement;
use crate::settings::RuntimeSettings;

#[derive(Debug, Clone, FromRow)]
pub struct ApplicationRow {
    pub id: String,
    pub owner_id: String,
    pub name: String,
    pub redirect_uris_json: Option<String>,
    pub bot_public: bool,
    pub bot_require_code_grant: bool,
    pub bot_user_id: Option<String>,
    pub bot_username: Option<String>,
    pub bot_discriminator: Option<String>,
    pub bot_avatar: Option<String>,
    pub bot_banner: Option<String>,
    pub bot_bio: Option<String>,
    pub bot_public_flags: Option<u32>,
    pub bot_premium_flags: Option<u32>,
    pub bot_deleted: Option<bool>,
}

impl ApplicationRow {
    pub const SELECT_FROM: &'static str = r#"
        SELECT
            a.id, a.owner_id, a.name, a.redirect_uris_json,
            a.bot_public, a.bot_require_code_grant, a.bot_user_id,
            u.username AS bot_username, u.discriminator AS bot_discriminator,
            u.avatar AS bot_avatar, u.banner AS bot_banner, up.bio AS bot_bio,
            u.public_flags AS bot_public_flags, u.premium_flags AS bot_premium_flags,
            u.deleted AS bot_deleted
        FROM applications a
        LEFT JOIN users u ON u.id = a.bot_user_id
        LEFT JOIN user_profiles up ON up.id = a.bot_user_id
    "#;

    pub fn redirect_uris(&self) -> Vec<String> {
        parse_redirect_uris(self.redirect_uris_json.as_deref())
    }

    pub fn into_bot_response(
        &self,
        settings: &RuntimeSettings,
        token: Option<String>,
    ) -> Option<ApplicationBotResponse> {
        let bot_id = self.bot_user_id.as_ref()?.clone();
        if self.bot_deleted == Some(true) {
            return None;
        }
        let username = self.bot_username.as_ref()?.clone();
        let discriminator = self
            .bot_discriminator
            .clone()
            .unwrap_or_else(|| "0000".to_string());
        let entitlement =
            UserEntitlement::resolve(settings, true, self.bot_premium_flags.unwrap_or(0));
        let (banner, _) = entitlement.visible_banner(self.bot_banner.as_deref(), None);

        Some(ApplicationBotResponse {
            id: bot_id,
            username,
            discriminator,
            avatar: entitlement.visible_avatar(self.bot_avatar.as_deref()),
            banner,
            bio: self.bot_bio.clone(),
            token,
            mfa_enabled: Some(false),
            authenticator_types: Some(Vec::new()),
            flags: self.bot_public_flags.unwrap_or(0),
        })
    }

    pub fn into_public_bot_response(
        &self,
        settings: &RuntimeSettings,
    ) -> Option<ApplicationBotResponse> {
        let mut bot = self.into_bot_response(settings, None)?;
        bot.mfa_enabled = None;
        bot.authenticator_types = None;
        Some(bot)
    }

    pub fn into_bot_profile_response(
        &self,
        settings: &RuntimeSettings,
    ) -> Option<BotProfileResponse> {
        let bot = self.into_bot_response(settings, None)?;
        Some(BotProfileResponse {
            id: bot.id,
            username: bot.username,
            discriminator: bot.discriminator,
            avatar: bot.avatar,
            banner: bot.banner,
            bio: bot.bio,
            flags: bot.flags,
        })
    }

    pub fn into_application_response(
        self,
        settings: &RuntimeSettings,
        client_secret: Option<String>,
        bot_token: Option<String>,
    ) -> ApplicationResponse {
        let bot = self.into_bot_response(settings, bot_token);
        let redirect_uris = self.redirect_uris();
        ApplicationResponse {
            id: self.id,
            name: self.name,
            redirect_uris,
            bot_public: self.bot_public,
            bot_require_code_grant: self.bot_require_code_grant,
            client_secret,
            bot,
        }
    }
}

pub fn parse_redirect_uris(raw: Option<&str>) -> Vec<String> {
    let Some(s) = raw else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<String>>(s).unwrap_or_default()
}

pub fn serialize_redirect_uris(uris: &[String]) -> Option<String> {
    if uris.is_empty() {
        None
    } else {
        serde_json::to_string(uris).ok()
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ApplicationBotResponse {
    pub id: String,
    pub username: String,
    pub discriminator: String,
    pub avatar: Option<String>,
    pub banner: Option<String>,
    pub bio: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mfa_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub authenticator_types: Option<Vec<u8>>,
    pub flags: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct ApplicationResponse {
    pub id: String,
    pub name: String,
    pub redirect_uris: Vec<String>,
    pub bot_public: bool,
    pub bot_require_code_grant: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bot: Option<ApplicationBotResponse>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BotTokenResetResponse {
    pub token: String,
    pub bot: ApplicationBotResponse,
}

#[derive(Debug, Clone, Serialize)]
pub struct BotProfileResponse {
    pub id: String,
    pub username: String,
    pub discriminator: String,
    pub avatar: Option<String>,
    pub banner: Option<String>,
    pub bio: Option<String>,
    pub flags: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct PublicApplicationResponse {
    pub id: String,
    pub name: String,
    pub icon: Option<String>,
    pub description: Option<String>,
    pub redirect_uris: Vec<String>,
    pub scopes: Vec<String>,
    pub bot_public: bool,
    pub bot: Option<ApplicationBotResponse>,
    pub current_user: Option<PartialUser>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CurrentBotApplicationResponse {
    pub id: String,
    pub name: String,
    pub icon: Option<String>,
    pub description: Option<String>,
    pub bot_public: bool,
    pub bot_require_code_grant: bool,
    pub verify_key: String,
    pub owner: PartialUser,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bot: Option<ApplicationBotResponse>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub redirect_uris: Option<Vec<String>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_application_hiding_secret_and_token_when_omitted() {
        let row = ApplicationRow {
            id: "100".to_string(),
            owner_id: "200".to_string(),
            name: "Party Parrot".to_string(),
            redirect_uris_json: serialize_redirect_uris(&["https://example.com/cb".to_string()]),
            bot_public: true,
            bot_require_code_grant: false,
            bot_user_id: Some("100".to_string()),
            bot_username: Some("party_parrot".to_string()),
            bot_discriminator: Some("0042".to_string()),
            bot_avatar: None,
            bot_banner: None,
            bot_bio: None,
            bot_public_flags: Some(0),
            bot_premium_flags: Some(0),
            bot_deleted: Some(false),
        };

        let listed = serde_json::to_value(row.clone().into_application_response(
            &RuntimeSettings::default(),
            None,
            None,
        ))
        .unwrap();
        assert!(listed.get("client_secret").is_none());
        assert!(listed["bot"].get("token").is_none());
        assert_eq!(listed["bot"]["id"], "100");
        assert_eq!(listed["bot"]["discriminator"], "0042");

        let created = serde_json::to_value(row.into_application_response(
            &RuntimeSettings::default(),
            Some("sec".to_string()),
            Some("tok".to_string()),
        ))
        .unwrap();
        assert_eq!(created["client_secret"], "sec");
        assert_eq!(created["bot"]["token"], "tok");
    }
}
