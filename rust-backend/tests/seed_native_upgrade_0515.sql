DELETE FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0516' AND '0518';

WITH owner AS (
    SELECT account.id, account.realm_id FROM zulip.zerver_userprofile AS account
    JOIN zulip.zerver_realm AS realm ON realm.id = account.realm_id
    WHERE realm.string_id = '' AND lower(account.delivery_email::text) = 'owner@example.test'
), preregistrations AS (
    INSERT INTO zulip.zerver_preregistrationuser
        (email, full_name_validated, invited_at, realm_creation, password_required, status, invited_as, realm_id, referred_by_id)
    SELECT label || '-0515@example.test', false, clock_timestamp(), false, true, 0,
        400, owner.realm_id, CASE WHEN label <> 'public' THEN owner.id END
    FROM owner CROSS JOIN unnest(ARRAY['public', 'duplicate', 'orphan']) AS input(label)
    RETURNING id, realm_id, email
), stream AS (
    INSERT INTO zulip.zerver_preregistrationuser_streams (preregistrationuser_id, stream_id)
    SELECT preregistration.id, channel.id FROM preregistrations AS preregistration
    JOIN zulip.zerver_stream AS channel ON channel.realm_id = preregistration.realm_id AND channel.name = 'general'
    WHERE preregistration.email = 'orphan-0515@example.test'
)
INSERT INTO zulip.confirmation_confirmation (object_id, date_sent, confirmation_key, content_type_id, type, realm_id, expiry_date)
SELECT preregistration.id, clock_timestamp(), split_part(preregistration.email, '-', 1) || '-0515-fixture-' || version.id,
    kind.id, CASE WHEN preregistration.email = 'public-0515@example.test' THEN 1 ELSE 2 END,
    preregistration.realm_id, clock_timestamp() + interval '7 days'
FROM preregistrations AS preregistration
CROSS JOIN zulip.django_content_type AS kind CROSS JOIN generate_series(1, 2) AS version(id)
WHERE kind.app_label = 'zerver' AND kind.model = 'preregistrationuser'
    AND preregistration.email <> 'orphan-0515@example.test'
ORDER BY preregistration.id, version.id;
