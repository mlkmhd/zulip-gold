use std::{error::Error, future::Future};

use serde::Deserialize;
use tokio_postgres::{Client, Error as DatabaseError, error::SqlState};

use crate::{postgres_connection, queue_worker};

const QUEUE: &str = "missedmessage_emails";

#[derive(Deserialize)]
struct Notification {
    user_profile_id: i32,
    message_id: i32,
    trigger: String,
    mentioned_user_group_id: Option<i64>,
}

async fn schedule(database: &mut Client, notice: Notification) -> Result<(), DatabaseError> {
    let tx = database.transaction().await?;
    // Serialize ingress with other deliveries and batching preference changes
    // for this user. The email delivery worker locks notification rows first.
    let Some(user) = tx
        .query_opt(
            "SELECT email_notifications_batching_period_seconds
             FROM zulip.zerver_userprofile WHERE id = $1 FOR NO KEY UPDATE",
            &[&notice.user_profile_id],
        )
        .await?
    else {
        return Ok(());
    };
    let delay: i32 = user.try_get(0)?;
    let insert = tx
        .execute(
            "INSERT INTO zulip.zerver_scheduledmessagenotificationemail
         (user_profile_id, message_id, trigger, mentioned_user_group_id, scheduled_timestamp)
         SELECT $1, $2, $3, $4, COALESCE(
             (SELECT scheduled_timestamp
              FROM zulip.zerver_scheduledmessagenotificationemail
              WHERE user_profile_id = $1 ORDER BY id LIMIT 1),
             clock_timestamp() + $5::integer * interval '1 second')
         WHERE EXISTS (SELECT 1 FROM zulip.zerver_message WHERE id = $2)
           AND ($4::bigint IS NULL OR EXISTS (
               SELECT 1 FROM zulip.zerver_namedusergroup WHERE usergroup_ptr_id = $4))
           AND NOT EXISTS (
               SELECT 1 FROM zulip.zerver_scheduledmessagenotificationemail
               WHERE user_profile_id = $1 AND message_id = $2 AND trigger = $3
                 AND mentioned_user_group_id IS NOT DISTINCT FROM $4
           )",
            &[
                &notice.user_profile_id,
                &notice.message_id,
                &notice.trigger,
                &notice.mentioned_user_group_id,
                &delay,
            ],
        )
        .await;
    let result = match insert {
        Ok(_) => tx.commit().await,
        Err(error) => {
            tx.rollback().await?;
            Err(error)
        }
    };
    match result {
        // The message or mention group may have been deleted after the SELECT.
        Err(error) if error.code() == Some(&SqlState::FOREIGN_KEY_VIOLATION) => Ok(()),
        result => result,
    }
}

pub async fn run(
    dsn: &str,
    broker: &str,
    shutdown: impl Future<Output = ()>,
) -> Result<(), Box<dyn Error>> {
    let mut config = postgres_connection::local_config(dsn, "zulip-missed-email-worker")?;
    config.application_name("zulip-missed-email-worker");
    let mut database = postgres_connection::open(&config, false).await?;
    queue_worker::consume(broker, QUEUE, 1, shutdown, async |batch| {
        let notice = serde_json::from_slice(&batch[0].data)?;
        schedule(&mut database, notice).await?;
        Ok(())
    })
    .await
}
