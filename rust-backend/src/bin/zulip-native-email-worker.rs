use std::{env, error::Error, path::PathBuf};

use _zulip_backend::native_mail_worker;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let config = env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .ok_or("Usage: zulip-native-email-worker CONFIGURATION_FILE")?;
    let broker = env::var("ZULIP_RUST_AMQP_URL")?;
    let database = match env::var("ZULIP_RUST_DATABASE_URL") {
        Ok(value) => Some(value),
        Err(env::VarError::NotPresent) => None,
        Err(error) => return Err(error.into()),
    };
    native_mail_worker::run_with_database(&config, &broker, database.as_deref()).await
}
