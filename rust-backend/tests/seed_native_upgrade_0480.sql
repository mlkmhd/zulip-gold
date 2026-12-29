DELETE FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0481' AND '0483';
ALTER TABLE zulip.zerver_realm ALTER COLUMN uuid DROP NOT NULL, ALTER COLUMN uuid_owner_secret DROP NOT NULL;
UPDATE zulip.zerver_realm SET uuid='5b2234c4-6df1-4673-9a6d-20ce5637943f',
    uuid_owner_secret='zuliprealm_abcdefghijklmnopqrstuvwx12345678' WHERE string_id='';

ALTER TABLE zulip.zerver_realmuserdefault RENAME COLUMN web_escape_navigates_to_home_view TO escape_navigates_to_default_view;
ALTER TABLE zulip.zerver_realmuserdefault RENAME COLUMN web_home_view TO default_view;
ALTER TABLE zulip.zerver_userprofile RENAME COLUMN web_escape_navigates_to_home_view TO escape_navigates_to_default_view;
ALTER TABLE zulip.zerver_userprofile RENAME COLUMN web_home_view TO default_view;

UPDATE zulip.zerver_realmuserdefault AS settings
SET automatically_follow_topics_policy=0, automatically_unmute_topics_in_muted_streams_policy=0,
    default_view='inbox', escape_navigates_to_default_view=false
FROM zulip.zerver_realm AS realm WHERE realm.id=settings.realm_id AND realm.string_id='';
UPDATE zulip.zerver_userprofile AS profile
SET automatically_follow_topics_policy=0, automatically_unmute_topics_in_muted_streams_policy=0,
    default_view='inbox', escape_navigates_to_default_view=false
FROM zulip.zerver_realm AS realm WHERE realm.id=profile.realm_id AND realm.string_id=''
    AND lower(profile.delivery_email::text)='owner@example.test';
