DELETE FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0510' AND '0511';
DROP INDEX zulip.zerver_realmauditlog_realm__event_type__event_time;
ALTER TABLE zulip.zerver_stream DROP COLUMN creator_id;

WITH fixture AS (
    SELECT profile.id AS owner, realm.id AS realm_id,
        (SELECT id FROM zulip.zerver_stream WHERE realm_id = realm.id AND name = 'general') AS with_actor,
        (SELECT id FROM zulip.zerver_stream WHERE realm_id = realm.id AND name <> 'general' ORDER BY id LIMIT 1) AS without_actor
    FROM zulip.zerver_userprofile AS profile
    JOIN zulip.zerver_realm AS realm ON realm.id = profile.realm_id
    WHERE realm.string_id = '' AND lower(profile.delivery_email::text) = 'owner@example.test'
)
SELECT owner, realm_id, with_actor, without_actor FROM fixture \gset

DELETE FROM zulip.zerver_realmauditlog
WHERE event_type = 601 AND modified_stream_id IN (:with_actor, :without_actor);
INSERT INTO zulip.zerver_realmauditlog
    (realm_id, event_time, event_type, backfilled, acting_user_id, modified_stream_id, extra_data)
VALUES
    (:realm_id, clock_timestamp(), 601, false, :owner, :with_actor, '{"fixture_0509":"creator"}'),
    (:realm_id, clock_timestamp(), 601, false, NULL, :without_actor, '{"fixture_0509":"no_actor"}');
