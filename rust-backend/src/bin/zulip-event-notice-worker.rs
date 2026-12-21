use std::{env, error::Error, num::NonZeroU16};

use _zulip_backend::{event_notice_worker, queue_worker::shutdown_signal};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args().skip(1);
    let port: NonZeroU16 = args
        .next()
        .ok_or("Usage: zulip-event-notice-worker PORT [--sharded]")?
        .parse()?;
    let sharded = match (args.next().as_deref(), args.next()) {
        (None, None) => false,
        (Some("--sharded"), None) => true,
        _ => return Err("Usage: zulip-event-notice-worker PORT [--sharded]".into()),
    };
    let broker = env::var("ZULIP_RUST_AMQP_URL")?;
    let secret = env::var("ZULIP_RUST_EVENT_NOTICE_SECRET")?;
    event_notice_worker::run(&broker, port, sharded, &secret, shutdown_signal()?).await
}
