DELETE FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0469' AND '0471';
ALTER TABLE zulip.zerver_realm DROP COLUMN create_multiuse_invite_group_id;
