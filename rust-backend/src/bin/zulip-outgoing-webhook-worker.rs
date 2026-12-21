use std::{env, error::Error, ffi::OsStr};

use _zulip_backend::{queue_worker::shutdown_signal, webhook_worker};
use tokio::process::Command;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args_os().skip(1);
    if args.next().as_deref() != Some(OsStr::new("--")) {
        return Err("Pass the Django webhook job processor command after --".into());
    }
    let executable = args
        .next()
        .ok_or("Missing Django webhook job processor command")?;
    let mut processor = Command::new(executable);
    processor.args(args);
    let broker = env::var("ZULIP_RUST_AMQP_URL")?;
    webhook_worker::run(&broker, processor, shutdown_signal()?).await
}
