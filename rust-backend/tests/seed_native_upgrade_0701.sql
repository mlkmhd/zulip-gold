-- Apply only to a disposable database at 0709.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;

ALTER TABLE zerver_stream DROP COLUMN folder_id, DROP COLUMN subscriber_count;
ALTER TABLE zerver_realmauditlog DROP COLUMN modified_channel_folder_id;
DROP TABLE zerver_navigationview, zerver_channelfolder;
ALTER TABLE zerver_realmuserdefault DROP COLUMN resolved_topic_notice_auto_read_policy;
ALTER TABLE zerver_userprofile DROP COLUMN resolved_topic_notice_auto_read_policy;

DELETE FROM auth_permission WHERE content_type_id IN (
    SELECT id FROM django_content_type WHERE app_label = 'zerver' AND model IN ('channelfolder', 'navigationview')
);
DELETE FROM django_content_type WHERE app_label = 'zerver' AND model IN ('channelfolder', 'navigationview');

DELETE FROM django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0702' AND '0709';

WITH legacy_client AS (
    INSERT INTO zerver_client (name) VALUES ('populate_db') RETURNING id
)
UPDATE zerver_message SET sending_client_id = legacy_client.id
FROM legacy_client WHERE content = 'Preserve channel topic';

WITH inactive_membership AS (
    SELECT subscription.id FROM zerver_subscription AS subscription
    JOIN zerver_recipient AS recipient ON recipient.id = subscription.recipient_id
    WHERE recipient.type = 2 AND subscription.active AND subscription.is_user_active
    ORDER BY subscription.id LIMIT 1
)
UPDATE zerver_subscription SET is_user_active = false
FROM inactive_membership WHERE zerver_subscription.id = inactive_membership.id;

COMMIT;
