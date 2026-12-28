use std::time::{Duration, SystemTime};

use serde_json::json;
use tokio_postgres::Client;

use super::{ActivityConfig, activity::ActivityPublisher, channel_metadata};

const RECENT_ACTIVITY: Duration = Duration::from_secs(180 * 24 * 60 * 60);

macro_rules! without_recent_messages {
    () => {
        "NOT EXISTS (
            SELECT 1 FROM zulip.zerver_recipient AS recipient
            JOIN zulip.zerver_message AS message ON message.recipient_id = recipient.id
            WHERE recipient.type = 2 AND recipient.type_id = channel.id
                AND message.realm_id = channel.realm_id AND message.date_sent >= $1
        )"
    };
}

const CANDIDATES: &str = concat!(
    "SELECT channel.id FROM zulip.zerver_stream AS channel
     JOIN zulip.zerver_realm AS realm ON realm.id = channel.realm_id
     WHERE channel.is_recently_active AND NOT realm.deactivated AND ",
    without_recent_messages!(),
    " ORDER BY realm.id, channel.id"
);
const MARK_INACTIVE: &str = concat!(
    "UPDATE zulip.zerver_stream AS channel SET is_recently_active = false
     FROM zulip.zerver_realm AS realm
     WHERE channel.id = $2 AND channel.realm_id = realm.id
         AND channel.is_recently_active AND NOT realm.deactivated AND ",
    without_recent_messages!(),
    " RETURNING channel.realm_id, channel.name, channel.recipient_id,
         channel.invite_only, channel.is_web_public, channel.can_administer_channel_group_id,
         channel.can_add_subscribers_group_id, channel.can_subscribe_group_id"
);

pub(super) async fn reconcile(
    database: &mut Client,
    broker: ActivityConfig<'_>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let cutoff = SystemTime::now() - RECENT_ACTIVITY;
    let candidates = database.query(CANDIDATES, &[&cutoff]).await?;
    if candidates.is_empty() {
        return Ok(());
    }
    let activity =
        ActivityPublisher::connect(broker, true, false, false, None, None, (false, false))
            .await
            .map_err(|error| error.to_string())?;
    let mark = database.prepare(MARK_INACTIVE).await?;
    for candidate in candidates {
        let id: i64 = candidate.try_get(0)?;
        let transaction = database.transaction().await?;
        // Take a fresh read of messages after acquiring the channel lock.
        transaction
            .query_opt(
                "SELECT id FROM zulip.zerver_stream WHERE id = $1 FOR NO KEY UPDATE",
                &[&id],
            )
            .await?;
        let Some(channel) = transaction.query_opt(&mark, &[&cutoff, &id]).await? else {
            transaction.commit().await?;
            continue;
        };
        let realm = channel.try_get("realm_id")?;
        let recipients = channel_metadata::recipients(
            &transaction,
            realm,
            channel.try_get("recipient_id")?,
            channel.try_get("invite_only")?,
            channel.try_get("is_web_public")?,
            &[
                channel.try_get("can_administer_channel_group_id")?,
                channel.try_get("can_add_subscribers_group_id")?,
                channel.try_get("can_subscribe_group_id")?,
            ],
        )
        .await?;
        let name: &str = channel.try_get("name")?;
        transaction.commit().await?;
        activity
            .notify_event(
                realm,
                &recipients,
                json!({
                    "type": "stream",
                    "op": "update",
                    "property": "is_recently_active",
                    "value": false,
                    "stream_id": id,
                    "name": name,
                }),
            )
            .await?;
    }
    Ok(())
}
