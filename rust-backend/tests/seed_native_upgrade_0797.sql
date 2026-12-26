-- Apply only to a disposable database at 0798 before testing data upgrades.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;
CREATE EXTENSION pgcrypto WITH SCHEMA zulip;
ALTER TABLE zerver_userprofile ADD COLUMN recipient_id integer UNIQUE
    REFERENCES zerver_recipient (id) DEFERRABLE INITIALLY DEFERRED;

DO $seed$
DECLARE
    owner zerver_userprofile;
    peer integer;
    owner_personal integer;
    peer_personal integer;
    orphan_personal integer;
    retained_group bigint;
    retained_recipient integer;
    client integer;
    message integer;
    orphan_message integer;
    archive bigint;
BEGIN
    SELECT * INTO STRICT owner FROM zerver_userprofile
    WHERE role = 100 AND is_active AND NOT is_bot ORDER BY id LIMIT 1;
    INSERT INTO zerver_userprofile
    SELECT * FROM jsonb_populate_record(NULL::zerver_userprofile, to_jsonb(owner) ||
        jsonb_build_object('id', nextval('zerver_userprofile_id_seq'), 'uuid', gen_random_uuid(),
            'email', 'peer-0797@example.test', 'delivery_email', 'peer-0797@example.test',
            'api_key', md5('native migration fixture peer'), 'full_name', 'Upgrade fixture peer',
            'role', 400, 'is_active', false))
    RETURNING id INTO peer;
    INSERT INTO zerver_recipient (type, type_id) VALUES (1, owner.id) RETURNING id INTO owner_personal;
    INSERT INTO zerver_recipient (type, type_id) VALUES (1, peer) RETURNING id INTO peer_personal;
    INSERT INTO zerver_recipient (type, type_id) VALUES (1, -797) RETURNING id INTO orphan_personal;
    UPDATE zerver_userprofile SET recipient_id = owner_personal WHERE id = owner.id;
    UPDATE zerver_userprofile SET recipient_id = peer_personal WHERE id = peer;

    INSERT INTO zerver_huddle (huddle_hash, group_size)
    VALUES (encode(digest(least(owner.id, peer) || ',' || greatest(owner.id, peer), 'sha1'), 'hex'), 2)
    RETURNING id INTO retained_group;
    INSERT INTO zerver_recipient (type, type_id) VALUES (3, retained_group) RETURNING id INTO retained_recipient;
    UPDATE zerver_huddle SET recipient_id = retained_recipient WHERE id = retained_group;
    INSERT INTO zerver_subscription (recipient_id, user_profile_id, active, is_user_active, is_muted, color, pin_to_top)
    VALUES (retained_recipient, owner.id, true, true, true, '#079700', false),
           (retained_recipient, peer, true, false, false, '#c2c2c2', false),
           (owner_personal, owner.id, true, true, false, '#c2c2c2', false);

    INSERT INTO zerver_client (name) VALUES ('upgrade-0797-fixture') RETURNING id INTO client;
    INSERT INTO zerver_message (realm_id, sender_id, recipient_id, sending_client_id, subject, content,
        rendered_content, rendered_content_version, date_sent, has_attachment, has_image, has_link, is_channel_message)
    VALUES (owner.realm_id, owner.id, owner_personal, client, 'Upgrade 0797 fixture', 'preserve self',
            '<p>Fixture</p>', 1, now(), false, false, false, false)
    RETURNING id INTO message;
    -- Older personal messages already have the is_private UserMessage flag.
    INSERT INTO zerver_usermessage (message_id, user_profile_id, flags) VALUES (message, owner.id, 2049);
    INSERT INTO zerver_message (realm_id, sender_id, recipient_id, sending_client_id, subject, content,
        rendered_content, rendered_content_version, date_sent, has_attachment, has_image, has_link, is_channel_message)
    VALUES (owner.realm_id, peer, owner_personal, client, 'Upgrade 0797 fixture', 'preserve incoming',
            '<p>Fixture</p>', 1, now(), false, false, false, false),
           (owner.realm_id, owner.id, peer_personal, client, 'Upgrade 0797 fixture', 'preserve outgoing',
            '<p>Fixture</p>', 1, now(), false, false, false, false);
    INSERT INTO zerver_message (realm_id, sender_id, recipient_id, sending_client_id, subject, content,
        rendered_content, rendered_content_version, date_sent, has_attachment, has_image, has_link, is_channel_message)
    VALUES (owner.realm_id, owner.id, orphan_personal, client, 'Upgrade 0797 fixture', 'remove orphan live',
            '<p>Fixture</p>', 1, now(), false, false, false, false)
    RETURNING id INTO orphan_message;
    INSERT INTO zerver_usermessage (message_id, user_profile_id, flags) VALUES (orphan_message, owner.id, 2049);

    INSERT INTO zerver_archivetransaction (timestamp, restored, type, realm_id, protect_from_deletion)
    VALUES (now(), false, 1, owner.realm_id, false) RETURNING id INTO archive;
    INSERT INTO zerver_archivedmessage (realm_id, sender_id, recipient_id, sending_client_id, subject,
        content, date_sent, has_attachment, has_image, has_link, is_channel_message, archive_transaction_id)
    VALUES (owner.realm_id, owner.id, peer_personal, client, 'Upgrade 0797 fixture', 'preserve archived',
            now(), false, false, false, false, archive),
           (owner.realm_id, owner.id, orphan_personal, client, 'Upgrade 0797 fixture', 'remove orphan archived',
            now(), false, false, false, false, archive);
    INSERT INTO zerver_archivedusermessage (message_id, user_profile_id, flags)
    SELECT id, owner.id, 1 FROM zerver_archivedmessage
    WHERE sending_client_id = client AND recipient_id = orphan_personal;
    INSERT INTO zerver_scheduledmessage (subject, content, rendered_content, scheduled_timestamp,
        read_by_sender, delivered, has_attachment, failed, delivery_type, delivered_message_id,
        realm_id, recipient_id, sender_id, sending_client_id, request_timestamp)
    VALUES ('Upgrade 0797 fixture', 'preserve scheduled', '<p>Fixture</p>', now(),
            true, false, false, false, 1, NULL, owner.realm_id, peer_personal, owner.id, client, now()),
           ('Upgrade 0797 fixture', 'remove orphan scheduled', '<p>Fixture</p>', now(),
            true, true, false, false, 1, orphan_message, owner.realm_id, retained_recipient, owner.id, client, now());
    INSERT INTO zerver_draft (recipient_id, user_profile_id, topic, content, last_edit_time)
    VALUES (peer_personal, owner.id, 'Upgrade 0797 fixture', 'preserve draft', now()),
           (orphan_personal, owner.id, 'Upgrade 0797 fixture', 'retain orphan draft', now());

    DELETE FROM django_migrations WHERE app = 'zerver'
    AND name = '0798_remove_userprofile_recipient_and_personal_recipients';
END
$seed$;
DROP EXTENSION pgcrypto;
COMMIT;
