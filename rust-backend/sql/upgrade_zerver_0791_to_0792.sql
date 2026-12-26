LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
BEGIN
    IF EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name IN (
            '0792_fix_animated_emoji_still_images',
            '0793_alter_directmessagegroup_huddle_hash_and_more',
            '0797_userprofile_is_deleted',
            '0798_remove_userprofile_recipient_and_personal_recipients',
            '0800_cleanup_case_mismatched_legacy_apns_tokens',
            '0803_delete_orphan_recipients_and_huddles',
            '0812_delete_inaccessible_user_topics'
        )
    ) THEN
        RETURN;
    END IF;

    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations
        WHERE app = 'zerver' AND name = '0791_alter_archivedusermessage_user_profile_and_more'
    ) THEN
        RAISE EXCEPTION 'Missing prerequisite zerver migration 0791_alter_archivedusermessage_user_profile_and_more';
    END IF;

    UPDATE zulip.zerver_realmemoji AS emoji SET is_animated = true
    FROM pg_temp.zulip_repaired_emoji AS repaired
    WHERE emoji.id = repaired.id AND emoji.file_name = repaired.file_name AND NOT emoji.is_animated;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0792_fix_animated_emoji_still_images', clock_timestamp());
END
$upgrade$;
