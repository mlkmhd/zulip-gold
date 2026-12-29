use std::{
    collections::HashMap,
    error::Error,
    fs::File,
    future::pending,
    path::Path,
    time::{Duration, SystemTime},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use lettre::{Address, address::Envelope, transport::smtp::authentication::Credentials};
use serde::Deserialize;
use tokio::time::{sleep, timeout};

use crate::{
    message_catalogs::MessageCatalogs,
    native_mail_job::{QUEUE, TextEmail},
    native_missed_mail, native_scheduled_email, queue_worker,
    smtp_delivery::{DeliveryError, SmtpSettings, send},
};

const RETRY_DELAY: Duration = Duration::from_secs(10);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    smtp: SmtpSettings,
    from_address: String,
    support_address: Option<String>,
    authentication: Option<Authentication>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Authentication {
    username: String,
    password: String,
}

#[derive(Clone, Copy)]
pub struct ScheduledMail {
    pub welcome: bool,
    pub invitations: bool,
    pub digests: bool,
}

#[derive(Clone, Copy)]
pub struct MissedMail<'a> {
    pub origins: &'a HashMap<i32, String>,
    pub reply_pattern: Option<&'a str>,
}

pub async fn run(configuration: &Path, broker: &str) -> Result<(), Box<dyn Error>> {
    run_with_database(configuration, broker, None).await
}

pub async fn run_with_database(
    configuration: &Path,
    broker: &str,
    database: Option<&str>,
) -> Result<(), Box<dyn Error>> {
    run_selected(
        configuration,
        broker,
        database,
        ScheduledMail {
            welcome: true,
            invitations: true,
            digests: false,
        },
        None,
        None,
        None,
    )
    .await
}

pub async fn run_selected(
    configuration: &Path,
    broker: &str,
    database: Option<&str>,
    mail: ScheduledMail,
    missed: Option<MissedMail<'_>>,
    digest_origins: Option<&HashMap<i32, String>>,
    locale_dir: Option<&Path>,
) -> Result<(), Box<dyn Error>> {
    let config: Config = serde_json::from_reader(File::open(configuration)?)?;
    if !config.from_address.is_ascii()
        || config.smtp.host.is_empty()
        || config.smtp.port == 0
        || config.smtp.hello_name.is_empty()
        || !config
            .smtp
            .hello_name
            .bytes()
            .all(|byte| byte.is_ascii_graphic())
        || config.smtp.starttls && config.smtp.implicit_tls
    {
        return Err("Invalid native email transport configuration".into());
    }
    let sender = config.from_address.parse::<Address>()?;
    if let Some(address) = &config.support_address {
        address.parse::<Address>()?;
    }
    let support = config
        .support_address
        .as_deref()
        .unwrap_or(&config.from_address);
    let deadline = Duration::try_from_secs_f64(config.smtp.timeout)?;
    if deadline.is_zero() {
        return Err("The native email timeout must be positive".into());
    }
    let credentials = if let Some(authentication) = config.authentication {
        if !(config.smtp.starttls || config.smtp.implicit_tls)
            || authentication.username.is_empty()
            || authentication.password.is_empty()
            || authentication.username.contains('\0')
            || authentication.password.contains('\0')
        {
            return Err(
                "Native SMTP authentication requires TLS and a non-empty username and password"
                    .into(),
            );
        }
        Some(Credentials::new(
            authentication.username,
            authentication.password,
        ))
    } else {
        None
    };
    let catalogs = match locale_dir.filter(|_| mail.digests) {
        Some(directory) => MessageCatalogs::load(directory)?,
        None => MessageCatalogs::default(),
    };
    let scheduled = async {
        match database.filter(|_| mail.welcome || mail.invitations || mail.digests) {
            Some(dsn) => {
                native_scheduled_email::watch(
                    dsn,
                    support,
                    mail,
                    digest_origins,
                    &catalogs,
                    async |job, unsubscribe| {
                        deliver(
                            &config.smtp,
                            deadline,
                            &sender,
                            credentials.as_ref(),
                            job,
                            unsubscribe.as_deref(),
                            None,
                        )
                        .await
                    },
                )
                .await
            }
            None => pending().await,
        }
    };
    let missed = async {
        if let (Some(dsn), Some(missed)) = (database, missed) {
            native_missed_mail::watch(dsn, missed, async |job, reply_to| {
                deliver(
                    &config.smtp,
                    deadline,
                    &sender,
                    credentials.as_ref(),
                    job,
                    None,
                    reply_to.as_deref(),
                )
                .await
            })
            .await
        } else {
            pending().await
        }
    };
    let immediate = consume(
        broker,
        &config.smtp,
        deadline,
        &sender,
        credentials.as_ref(),
    );
    tokio::select! {
        result = immediate => result,
        result = scheduled => result,
        result = missed => result,
    }
}

async fn consume(
    broker: &str,
    settings: &SmtpSettings,
    deadline: Duration,
    sender: &Address,
    credentials: Option<&Credentials>,
) -> Result<(), Box<dyn Error>> {
    let shutdown = queue_worker::shutdown_signal()?;
    tokio::pin!(shutdown);
    loop {
        let result = queue_worker::consume(broker, QUEUE, 1, &mut shutdown, async |batch| {
            for delivery in batch {
                let Ok(job) = serde_json::from_slice::<TextEmail>(&delivery.data) else {
                    eprintln!("Ignoring an invalid native email job");
                    continue;
                };
                deliver(settings, deadline, sender, credentials, job, None, None).await?;
            }
            Ok(())
        })
        .await;
        match result {
            Ok(()) => return Ok(()),
            Err(error) => eprintln!("Native email worker will retry: {error}"),
        }
        tokio::select! {
            _ = &mut shutdown => return Ok(()),
            _ = sleep(RETRY_DELAY) => {},
        }
    }
}

async fn deliver(
    settings: &SmtpSettings,
    deadline: Duration,
    sender: &Address,
    credentials: Option<&Credentials>,
    job: TextEmail,
    unsubscribe: Option<&str>,
    reply_to: Option<&str>,
) -> Result<(), Box<dyn Error>> {
    let Some(recipient) = job
        .recipient
        .is_ascii()
        .then(|| job.recipient.parse::<Address>().ok())
        .flatten()
    else {
        eprintln!("Ignoring a native email job with an invalid recipient");
        return Ok(());
    };
    let subject = encoded_subject(&job.subject);
    let unsubscribe = unsubscribe
        .filter(|url| {
            url.starts_with("https://")
                && url.len() < 900
                && url
                    .bytes()
                    .all(|byte| byte.is_ascii_graphic() && !matches!(byte, b'<' | b'>'))
        })
        .map(|url| {
            format!(
                "List-Unsubscribe: <{url}>\r\nList-Unsubscribe-Post: List-Unsubscribe=One-Click\r\n"
            )
        })
        .unwrap_or_default();
    let reply_to = reply_to
        .and_then(|value| value.parse::<Address>().ok())
        .map(|address| format!("Reply-To: Zulip <{address}>\r\n"))
        .unwrap_or_default();
    let content = STANDARD.encode(job.body.replace("\r\n", "\n").replace('\n', "\r\n"));
    let mut message = format!(
        "From: <{sender}>\r\nTo: <{recipient}>\r\nDate: {}\r\nSubject: {subject}\r\n\
         {reply_to}{unsubscribe}MIME-Version: 1.0\r\nContent-Type: text/plain; charset=UTF-8\r\nContent-Transfer-Encoding: base64\r\n\r\n",
        httpdate::fmt_http_date(SystemTime::now()),
    ).into_bytes();
    for line in content.as_bytes().chunks(76) {
        message.extend_from_slice(line);
        message.extend_from_slice(b"\r\n");
    }
    let envelope = Envelope::new(Some(sender.clone()), vec![recipient])?;
    match send(settings.clone(), deadline, envelope, &message, credentials).await {
        Ok(Some(mut connection)) => {
            // An acknowledged message stays delivered when the server closes QUIT.
            let _ = timeout(deadline.min(Duration::from_secs(1)), connection.quit()).await;
            Ok(())
        }
        Ok(None) => Err("The SMTP server does not support native delivery".into()),
        Err(DeliveryError::Timeout) => Err("The SMTP server timed out".into()),
        Err(DeliveryError::Authentication) => {
            Err("The SMTP server did not authenticate the native email worker".into())
        }
        Err(DeliveryError::Smtp(error)) if error.is_permanent() => {
            eprintln!(
                "The SMTP server permanently rejected a native email with status {:?}",
                error.status()
            );
            Ok(())
        }
        Err(DeliveryError::Smtp(error)) => Err(error.into()),
    }
}

fn encoded_subject(subject: &str) -> String {
    // Keep RFC 2047 words below 75 bytes and do not split UTF-8 characters.
    let mut start = 0;
    let mut words = Vec::new();
    while start < subject.len() {
        let mut end = (start + 42).min(subject.len());
        while !subject.is_char_boundary(end) {
            end -= 1;
        }
        words.push(format!(
            "=?UTF-8?B?{}?=",
            STANDARD.encode(&subject[start..end])
        ));
        start = end;
    }
    words.join("\r\n ")
}
