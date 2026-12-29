DELETE FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0519' AND '0524';
ALTER TABLE zulip.zerver_archivetransaction DROP COLUMN restored_timestamp;
DROP INDEX zulip.zerver_attachment_realm_create_time;
ALTER TABLE zulip.zerver_multiuseinvite DROP COLUMN include_realm_default_subscriptions;
ALTER TABLE zulip.zerver_preregistrationuser DROP COLUMN include_realm_default_subscriptions;
ALTER TABLE zulip.zerver_userprofile ADD COLUMN onboarding_steps text NOT NULL DEFAULT '[]';
ALTER TABLE zulip.zerver_userprofile ALTER COLUMN onboarding_steps DROP DEFAULT;

WITH owner AS (
    SELECT account.id, account.realm_id FROM zulip.zerver_userprofile AS account
    JOIN zulip.zerver_realm AS realm ON realm.id = account.realm_id
    WHERE realm.string_id = '' AND lower(account.delivery_email::text) = 'owner@example.test'
), invite AS (
    INSERT INTO zulip.zerver_multiuseinvite (invited_as, status, referred_by_id, realm_id)
    SELECT 400, 0, id, realm_id FROM owner RETURNING id
), preregistrations AS (
    INSERT INTO zulip.zerver_preregistrationuser
        (email, full_name_validated, invited_at, realm_creation, password_required, status,
         invited_as, realm_id, referred_by_id, multiuse_invite_id)
    SELECT label || '-0518@example.test', false, clock_timestamp(), false, true, 0,
        400, owner.realm_id, CASE WHEN label = 'direct' THEN owner.id END,
        CASE WHEN label = 'reusable' THEN invite.id END
    FROM owner CROSS JOIN invite CROSS JOIN unnest(ARRAY['public', 'direct', 'reusable', 'subscribed']) AS input(label)
    RETURNING id, realm_id, email
)
INSERT INTO zulip.zerver_preregistrationuser_streams (preregistrationuser_id, stream_id)
SELECT preregistration.id, stream.id FROM preregistrations AS preregistration
JOIN zulip.zerver_stream AS stream ON stream.realm_id = preregistration.realm_id AND stream.name = 'general'
WHERE preregistration.email = 'subscribed-0518@example.test';
