DELETE FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0487' AND '0490';
ALTER TABLE zulip.zerver_realm DROP COLUMN can_access_all_users_group_id;
UPDATE zulip.zerver_userprofile AS profile
SET desktop_icon_count_display=2 FROM zulip.zerver_realm AS realm
WHERE profile.realm_id=realm.id AND realm.string_id='' AND lower(profile.delivery_email::text)='owner@example.test';
UPDATE zulip.zerver_realmuserdefault AS settings SET desktop_icon_count_display=3
FROM zulip.zerver_realm AS realm WHERE settings.realm_id=realm.id AND realm.string_id='';
