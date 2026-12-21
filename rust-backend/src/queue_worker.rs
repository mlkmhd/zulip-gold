use std::{error::Error, future::Future, time::Duration};

use futures_lite::StreamExt;
use lapin::{
    BasicProperties, Channel, Confirmation, Connection, ConnectionProperties,
    message::Delivery,
    options::{
        BasicAckOptions, BasicConsumeOptions, BasicPublishOptions, BasicQosOptions,
        ConfirmSelectOptions, QueueDeclareOptions,
    },
    types::FieldTable,
};
use tokio::time::{Instant, timeout, timeout_at};

pub use crate::worker_signal::shutdown_signal;

const BATCH_WAIT: Duration = Duration::from_secs(1);
const BROKER_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) async fn consume(
    broker: &str,
    queue_name: &str,
    batch_size: u16,
    shutdown: impl Future<Output = ()>,
    mut process: impl AsyncFnMut(&[Delivery]) -> Result<(), Box<dyn Error>>,
) -> Result<(), Box<dyn Error>> {
    consume_batch(
        broker,
        queue_name,
        batch_size,
        shutdown,
        false,
        false,
        async |batch| {
            process(batch).await?;
            Ok(Vec::new())
        },
    )
    .await
}

#[cfg(any(feature = "django-queue-worker", feature = "event-notice-worker"))]
pub(crate) async fn consume_with_retries(
    broker: &str,
    queue_name: &str,
    shutdown: impl Future<Output = ()>,
    exclusive: bool,
    process: impl AsyncFnMut(&[Delivery]) -> Result<Vec<String>, Box<dyn Error>>,
) -> Result<(), Box<dyn Error>> {
    consume_batch(broker, queue_name, 1, shutdown, true, exclusive, process).await
}

async fn consume_batch(
    broker: &str,
    queue_name: &str,
    batch_size: u16,
    shutdown: impl Future<Output = ()>,
    confirm_retries: bool,
    exclusive: bool,
    mut process: impl AsyncFnMut(&[Delivery]) -> Result<Vec<String>, Box<dyn Error>>,
) -> Result<(), Box<dyn Error>> {
    let (connection, channel, mut consumer) = timeout(BROKER_TIMEOUT, async {
        let connection = Connection::connect(broker, ConnectionProperties::default()).await?;
        let channel = connection.create_channel().await?;
        if confirm_retries {
            channel
                .confirm_select(ConfirmSelectOptions::default())
                .await?;
        }
        channel
            .queue_declare(
                queue_name.into(),
                QueueDeclareOptions::durable(),
                FieldTable::default(),
            )
            .await?;
        channel
            .basic_qos(batch_size, BasicQosOptions::default())
            .await?;
        let consumer = channel
            .basic_consume(
                queue_name.into(),
                "".into(),
                BasicConsumeOptions {
                    exclusive,
                    ..Default::default()
                },
                FieldTable::default(),
            )
            .await?;
        Ok::<_, lapin::Error>((connection, channel, consumer))
    })
    .await??;
    eprintln!("Consuming {queue_name}");

    let result: Result<(), Box<dyn Error>> = async {
        tokio::pin!(shutdown);
        loop {
            let delivery = tokio::select! {
                biased;
                _ = &mut shutdown => return Ok(()),
                delivery = consumer.next() => delivery.ok_or("RabbitMQ cancelled the consumer")??,
            };
            let deadline = Instant::now() + BATCH_WAIT;
            let mut batch = Vec::with_capacity(usize::from(batch_size));
            batch.push(delivery);
            while batch.len() < usize::from(batch_size) {
                match timeout_at(deadline, consumer.next()).await {
                    Ok(Some(delivery)) => batch.push(delivery?),
                    Ok(None) => return Err("RabbitMQ cancelled the consumer".into()),
                    Err(_) => break,
                }
            }
            for retry in process(&batch).await? {
                timeout(BROKER_TIMEOUT, publish_retry(&channel, queue_name, &retry)).await??;
            }

            // This channel has one consumer. All earlier deliveries in the
            // batch have finished before we acknowledge its last delivery.
            let acknowledged = timeout(
                BROKER_TIMEOUT,
                batch
                    .last()
                    .expect("nonempty batch")
                    .ack(BasicAckOptions { multiple: true }),
            )
            .await??;
            if !acknowledged {
                return Err("RabbitMQ closed the channel before acknowledgment".into());
            }
        }
    }
    .await;

    let closed = timeout(
        BROKER_TIMEOUT,
        connection.close(200, "Queue worker stopping".into()),
    )
    .await;
    result?;
    closed??;
    Ok(())
}

async fn publish_retry(
    channel: &Channel,
    queue_name: &str,
    retry: &str,
) -> Result<(), Box<dyn Error>> {
    let confirmation = channel
        .basic_publish(
            "".into(),
            queue_name.into(),
            BasicPublishOptions {
                mandatory: true,
                ..Default::default()
            },
            retry.as_bytes(),
            BasicProperties::default()
                .with_delivery_mode(2)
                .with_content_type("application/json".into()),
        )
        .await?
        .await?;
    if matches!(confirmation, Confirmation::Ack(None)) {
        Ok(())
    } else {
        Err("RabbitMQ did not confirm the retry publication".into())
    }
}
