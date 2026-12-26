use std::{
    error::Error,
    future::{Future, poll_fn},
    time::Duration,
};

use tokio::{sync::watch, time};
use tokio_postgres::{AsyncMessage, Client, NoTls};

use crate::postgres_connection::{CONNECT_TIMEOUT, local_config};

const CHANNEL: &str = "fts_update_log";
const RECHECK_INTERVAL: Duration = Duration::from_secs(30);
const BATCH: &str = include_str!("../sql/process_search_batch.sql");

pub async fn run(database: &str, shutdown: impl Future<Output = ()>) -> Result<(), Box<dyn Error>> {
    let config = local_config(database, "Message search worker")?;
    let (client, mut connection) = time::timeout(CONNECT_TIMEOUT, config.connect(NoTls)).await??;
    let (wake, updates) = watch::channel(());
    let driver = tokio::spawn(async move {
        while let Some(message) = poll_fn(|cx| connection.poll_message(cx)).await {
            match message? {
                AsyncMessage::Notification(notice) if notice.channel() == CHANNEL => {
                    wake.send_replace(());
                }
                _ => {}
            }
        }
        Ok::<(), tokio_postgres::Error>(())
    });

    tokio::select! {
        _ = shutdown => Ok(()),
        result = index(&client, updates) => result,
        result = driver => {
            result??;
            Err("PostgreSQL closed the search worker connection".into())
        }
    }
}

async fn index(client: &Client, mut updates: watch::Receiver<()>) -> Result<(), Box<dyn Error>> {
    // LISTEN commits before the initial scan, covering inserts concurrent
    // with startup. The periodic scan also covers rows skipped under locks.
    client
        .batch_execute("SET statement_timeout = '5s'; LISTEN fts_update_log")
        .await?;
    let batch = client.prepare(BATCH).await?;
    client
        .batch_execute("SET application_name = 'zulip-search-worker'")
        .await?;
    loop {
        updates.borrow_and_update();
        let result = client.query_one(&batch, &[]).await?;
        let processed: i64 = result.try_get("processed")?;
        if processed == 0 {
            tokio::select! {
                result = updates.changed() => result?,
                _ = time::sleep(RECHECK_INTERVAL) => {}
            }
        }
    }
}
