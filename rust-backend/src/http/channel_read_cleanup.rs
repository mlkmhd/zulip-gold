use std::{error::Error, num::NonZeroU32, time::Duration};

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::queue_worker;

use super::{ActivityConfig, activity::ActivityPublisher, database::Database, message_read_write};

pub(super) const QUEUE: &str = "native_channel_read_cleanup";

#[derive(Deserialize, Serialize)]
pub(super) struct Job {
    pub realm: i32,
    pub user: i32,
    pub recipient: i32,
}

pub async fn run(dsn: &str, config: ActivityConfig<'_>, mobile_shards: Option<NonZeroU32>) {
    loop {
        if let Err(error) = consume(dsn, config, mobile_shards).await {
            eprintln!("Native channel read cleanup worker disconnected: {error}");
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

async fn consume(
    dsn: &str,
    config: ActivityConfig<'_>,
    mobile_shards: Option<NonZeroU32>,
) -> Result<(), Box<dyn Error>> {
    let database = Database::connect(dsn, false).await?;
    let publisher = ActivityPublisher::connect(
        config,
        true,
        false,
        false,
        mobile_shards,
        None,
        (false, false),
    )
    .await?;
    queue_worker::consume(
        config.url,
        QUEUE,
        1,
        std::future::pending(),
        async |batch| {
            for delivery in batch {
                let Ok(job) = serde_json::from_slice::<Job>(&delivery.data) else {
                    eprintln!("Ignoring malformed native channel read cleanup job");
                    continue;
                };
                process(&database, &publisher, mobile_shards, job).await?;
            }
            Ok(())
        },
    )
    .await
}

async fn process(
    database: &Database,
    publisher: &ActivityPublisher,
    mobile_shards: Option<NonZeroU32>,
    job: Job,
) -> Result<(), Box<dyn Error>> {
    let mut client = database.writer().await?;
    let transaction = client.transaction().await?;
    let rows = transaction
        .query(
            "SELECT own.message_id FROM zulip.zerver_usermessage AS own
         JOIN zulip.zerver_message AS message ON message.id=own.message_id
         JOIN zulip.zerver_userprofile AS actor ON actor.id=own.user_profile_id
         WHERE own.user_profile_id=$1 AND message.recipient_id=$2 AND actor.realm_id=$3
           AND message.realm_id=$3 AND message.is_channel_message AND (own.flags & 1)=0
         ORDER BY own.message_id FOR UPDATE OF own",
            &[&job.user, &job.recipient, &job.realm],
        )
        .await?;
    let ids = rows
        .iter()
        .map(|row| row.try_get(0))
        .collect::<Result<Vec<i32>, _>>()?;
    if ids.is_empty() {
        transaction.commit().await?;
        return Ok(());
    }
    let updates = message_read_write::mark_read(&transaction, job.user, job.realm, &ids).await?;
    transaction.commit().await?;
    drop(client);
    publisher
        .notify_event(job.realm, &[job.user], updates.event)
        .await
        .map_err(|error| error.to_string())?;
    if let Some(shards) = mobile_shards
        && !updates.push_message_ids.is_empty()
    {
        let queue = message_read_write::mobile_queue_name(job.user as u32 % shards, shards);
        publisher.publish(&queue, json!({
            "type": "remove", "user_profile_id": job.user, "message_ids": updates.push_message_ids,
        })).await.map_err(|error| error.to_string())?;
    }
    Ok(())
}
