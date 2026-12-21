use std::{env, error::Error, path::PathBuf};

use _zulip_backend::{queue_worker::shutdown_signal, soft_reactivation_worker};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let database = env::var("ZULIP_RUST_DATABASE_URL")?;
    let broker = env::var("ZULIP_RUST_AMQP_URL")?;
    let manifest = PathBuf::from(env::var("ZULIP_RUST_API_KEY_CACHE_MANIFEST")?);
    soft_reactivation_worker::run(&database, &broker, &manifest, shutdown_signal()?).await
}
