use std::{env, error::Error, num::NonZeroU32, str::FromStr};

use _zulip_backend::activity_worker::{self, Queue};
use _zulip_backend::queue_worker::shutdown_signal;

fn shard_option(name: &str) -> Result<NonZeroU32, Box<dyn Error>> {
    match env::var(name) {
        Err(env::VarError::NotPresent) => Ok(NonZeroU32::MIN),
        value => Ok(NonZeroU32::from_str(&value?)?),
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let dsn = env::var("ZULIP_RUST_DATABASE_URL")?;
    let broker = env::var("ZULIP_RUST_AMQP_URL")?;
    let args: Vec<_> = env::args().skip(1).collect();
    let queue = match args.as_slice() {
        [] => Queue::Requests {
            shard: shard_option("ZULIP_RUST_USER_ACTIVITY_SHARD")?,
            shards: shard_option("ZULIP_RUST_USER_ACTIVITY_SHARDS")?,
        },
        [arg] if arg == "intervals" => Queue::Intervals,
        _ => return Err("Usage: zulip-activity-worker [intervals]".into()),
    };
    activity_worker::run(&dsn, &broker, queue, shutdown_signal()?).await
}
