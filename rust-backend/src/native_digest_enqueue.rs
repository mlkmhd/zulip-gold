//! Queue weekly digests for accounts that hide message content.

use std::collections::HashMap;

use tokio_postgres::{Client, Error};

use crate::message_catalogs::MessageCatalogs;

const ENQUEUE: &str = "
WITH settings AS MATERIALIZED (
    SELECT statement_timestamp() - interval '5 days' AS cutoff,
           least(date_trunc('day', statement_timestamp(), 'UTC'), statement_timestamp() - interval '12 hours') AS last_run
), eligible AS MATERIALIZED (
    SELECT u.id, u.role, u.default_language, r.name, r.message_content_allowed_in_email_notifications AS content_by_realm,
           u.message_content_in_email_notifications AS content_by_user
    FROM zulip.zerver_userprofile u JOIN zulip.zerver_realm r ON r.id = u.realm_id
    CROSS JOIN settings
    WHERE r.id = $1 AND NOT r.deactivated AND r.digest_emails_enabled
      AND r.digest_weekday = extract(isodow FROM statement_timestamp() AT TIME ZONE 'UTC') - 1
      AND u.is_active AND NOT u.is_bot AND u.enable_digest_emails
      AND EXISTS (SELECT FROM unnest($3::text[]) language(code)
          WHERE u.default_language = language.code OR starts_with(u.default_language, language.code || '-'))
      AND NOT (r.message_content_allowed_in_email_notifications AND u.message_content_in_email_notifications)
      AND NOT EXISTS (SELECT 1 FROM zulip.zerver_useractivityinterval activity
          WHERE activity.user_profile_id = u.id AND activity.\"end\" > settings.cutoff)
      AND NOT EXISTS (SELECT 1 FROM zulip.zerver_realmauditlog audit WHERE audit.realm_id = r.id
          AND audit.event_type = 133 AND audit.modified_user_id = u.id AND audit.event_time >= settings.last_run)
    ORDER BY u.id FOR NO KEY UPDATE OF u SKIP LOCKED
), channel_counts AS MATERIALIZED (
    SELECT count(*) FILTER (WHERE NOT channel.invite_only) AS ordinary,
           count(*) FILTER (WHERE channel.is_web_public) AS spectator
    FROM zulip.zerver_stream channel CROSS JOIN settings
    WHERE channel.realm_id = $1 AND NOT channel.deactivated AND channel.date_created > settings.cutoff
), earliest AS MATERIALIZED (
    SELECT message.id FROM zulip.zerver_message message CROSS JOIN settings
    WHERE message.realm_id = $1 AND message.date_sent >= settings.cutoff ORDER BY message.date_sent LIMIT 1
), traffic AS MATERIALIZED (
    SELECT eligible.*,
           CASE WHEN eligible.role = 600 THEN channel_counts.spectator ELSE channel_counts.ordinary END AS channels,
           (SELECT count(*) FROM zulip.zerver_usermessage receipt
              JOIN earliest ON receipt.message_id >= earliest.id
              JOIN zulip.zerver_message message ON message.id = receipt.message_id AND message.realm_id = $1
              JOIN zulip.zerver_userprofile sender ON sender.id = message.sender_id AND NOT sender.is_bot
             WHERE receipt.user_profile_id = eligible.id) AS messages
    FROM eligible CROSS JOIN channel_counts
), ready AS MATERIALIZED (
    SELECT *, left(replace(gen_random_uuid()::text || gen_random_uuid()::text, '-', ''), 40) AS token
    FROM traffic WHERE channels > 0 OR messages > 0
), confirmations AS (
    INSERT INTO zulip.confirmation_confirmation (object_id, date_sent, confirmation_key, content_type_id, type, realm_id)
    SELECT ready.id, statement_timestamp(), ready.token, kind.id, 4, $1 FROM ready
    JOIN zulip.django_content_type kind ON (kind.app_label, kind.model) = ('zerver', 'userprofile')
    RETURNING object_id, confirmation_key
), scheduled AS (
    INSERT INTO zulip.zerver_scheduledemail (realm_id, scheduled_timestamp, type, data)
    SELECT $1, statement_timestamp(), 2, jsonb_build_object(
        'template_prefix', 'zerver/emails/digest', 'language', ready.default_language,
        'context', jsonb_build_object('realm_name', ready.name, 'realm_url', $2::text,
            'recipient_id', ready.id, 'show_message_content', false,
            'message_content_disabled_by_realm', NOT ready.content_by_realm,
            'message_content_disabled_by_user', NOT ready.content_by_user,
            'new_messages_count', ready.messages, 'new_streams_count', ready.channels,
            'unsubscribe_link', $2::text || '/accounts/unsubscribe/digest/' || confirmation.confirmation_key))::text
    FROM ready JOIN confirmations confirmation ON confirmation.object_id = ready.id
    RETURNING id, (data::jsonb->'context'->>'recipient_id')::integer AS recipient
), recipients AS (
    INSERT INTO zulip.zerver_scheduledemail_users (scheduledemail_id, userprofile_id)
    SELECT id, recipient FROM scheduled RETURNING userprofile_id
)
INSERT INTO zulip.zerver_realmauditlog
    (realm_id, modified_user_id, event_type, event_time, event_last_message_id, extra_data, backfilled)
SELECT $1, userprofile_id, 133, statement_timestamp(),
       (SELECT max(id) FROM zulip.zerver_message), '{}', false
FROM recipients";

pub(crate) async fn enqueue(
    client: &mut Client,
    origins: &HashMap<i32, String>,
    catalogs: &MessageCatalogs,
) -> Result<(), Error> {
    let languages: Vec<_> = std::iter::once("en").chain(catalogs.languages()).collect();
    for (realm, origin) in origins {
        let tx = client.transaction().await?;
        let locked: bool = tx
            .query_one("SELECT pg_try_advisory_xact_lock(133, $1)", &[realm])
            .await?
            .try_get(0)?;
        if locked {
            // A new statement observes the audit rows committed by any earlier scheduler.
            tx.execute(ENQUEUE, &[realm, origin, &languages]).await?;
            crate::native_rich_digest_enqueue::enqueue(&tx, *realm, origin, catalogs, &languages)
                .await?;
        }
        tx.commit().await?;
    }
    Ok(())
}
