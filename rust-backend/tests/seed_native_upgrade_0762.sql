-- Apply only to a disposable database at 0769.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;

ALTER TABLE zerver_stream DROP COLUMN can_create_topic_group_id;
ALTER TABLE zerver_userprofile DROP COLUMN third_party_api_state, ADD COLUMN zoom_token jsonb;
ALTER TABLE zerver_realmauditlog DROP COLUMN scrubbed;

DO $seed$
DECLARE
    owner zerver_userprofile;
    peer_realm integer;
BEGIN
    SELECT * INTO STRICT owner FROM zerver_userprofile
    WHERE role = 100 AND is_active AND NOT is_bot ORDER BY id LIMIT 1;
    SELECT id INTO STRICT peer_realm FROM zerver_realm WHERE string_id = 'upgrade-0792-peer';

    UPDATE zerver_realm SET giphy_rating = 5 WHERE id = owner.realm_id;
    UPDATE zerver_realm SET giphy_rating = 1 WHERE id = peer_realm;
    UPDATE zerver_userprofile SET zoom_token = '{"access_token":"synthetic-value"}' WHERE id = owner.id;
    UPDATE zerver_userprofile SET zoom_token = 'null' WHERE delivery_email = 'peer-0792@example.test';

    INSERT INTO zerver_customprofilefield
        (realm_id, name, field_type, field_data, hint, "order", display_in_profile_summary, required)
    VALUES (peer_realm, 'Twitter username', 7, '{"subtype":"twitter"}', 'upgrade 0762', 761, false, false),
           (owner.realm_id, 'Other Twitter username', 7, '{"subtype":"twitter"}', 'upgrade 0762', 762, false, false);

    DELETE FROM django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0763' AND '0769';
END
$seed$;
COMMIT;
