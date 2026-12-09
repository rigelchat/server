use super::Migration;
use super::versions::{
    v000_initial_schema, v001_username_discriminator_unique,
    v002_media_stickers_splashes_member_profiles, v003_message_attachments,
    v004_applications_and_soft_delete_users, v005_expand_user_profile_bio, v006_message_embeds,
};

pub(super) const MIGRATIONS: &[Migration] = &[
    v000_initial_schema::MIGRATION,
    v001_username_discriminator_unique::MIGRATION,
    v002_media_stickers_splashes_member_profiles::MIGRATION,
    v003_message_attachments::MIGRATION,
    v004_applications_and_soft_delete_users::MIGRATION,
    v005_expand_user_profile_bio::MIGRATION,
    v006_message_embeds::MIGRATION,
];

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::db::migrations::validate_and_plan;

    #[test]
    fn registry_starts_at_v0_with_valid_checksum_and_metadata() {
        assert_eq!(MIGRATIONS.len(), 7);
        assert_eq!(MIGRATIONS[0].version, 0);
        assert_eq!(MIGRATIONS[0].name, "initial_schema");
        assert_eq!(MIGRATIONS[1].version, 1);
        assert_eq!(MIGRATIONS[1].name, "username_discriminator_unique");
        assert_eq!(MIGRATIONS[2].version, 2);
        assert_eq!(
            MIGRATIONS[2].name,
            "media_stickers_splashes_member_profiles"
        );
        assert_eq!(MIGRATIONS[3].version, 3);
        assert_eq!(MIGRATIONS[3].name, "message_attachments");
        assert_eq!(MIGRATIONS[4].version, 4);
        assert_eq!(MIGRATIONS[4].name, "applications_and_soft_delete_users");
        assert_eq!(MIGRATIONS[5].version, 5);
        assert_eq!(MIGRATIONS[5].name, "expand_user_profile_bio");
        assert_eq!(MIGRATIONS[6].version, 6);
        assert_eq!(MIGRATIONS[6].name, "message_embeds");
        let plan = validate_and_plan(MIGRATIONS, &BTreeMap::new()).unwrap();
        assert_eq!(plan.len(), 7);
        for (idx, m) in plan.iter().enumerate() {
            assert_eq!(m.version, idx as u32);
            assert_eq!(m.checksum().len(), 64);
        }
    }
}
