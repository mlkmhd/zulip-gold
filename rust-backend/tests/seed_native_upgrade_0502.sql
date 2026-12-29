DELETE FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0503' AND '0504';
ALTER TABLE zulip.zerver_realm DROP COLUMN zulip_update_announcements_level;
ALTER TABLE zulip.zerver_customprofilefield DROP COLUMN required;
