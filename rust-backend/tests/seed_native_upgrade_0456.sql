DELETE FROM zulip.django_migrations WHERE app='zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0457' AND '0458';
-- The newer template contains group audit events that require this field.
DELETE FROM zulip.zerver_realmauditlog WHERE modified_user_group_id IS NOT NULL;
ALTER TABLE zulip.zerver_realmauditlog DROP COLUMN modified_user_group_id;

INSERT INTO zulip.zerver_scheduledmessagenotificationemail
    (trigger, scheduled_timestamp, message_id, user_profile_id)
SELECT fixture.trigger, statement_timestamp(), queued.message_id, queued.user_profile_id
FROM (SELECT message_id, user_profile_id FROM zulip.zerver_scheduledmessagenotificationemail
      WHERE trigger = 'private_message' ORDER BY id LIMIT 1) AS queued
CROSS JOIN (VALUES ('wildcard_mentioned'), ('followed_topic_wildcard_mentioned')) AS fixture(trigger);
