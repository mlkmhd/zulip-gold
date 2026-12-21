use std::{error::Error, future::Future};

use tokio::process::Command;

use crate::django_queue_worker::{self, ProcessorConfig};

pub async fn run(
    broker: &str,
    command: Command,
    shutdown: impl Future<Output = ()>,
) -> Result<(), Box<dyn Error>> {
    django_queue_worker::run(
        broker,
        "outgoing_webhooks",
        command,
        shutdown,
        ProcessorConfig::new(b"ZWH1"),
    )
    .await
}
