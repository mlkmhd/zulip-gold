use std::{env, error::Error, ffi::OsStr};

use _zulip_backend::{mobile_notification_worker, queue_worker::shutdown_signal};
use tokio::process::Command;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args_os().skip(1);
    let queue = args
        .next()
        .and_then(|queue| queue.into_string().ok())
        .ok_or("Pass the mobile notification queue name before --")?;
    if args.next().as_deref() != Some(OsStr::new("--")) {
        return Err("Pass the Django mobile notification processor command after --".into());
    }
    let executable = args
        .next()
        .ok_or("Missing Django mobile notification processor command")?;
    let mut processor = Command::new(executable);
    processor.args(args);
    let broker = env::var("ZULIP_RUST_AMQP_URL")?;
    mobile_notification_worker::run(&broker, &queue, processor, shutdown_signal()?).await
}
