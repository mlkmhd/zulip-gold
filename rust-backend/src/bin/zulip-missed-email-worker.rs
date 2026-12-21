use std::{env, error::Error};

use _zulip_backend::{missed_email_worker, queue_worker::shutdown_signal};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let database = env::var("ZULIP_RUST_DATABASE_URL")?;
    let broker = env::var("ZULIP_RUST_AMQP_URL")?;
    missed_email_worker::run(&database, &broker, shutdown_signal()?).await
}
