use std::{collections::HashMap, env, error::Error, path::PathBuf};

use _zulip_backend::native_mail_worker::{self, MissedMail, ScheduledMail};

#[derive(serde::Deserialize)]
struct ChannelEmailGateway {
    pattern: String,
}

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
    let digests = env::var("ZULIP_RUST_NATIVE_DIGEST_DELIVERY").ok();
    let digest_enqueue = env::var("ZULIP_RUST_NATIVE_DIGEST_ENQUEUE").as_deref() == Ok("1");
    let missed = env::var("ZULIP_RUST_NATIVE_MISSED_EMAIL").ok();
    let origins: Option<HashMap<i32, String>> = if missed.as_deref() == Some("1") || digest_enqueue
    {
        let origins: HashMap<i32, String> =
            serde_json::from_str(&env::var("ZULIP_RUST_NATIVE_EMAIL_REALM_URLS")?)?;
        if origins.is_empty()
            || origins.values().any(|origin| {
                url::Url::parse(origin).map_or(true, |url| {
                    url.scheme() != "https" || url.origin().ascii_serialization() != *origin
                })
            })
        {
            return Err(
                "Native digest and missed-message email require canonical HTTPS organization URLs"
                    .into(),
            );
        }
        Some(origins)
    } else {
        None
    };
    if welcome.is_none()
        && invitations.is_none()
        && missed.is_none()
        && digests.is_none()
        && !digest_enqueue
    {
        return native_mail_worker::run_with_database(&config, &broker, database.as_deref()).await;
    }
    if digest_enqueue && digests.as_deref() != Some("1") {
        return Err("Enabling native digest scheduling requires native digest delivery".into());
    }
    let mail = ScheduledMail {
        welcome: welcome.as_deref() == Some("1"),
        invitations: invitations.as_deref() == Some("1"),
        digests: digests.as_deref() == Some("1"),
    };
    if (mail.welcome || mail.invitations || mail.digests || origins.is_some()) && database.is_none()
    {
        return Err("Scheduled native email requires a database connection".into());
    }
    let reply_gateway = match env::var("ZULIP_RUST_CHANNEL_EMAIL_GATEWAY") {
        Ok(value) if !value.is_empty() => {
            Some(serde_json::from_str::<ChannelEmailGateway>(&value)?)
        }
        Ok(_) | Err(env::VarError::NotPresent) => None,
        Err(error) => return Err(error.into()),
    };
    let missed = origins
        .as_ref()
        .filter(|_| missed.as_deref() == Some("1"))
        .map(|origins| MissedMail {
            origins,
            reply_pattern: reply_gateway
                .as_ref()
                .map(|gateway| gateway.pattern.as_str())
                .filter(|pattern| !pattern.is_empty()),
        });
    let locale_dir = env::var_os("ZULIP_LOCALE_DIR").map(PathBuf::from);
    native_mail_worker::run_selected(
        &config,
        &broker,
        database.as_deref(),
        mail,
        missed,
        origins.as_ref().filter(|_| digest_enqueue),
        locale_dir.as_deref(),
    )
    .await
}
