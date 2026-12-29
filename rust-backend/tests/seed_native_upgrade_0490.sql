DELETE FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0491' AND '0494';
ALTER TABLE zulip.zerver_realm DROP COLUMN push_notifications_enabled, DROP COLUMN push_notifications_enabled_end_timestamp;
ALTER TABLE zulip.zerver_realmuserdefault DROP COLUMN automatically_follow_topics_where_mentioned;
ALTER TABLE zulip.zerver_userprofile DROP COLUMN automatically_follow_topics_where_mentioned;

INSERT INTO zulip.zerver_onboardingstep (user_id, onboarding_step, timestamp)
SELECT profile.id, 'legacy-checklist', '2023-11-22 12:34:56+00' FROM zulip.zerver_userprofile AS profile
JOIN zulip.zerver_realm AS realm ON realm.id=profile.realm_id
WHERE realm.string_id='' AND lower(profile.delivery_email::text)='owner@example.test';
ALTER TABLE zulip.zerver_onboardingstep RENAME COLUMN onboarding_step TO hotspot;
ALTER TABLE zulip.zerver_onboardingstep
    RENAME CONSTRAINT zerver_onboardingstep_user_id_onboarding_step_82524e0a_uniq TO legacy_hotspot_unique;
ALTER TABLE zulip.zerver_onboardingstep
    RENAME CONSTRAINT zerver_onboardingstep_user_id_3ced3a3a_fk_zerver_userprofile_id TO legacy_hotspot_user_fk;
ALTER TABLE zulip.zerver_onboardingstep RENAME CONSTRAINT zerver_onboardingstep_pkey TO zerver_userhotspot_pkey;
ALTER INDEX zulip.zerver_onboardingstep_user_id_3ced3a3a RENAME TO legacy_hotspot_user_idx;
ALTER SEQUENCE zulip.zerver_onboardingstep_id_seq RENAME TO zerver_userhotspot_id_seq;
ALTER TABLE zulip.zerver_onboardingstep RENAME TO zerver_userhotspot;
UPDATE zulip.django_content_type SET model='userhotspot'
WHERE app_label='zerver' AND model='onboardingstep';
