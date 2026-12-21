use std::{
    collections::{HashMap, HashSet},
    env,
    error::Error,
    ffi::OsStr,
    path::PathBuf,
    process::ExitCode,
};

use _zulip_backend::{
    http::{
        ActivityConfig, ScheduledWriteConfig,
        scheduled_delivery::{Outcome, deliver_one, watch},
    },
    worker_signal::shutdown_signal,
};
use tokio::process::Command;

fn optional_env(variable: &str) -> Result<Option<String>, env::VarError> {
    match env::var(variable) {
        Ok(value) => Ok(Some(value)),
        Err(env::VarError::NotPresent) => Ok(None),
        Err(error) => Err(error),
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<ExitCode, Box<dyn Error + Send + Sync>> {
    let mut args = env::args_os().skip(1);
    let fallback = if let Some(first) = args.next() {
        if first != "--watch" || args.next().as_deref() != Some(OsStr::new("--")) {
            return Err("Use --watch -- DJANGO_COMMAND to run continuously".into());
        }
        let executable = args
            .next()
            .ok_or("Missing Django scheduled job processor")?;
        let mut command = Command::new(executable);
        command.args(args);
        Some(command)
    } else {
        None
    };
    let database = env::var("ZULIP_RUST_DATABASE_URL")?;
    let broker = env::var("ZULIP_RUST_AMQP_URL")?;
    let notification_bot = optional_env("ZULIP_RUST_NOTIFICATION_BOT")?;
    let cross_realm_bot_emails = optional_env("ZULIP_RUST_CROSS_REALM_BOT_EMAILS")?
        .map(|emails| serde_json::from_str::<HashSet<String>>(&emails))
        .transpose()?;
    let tornado_routing = env::var_os("ZULIP_RUST_TORNADO_ROUTING_FILE").map(PathBuf::from);
    let shards =
        optional_env("ZULIP_RUST_USER_ACTIVITY_SHARDS")?.map_or(Ok(1), |value| value.parse())?;
    let config = ScheduledWriteConfig {
        message_writes: false,
        render_preview: false,
        send_cache: Some(serde_json::from_str(&env::var(
            "ZULIP_RUST_MESSAGE_SEND_CACHE",
        )?)?),
        welcome_bot: None,
        message_report_bot: None,
        bot_alerts: None,
        max_message_length: env::var("ZULIP_RUST_MAX_MESSAGE_LENGTH")?.parse()?,
        reminder_note_limit: optional_env("ZULIP_RUST_REMINDER_NOTE_LIMIT")?
            .map(|limit| limit.parse())
            .transpose()?,
        inline_image_preview: None,
        video_preview_proxy: None,
        channels: false,
        cross_realm_bot_emails: cross_realm_bot_emails.map(Into::into),
        realm_urls: serde_json::from_str::<HashMap<i32, String>>(&env::var(
            "ZULIP_RUST_SCHEDULED_REALM_URLS",
        )?)?
        .into(),
        emoji: None,
    };
    let broker = ActivityConfig {
        url: &broker,
        shards,
        tornado_routing_file: tornado_routing.as_deref(),
    };
    if let Some(command) = fallback {
        watch(
            &database,
            &config,
            broker,
            notification_bot.as_deref(),
            command,
            shutdown_signal()?,
        )
        .await?;
        return Ok(ExitCode::SUCCESS);
    }
    let outcome = deliver_one(&database, &config, broker, notification_bot.as_deref()).await?;
    Ok(match outcome {
        Outcome::Delivered => ExitCode::SUCCESS,
        Outcome::NoDueJob => ExitCode::from(3),
        Outcome::Delegate => ExitCode::from(4),
    })
}
