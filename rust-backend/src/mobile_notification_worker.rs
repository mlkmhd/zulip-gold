use std::{error::Error, future::Future, num::NonZeroU32, time::Duration};

use tokio::process::Command;

use crate::django_queue_worker::{self, ProcessorConfig};

pub async fn run(
    broker: &str,
    queue: &str,
    command: Command,
    shutdown: impl Future<Output = ()>,
) -> Result<(), Box<dyn Error>> {
    if queue != "missedmessage_mobile_notifications"
        && !queue
            .strip_prefix("missedmessage_mobile_notifications_shard")
            .is_some_and(|suffix| {
                !suffix.starts_with('0')
                    && suffix.bytes().all(|byte| byte.is_ascii_digit())
                    && suffix.parse::<NonZeroU32>().is_ok()
            })
    {
        return Err("Expected a missedmessage_mobile_notifications queue".into());
    }
    django_queue_worker::run(
        broker,
        queue,
        command,
        shutdown,
        ProcessorConfig {
            startup_timeout: Duration::from_secs(120),
            job_timeout: None,
            verify_queue: true,
            ..ProcessorConfig::new(b"ZMP1")
        },
    )
    .await
}
