use std::{env, error::Error};

use _zulip_backend::{search_worker, worker_signal::shutdown_signal};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let database = env::var("ZULIP_RUST_DATABASE_URL")?;
    search_worker::run(&database, shutdown_signal()?).await
}
