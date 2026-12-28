use std::{collections::HashMap, error::Error};
#[cfg(feature = "activity-worker")]
use std::{future::Future, path::Path};

use futures_lite::StreamExt;
#[cfg(feature = "activity-worker")]
use serde::Deserialize;
use tokio_postgres::{Client, GenericClient, IsolationLevel, types::ToSql};

use crate::user_profile_cache::{Manifest, profile_keys};
#[cfg(feature = "activity-worker")]
use crate::{postgres_connection, queue_worker};

#[cfg(feature = "activity-worker")]
const QUEUE: &str = "soft_reactivation";
const SUBSCRIPTION_DEACTIVATED: i16 = 303;
const BATCH_SIZE: usize = 10000;

type ReactivationError = Box<dyn Error + Send + Sync>;

#[cfg(feature = "activity-worker")]
#[derive(Deserialize)]
struct Delivery {
    user_profile_id: i32,
}

struct Change {
    last_message: Option<i32>,
    subscribed: bool,
}

fn watermark(change: &Change) -> Result<i32, ReactivationError> {
    change
        .last_message
        .ok_or_else(|| "Missing subscription audit message ID".into())
}

fn visible_messages(
    messages: &[i32],
    history: &[Change],
    output: &mut Vec<i32>,
) -> Result<(), ReactivationError> {
    let mut remaining = messages;
    let mut emitted = 0usize;
    for change in history {
        if remaining.is_empty() {
            break;
        }
        let last = watermark(change)?;
        let boundary = remaining.partition_point(|&message| message <= last);
        if change.subscribed {
            remaining = &remaining[boundary..];
            emitted = emitted.saturating_sub(boundary);
        } else if boundary > emitted {
            output.extend_from_slice(&remaining[emitted..boundary]);
            emitted = boundary;
        }
    }
    if history.last().is_some_and(|change| change.subscribed) {
        output.extend_from_slice(&remaining[emitted..]);
    }
    Ok(())
}

async fn missing_messages(
    database: &mut Client,
    user: i32,
) -> Result<Option<Vec<i32>>, ReactivationError> {
    // Keep subscription history and the messages it describes in one snapshot.
    let tx = database
        .build_transaction()
        .read_only(true)
        .isolation_level(IsolationLevel::RepeatableRead)
        .start()
        .await?;
    let Some(profile) = tx
        .query_opt(
            "SELECT realm_id, last_active_message_id FROM zulip.zerver_userprofile
             WHERE id = $1 AND long_term_idle",
            &[&user],
        )
        .await?
    else {
        return Ok(None);
    };
    let realm: i32 = profile.try_get("realm_id")?;
    let last_active: i32 = profile.try_get("last_active_message_id")?;
    let subscriptions = tx
        .query(
            "SELECT r.type_id::bigint, r.id FROM zulip.zerver_subscription AS s
             JOIN zulip.zerver_recipient AS r ON r.id = s.recipient_id
             WHERE s.user_profile_id = $1 AND r.type = 2",
            &[&user],
        )
        .await?
        .iter()
        .map(|row| Ok((row.try_get::<_, i64>(0)?, row.try_get::<_, i32>(1)?)))
        .collect::<Result<Vec<_>, tokio_postgres::Error>>()?;
    let streams: Vec<_> = subscriptions.iter().map(|&(stream, _)| stream).collect();
    let mut history: HashMap<i64, Vec<Change>> = HashMap::new();
    for row in tx
        .query(
            "SELECT modified_stream_id, event_type, event_last_message_id
             FROM zulip.zerver_realmauditlog
             WHERE modified_user_id = $1 AND modified_stream_id = ANY($2::bigint[])
               AND event_type IN (301, 302, 303)
             ORDER BY event_last_message_id, id",
            &[&user, &streams],
        )
        .await?
    {
        history.entry(row.try_get(0)?).or_default().push(Change {
            subscribed: row.try_get::<_, i16>(1)? != SUBSCRIPTION_DEACTIVATED,
            last_message: row.try_get(2)?,
        });
    }
    let mut recipients = Vec::new();
    for (stream, recipient) in subscriptions {
        let last_change = history
            .get(&stream)
            .and_then(|history| history.last())
            .ok_or("Missing subscription history")?;
        if last_change.subscribed || watermark(last_change)? > last_active {
            recipients.push(recipient);
        }
    }

    let mut messages: HashMap<i64, Vec<i32>> = HashMap::new();
    let parameters: [&(dyn ToSql + Sync); 4] = [&user, &realm, &recipients, &last_active];
    let rows = tx
        .query_raw(
            "SELECT m.id, r.type_id::bigint FROM zulip.zerver_message AS m
             JOIN zulip.zerver_recipient AS r ON r.id = m.recipient_id
             WHERE m.realm_id = $2 AND m.recipient_id = ANY($3::integer[]) AND m.id > $4
               AND NOT EXISTS (
                   SELECT 1 FROM zulip.zerver_usermessage AS um
                   WHERE um.user_profile_id = $1 AND um.message_id = m.id
               ) ORDER BY m.id",
            parameters,
        )
        .await?;
    tokio::pin!(rows);
    while let Some(row) = rows.next().await {
        let row = row?;
        messages
            .entry(row.try_get(1)?)
            .or_default()
            .push(row.try_get(0)?);
    }
    let mut missing = Vec::new();
    for (stream, messages) in messages {
        visible_messages(&messages, &history[&stream], &mut missing)?;
    }
    missing.sort_unstable();
    missing.dedup();
    tx.commit().await?;
    Ok(Some(missing))
}

pub(crate) async fn replay_missing(
    database: &mut Client,
    user: i32,
) -> Result<bool, ReactivationError> {
    let Some(missing) = missing_messages(database, user).await? else {
        return Ok(false);
    };
    for batch in missing.chunks(BATCH_SIZE) {
        let tx = database.transaction().await?;
        let Some(profile) = tx
            .query_opt(
                "SELECT last_active_message_id FROM zulip.zerver_userprofile
                 WHERE id = $1 AND long_term_idle FOR NO KEY UPDATE",
                &[&user],
            )
            .await?
        else {
            return Ok(false);
        };
        let checkpoint: i32 = profile.try_get(0)?;
        let batch = &batch[batch.partition_point(|&message| message <= checkpoint)..];
        if let Some(last) = batch.last() {
            tx.execute(
                "INSERT INTO zulip.zerver_usermessage (user_profile_id, message_id, flags)
                 SELECT $1::integer, message_id, 0 FROM unnest($2::integer[]) AS messages(message_id)
                 ORDER BY message_id ON CONFLICT DO NOTHING",
                &[&user, &batch],
            )
            .await?;
            tx.execute(
                "UPDATE zulip.zerver_userprofile SET last_active_message_id = $2 WHERE id = $1",
                &[&user, last],
            )
            .await?;
        }
        tx.commit().await?;
    }
    Ok(true)
}

async fn reactivate(database: &mut Client, user: i32) -> Result<(), ReactivationError> {
    if !replay_missing(database, user).await? {
        return Ok(());
    }
    let tx = database.transaction().await?;
    if let Some(profile) = tx
        .query_opt(
            "UPDATE zulip.zerver_userprofile SET long_term_idle = false
             WHERE id = $1 AND long_term_idle RETURNING realm_id",
            &[&user],
        )
        .await?
    {
        let realm: i32 = profile.try_get("realm_id")?;
        tx.execute(
            "INSERT INTO zulip.zerver_realmauditlog
             (realm_id, modified_user_id, event_type, event_time, backfilled, extra_data)
             VALUES ($1, $2, 120, clock_timestamp(), false, '{}'::jsonb)",
            &[&realm, &user],
        )
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

pub(crate) async fn invalidate_profile(
    database: &(impl GenericClient + Sync),
    cache: &Manifest,
    user: i32,
) -> Result<(), ReactivationError> {
    // A redelivery after commit must still invalidate the cache before acknowledgment.
    let Some(profile) = database
        .query_opt(
            "SELECT realm_id, email, delivery_email, api_key, is_bot FROM zulip.zerver_userprofile
             WHERE id = $1",
            &[&user],
        )
        .await?
    else {
        return Ok(());
    };
    let realm: i32 = profile.try_get("realm_id")?;
    let email: &str = profile.try_get("email")?;
    let mut suffixes = profile_keys(
        user,
        realm,
        email,
        profile.try_get("delivery_email")?,
        profile.try_get("api_key")?,
    );
    suffixes.push(format!("realm_user_dicts:{realm}"));
    if profile.try_get::<_, bool>("is_bot")?
        && let Some(keys) = cache.bot_cache_keys(email)
    {
        suffixes.extend(keys);
    }
    cache.invalidate_suffixes(&suffixes).await?;
    Ok(())
}

pub(crate) async fn catch_up(
    database: &mut Client,
    cache: &Manifest,
    user: i32,
) -> Result<(), ReactivationError> {
    reactivate(database, user).await?;
    invalidate_profile(database, cache, user).await
}

#[cfg(feature = "activity-worker")]
pub async fn run(
    dsn: &str,
    broker: &str,
    cache_manifest: &Path,
    shutdown: impl Future<Output = ()>,
) -> Result<(), Box<dyn Error>> {
    let cache = Manifest::load(cache_manifest)?;
    let mut config = postgres_connection::local_config(dsn, "zulip-soft-reactivation-worker")?;
    config.application_name("zulip-soft-reactivation-worker");
    let mut database = postgres_connection::open(&config, false).await?;
    // Historical catch-up can be long. Use the database's configured timeout
    // for this worker, as Django does for its dedicated queue.
    database.batch_execute("RESET statement_timeout").await?;
    queue_worker::consume(broker, QUEUE, 1, shutdown, async |batch| {
        let delivery: Delivery = serde_json::from_slice(&batch[0].data)?;
        let user = delivery.user_profile_id;
        catch_up(&mut database, &cache, user)
            .await
            .map_err(|error| error as Box<dyn Error>)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retains_intervals_and_uses_audit_order_at_equal_message_ids() {
        let mut output = Vec::new();
        let history: Vec<_> = [
            (1, true),
            (3, false),
            (4, false),
            (4, true),
            (4, false),
            (6, true),
        ]
        .map(|(last, subscribed)| Change {
            last_message: Some(last),
            subscribed,
        })
        .into_iter()
        .collect();
        visible_messages(&[1, 2, 3, 4, 5, 6, 7, 8], &history, &mut output).unwrap();
        assert_eq!(output, [2, 3, 4, 7, 8]);
    }
}
