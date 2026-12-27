use std::{env, error::Error, path::PathBuf};

use _zulip_backend::native_mail_worker::{self, ScheduledMail};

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
    let welcome = env::var("ZULIP_RUST_NATIVE_WELCOME_DELIVERY").ok();
    let invitations = env::var("ZULIP_RUST_NATIVE_INVITATION_REMINDERS").ok();
    if welcome.is_none() && invitations.is_none() {
        return native_mail_worker::run_with_database(&config, &broker, database.as_deref()).await;
    }
    let mail = ScheduledMail {
        welcome: welcome.as_deref() == Some("1"),
        invitations: invitations.as_deref() == Some("1"),
    };
    if (mail.welcome || mail.invitations) && database.is_none() {
        return Err("Scheduled native email requires a database connection".into());
    }
    native_mail_worker::run_selected(&config, &broker, database.as_deref(), mail).await
}
