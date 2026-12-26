-- Recreate the 0803 columns and indexes in a disposable copy of the native
-- fixture after seed_native_messaging_read.sql has populated its channels.
BEGIN;
DO $seed$
DECLARE
    owner zulip.zerver_userprofile;
    former integer;
    inactive integer;
    guest integer;
    public_channel zulip.zerver_stream;
    private_channel zulip.zerver_stream;
    used_group bigint;
    unused_group bigint;
    owner_group bigint;
BEGIN
    SELECT p.* INTO STRICT owner
    FROM zulip.zerver_userprofile AS p
    JOIN zulip.zerver_realm AS r ON r.id = p.realm_id
    WHERE r.string_id = '' AND p.role = 100 AND p.is_active AND NOT p.is_bot;
    SELECT * INTO STRICT public_channel FROM zulip.zerver_stream
    WHERE realm_id = owner.realm_id AND name = 'general';
    SELECT * INTO STRICT private_channel FROM zulip.zerver_stream
    WHERE realm_id = owner.realm_id AND name = 'native private fixture';
    SELECT usergroup_ptr_id INTO STRICT owner_group FROM zulip.zerver_namedusergroup
    WHERE realm_id = owner.realm_id AND name = 'role:owners';

    INSERT INTO zulip.zerver_userprofile
    SELECT * FROM jsonb_populate_record(NULL::zulip.zerver_userprofile, to_jsonb(owner) ||
        jsonb_build_object('id', nextval('zulip.zerver_userprofile_id_seq'),
            'uuid', gen_random_uuid(), 'email', 'former@HTTPS://example.test',
            'delivery_email', 'former@example.test', 'api_key', repeat('a', 32),
            'full_name', 'Former test user', 'is_active', false))
    RETURNING id INTO former;
    INSERT INTO zulip.zerver_userprofile
    SELECT * FROM jsonb_populate_record(NULL::zulip.zerver_userprofile, to_jsonb(owner) ||
        jsonb_build_object('id', nextval('zulip.zerver_userprofile_id_seq'),
            'uuid', gen_random_uuid(), 'email', 'inactive@example.test',
            'delivery_email', 'inactive@example.test', 'api_key', repeat('b', 32),
            'full_name', 'Inactive test user', 'is_active', false))
    RETURNING id INTO inactive;
    INSERT INTO zulip.zerver_userprofile
    SELECT * FROM jsonb_populate_record(NULL::zulip.zerver_userprofile, to_jsonb(owner) ||
        jsonb_build_object('id', nextval('zulip.zerver_userprofile_id_seq'),
            'uuid', gen_random_uuid(), 'email', 'guest@example.test',
            'delivery_email', 'guest@example.test', 'api_key', repeat('c', 32),
            'full_name', 'Guest test user', 'role', 600))
    RETURNING id INTO guest;

    INSERT INTO zulip.zerver_realmauditlog
        (realm_id, modified_user_id, event_type, event_time, backfilled, extra_data)
    VALUES (owner.realm_id, former, 103, now(), false, '{}'),
           (owner.realm_id, former, 104, now(), false, '{}'),
           (owner.realm_id, inactive, 103, now(), false, '{}');

    INSERT INTO zulip.zerver_usergroup (realm_id) VALUES (owner.realm_id) RETURNING id INTO used_group;
    INSERT INTO zulip.zerver_usergroup (realm_id) VALUES (owner.realm_id) RETURNING id INTO unused_group;
    UPDATE zulip.zerver_stream
    SET can_subscribe_group_id = used_group
    WHERE id = private_channel.id;
    INSERT INTO zulip.zerver_groupgroupmembership (supergroup_id, subgroup_id)
    VALUES (used_group, owner_group), (unused_group, owner_group);
    INSERT INTO zulip.zerver_usergroupmembership (user_group_id, user_profile_id)
    VALUES (unused_group, owner.id), (used_group, guest);
    INSERT INTO zulip.zerver_usertopic
        (user_profile_id, stream_id, recipient_id, topic_name, visibility_policy, last_updated)
    VALUES (owner.id, private_channel.id, private_channel.recipient_id, 'retain recursive access', 1, now()),
           (former, private_channel.id, private_channel.recipient_id, 'remove missing access', 1, now()),
           (guest, private_channel.id, private_channel.recipient_id, 'remove guest group access', 1, now()),
           (guest, public_channel.id, public_channel.recipient_id, 'remove guest without subscription', 1, now()),
           (former, public_channel.id, public_channel.recipient_id, 'retain public access', 1, now());
END
$seed$;
SET CONSTRAINTS ALL IMMEDIATE;

DROP INDEX zulip.zerver_usertopic_user_visibility_recipient_idx,
    zulip.zerver_message_realm_upper_subject,
    zulip.zerver_message_realm_recipient_upper_subject,
    zulip.zerver_message_realm_recipient_subject,
    zulip.zerver_message_realm_id;
CREATE INDEX zerver_message_realm_upper_subject ON zulip.zerver_message
    (realm_id, upper(subject), id DESC NULLS LAST) WHERE is_channel_message;
CREATE INDEX zerver_message_realm_recipient_upper_subject ON zulip.zerver_message
    (realm_id, recipient_id, upper(subject), id DESC NULLS LAST) WHERE is_channel_message;
CREATE INDEX zerver_message_realm_recipient_subject ON zulip.zerver_message
    (realm_id, recipient_id, subject, id DESC NULLS LAST) WHERE is_channel_message;
CREATE INDEX zerver_message_realm_id ON zulip.zerver_message (realm_id, id DESC NULLS LAST);
ALTER TABLE zulip.zerver_stream DROP COLUMN default_push_notifications, DROP COLUMN icon_key;
ALTER TABLE zulip.zerver_realm DROP COLUMN enable_reaction_notifications, DROP COLUMN expire_saved_messages;
ALTER TABLE zulip.zerver_userprofile DROP COLUMN web_ui_version, DROP COLUMN web_calendar,
    DROP COLUMN web_font, DROP COLUMN web_left_sidebar_show_avatars;
ALTER TABLE zulip.zerver_preregistrationuser ALTER COLUMN external_auth_id TYPE varchar(255),
    ALTER COLUMN external_auth_method_name TYPE varchar(100);
DELETE FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0804' AND '0822';
COMMIT;
