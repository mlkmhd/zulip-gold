-- Apply only to a disposable database at 0750.
BEGIN;
SET LOCAL search_path = pg_catalog, zulip;

ALTER TABLE zerver_channelfolder DROP COLUMN "order";
ALTER TABLE zerver_scheduledmessage DROP COLUMN reminder_note;
ALTER TABLE zerver_realm DROP COLUMN welcome_message_custom_text;
ALTER TABLE zerver_multiuseinvite DROP COLUMN welcome_message_custom_text;
ALTER TABLE zerver_preregistrationuser DROP COLUMN welcome_message_custom_text;

INSERT INTO zerver_channelfolder
    (name, description, rendered_description, date_created, is_archived, realm_id)
SELECT fixture.name, '', '', now(), fixture.archived, r.id
FROM zerver_realm r
CROSS JOIN (VALUES
    (1, 'zeta-phase6-upgrade', false),
    (2, 'Alpha-phase6-upgrade', false),
    (3, 'beta-phase6-upgrade', true)
) AS fixture(position, name, archived)
ORDER BY r.id, fixture.position;

DELETE FROM django_migrations WHERE app = 'zerver'
AND substring(name FROM '^[0-9]{4}') BETWEEN '0748' AND '0750';
COMMIT;
