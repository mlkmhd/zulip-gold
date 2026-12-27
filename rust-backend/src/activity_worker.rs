use std::{error::Error, future::Future, num::NonZeroU32};

use lapin::message::Delivery;
use serde::Deserialize;
use tokio_postgres::Client;

use crate::{activity_queue::queue_name, postgres_connection, queue_worker};

const REQUEST_BATCH_SIZE: u16 = 100;

#[derive(Deserialize)]
struct Activity {
    user_profile_id: i32,
    client_id: i32,
    query: String,
    time: f64,
}

pub enum Queue {
    Requests {
        shard: NonZeroU32,
        shards: NonZeroU32,
    },
    Intervals,
}

async fn persist_requests(db: &Client, deliveries: &[Delivery]) -> Result<(), Box<dyn Error>> {
    let mut users = Vec::with_capacity(deliveries.len());
    let mut clients = Vec::with_capacity(deliveries.len());
    let mut queries = Vec::with_capacity(deliveries.len());
    let mut times = Vec::with_capacity(deliveries.len());
    for delivery in deliveries {
        let activity: Activity = serde_json::from_slice(&delivery.data)?;
        users.push(activity.user_profile_id);
        clients.push(activity.client_id);
        queries.push(activity.query);
        times.push(activity.time);
    }

    db.execute(
        "INSERT INTO zulip.zerver_useractivity AS activity
             (user_profile_id, client_id, query, count, last_visit)
         SELECT user_id, client_id, query, count(*)::integer, to_timestamp(max(event_time))
         FROM unnest($1::integer[], $2::integer[], $3::text[], $4::double precision[])
              AS events(user_id, client_id, query, event_time)
         GROUP BY user_id, client_id, query
         ORDER BY user_id, client_id, query
         ON CONFLICT (user_profile_id, client_id, query) DO UPDATE SET
             count = activity.count + excluded.count,
             last_visit = greatest(activity.last_visit, excluded.last_visit)",
        &[&users, &clients, &queries, &times],
    )
    .await?;
    Ok(())
}

#[derive(Deserialize)]
struct ActivityInterval {
    user_profile_id: i32,
    time: f64,
}

async fn persist_interval(db: &mut Client, delivery: &Delivery) -> Result<(), Box<dyn Error>> {
    let activity: ActivityInterval = serde_json::from_slice(&delivery.data)?;
    let transaction = db.transaction().await?;
    // Serialize interval updates for this user without granting writes to user profiles.
    transaction
        .query_one(
            "SELECT pg_advisory_xact_lock('zulip.zerver_useractivityinterval'::regclass::oid::integer, id)
             FROM zulip.zerver_userprofile WHERE id = $1",
            &[&activity.user_profile_id],
        )
        .await?;
    transaction
        .execute(
            "WITH next_interval AS (
                 SELECT to_timestamp($2) AS lower_bound,
                        to_timestamp($2) + interval '15 minutes' AS upper_bound
             ), latest AS (
                 SELECT id, start, \"end\" FROM zulip.zerver_useractivityinterval
                 WHERE user_profile_id = $1 ORDER BY \"end\" DESC LIMIT 1
             ), extended AS (
                 UPDATE zulip.zerver_useractivityinterval AS activity
                 SET start = least(latest.start, next_interval.lower_bound),
                     \"end\" = greatest(latest.\"end\", next_interval.upper_bound)
                 FROM latest, next_interval
                 WHERE activity.id = latest.id
                   AND next_interval.lower_bound <= latest.\"end\"
                   AND next_interval.upper_bound >= latest.start
                 RETURNING activity.id
             )
             INSERT INTO zulip.zerver_useractivityinterval (user_profile_id, start, \"end\")
             SELECT $1, lower_bound, upper_bound FROM next_interval
             WHERE NOT EXISTS (SELECT 1 FROM extended)",
            &[&activity.user_profile_id, &activity.time],
        )
        .await?;
    transaction.commit().await?;
    Ok(())
}

/// This process owns one activity queue. Supervisor can restart it
/// after a failed connection, with unacknowledged deliveries still queued.
pub async fn run(
    dsn: &str,
    broker: &str,
    queue: Queue,
    shutdown: impl Future<Output = ()>,
) -> Result<(), Box<dyn Error>> {
    let (queue_name, batch_size) = match queue {
        Queue::Requests { shard, shards } => {
            if shard > shards {
                return Err(
                    "ZULIP_RUST_USER_ACTIVITY_SHARD must be within the configured shard count"
                        .into(),
                );
            }
            (
                queue_name(shard.get() - 1, shards.get()),
                REQUEST_BATCH_SIZE,
            )
        }
        Queue::Intervals => ("user_activity_interval".to_owned(), 1),
    };
    let database = postgres_connection::local_config(dsn, "zulip-activity-worker")?;
    let mut database = postgres_connection::open(&database, false).await?;
    queue_worker::consume(
        broker,
        &queue_name,
        batch_size,
        shutdown,
        async |batch| match queue {
            Queue::Requests { .. } => persist_requests(&database, batch).await,
            Queue::Intervals => persist_interval(&mut database, &batch[0]).await,
        },
    )
    .await
}
