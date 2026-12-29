DELETE FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0532' AND '0535';
ALTER TABLE zulip.zerver_realm DROP COLUMN can_create_public_channel_group_id,
    ADD COLUMN create_public_stream_policy smallint NOT NULL DEFAULT 1
    CHECK (create_public_stream_policy >= 0);
ALTER TABLE zulip.zerver_realm ALTER COLUMN create_public_stream_policy DROP DEFAULT;
UPDATE zulip.zerver_realm
SET create_private_stream_policy = CASE WHEN string_id = '' THEN 1 ELSE create_private_stream_policy END,
    create_public_stream_policy = CASE
        WHEN string_id = '' THEN 7 WHEN string_id = 'upgrade-0792-peer' THEN 2
        WHEN string_id = 'system-test' THEN 3 ELSE 4 END;
