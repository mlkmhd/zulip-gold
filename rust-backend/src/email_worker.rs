use std::{error::Error, future::Future, time::Duration};

use tokio::process::Command;

use crate::django_queue_worker::{self, ProcessorConfig};

pub async fn run(
    broker: &str,
    queue: &str,
    command: Command,
    shutdown: impl Future<Output = ()>,
) -> Result<(), Box<dyn Error>> {
    let protocol = match queue {
        "email_senders" => b"ZEM1",
        "deferred_email_senders" => b"ZED1",
        _ => return Err("Expected email_senders or deferred_email_senders".into()),
    };
    django_queue_worker::run(
        broker,
        queue,
        command,
        shutdown,
        ProcessorConfig {
            shutdown_timeout: Duration::from_secs(20),
            ..ProcessorConfig::new(protocol)
        },
    )
    .await
}
