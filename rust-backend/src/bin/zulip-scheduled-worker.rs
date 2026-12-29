use std::{
    collections::{HashMap, HashSet},
    env,
    error::Error,
    ffi::{OsStr, OsString},
    io::{self, Read},
    path::PathBuf,
    process::ExitCode,
};

use _zulip_backend::{
    http::{
        ActivityConfig, ClientIpSource, RateLimitConfig, ScheduledEmoji, ScheduledWriteConfig,
        SessionConfig,
        scheduled_delivery::{Outcome, deliver_one, watch, watch_native},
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
    let mode = match args.next() {
        None => Mode::Once,
        Some(first) if first == "--watch-native" && args.next().is_none() => Mode::Native,
        Some(first) if first == "--watch-outgoing-webhooks" && args.next().is_none() => {
            Mode::OutgoingWebhooks
        }
        Some(first) if first == "--watch-embedded-bots" && args.next().is_none() => {
            Mode::EmbeddedBots
        }
        Some(first) if first == "--watch-website-previews" && args.next().is_none() => {
            Mode::WebsitePreviews
        }
        Some(first) if first == "--sync-ldap-names" && args.next().is_none() => {
            Mode::Ldap { fields: false }
        }
        Some(first) if first == "--sync-ldap-profile-fields" && args.next().is_none() => {
            Mode::Ldap { fields: true }
        }
        Some(first) if first == "--sync-ldap-account-status" && args.next().is_none() => {
            Mode::LdapAccountStatus
        }
        Some(first) if first == "--sync-ldap-avatars" && args.next().is_none() => Mode::LdapAvatars,
        Some(first) if first == "--sync-ldap-emails" && args.next().is_none() => Mode::LdapEmails,
        Some(first) if first == "--sync-ldap-groups" && args.next().is_none() => Mode::LdapGroups,
        Some(first) if first == "--receive-channel-email" && args.next().is_none() => {
            Mode::ChannelEmail(ChannelEmailMode::Stdin)
        }
        Some(first) if first == "--listen-channel-email" && args.next().is_none() => {
            Mode::ChannelEmail(ChannelEmailMode::Smtp)
        }
        Some(first) if first == "--poll-channel-email" && args.next().is_none() => {
            Mode::ChannelEmail(ChannelEmailMode::Imap)
        }
        Some(first) if first == "--watch" && args.next().as_deref() == Some(OsStr::new("--")) => {
            let executable = args
                .next()
                .ok_or("Missing Django scheduled job processor")?;
            Mode::Django {
                executable,
                arguments: args.collect(),
            }
        }
        _ => {
            return Err(
                "Use --watch-native, --watch-outgoing-webhooks, --watch-embedded-bots, --watch-website-previews, --sync-ldap-names, --sync-ldap-profile-fields, --sync-ldap-account-status, --sync-ldap-avatars, --sync-ldap-emails, --sync-ldap-groups, --receive-channel-email, --listen-channel-email, --poll-channel-email or --watch -- DJANGO_COMMAND".into(),
            );
        }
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
    let native_attachments = matches!(&mode, Mode::Native)
        && optional_env("ZULIP_NATIVE_ENABLE_ATTACHMENTS")?.as_deref() == Some("1");
    let native_website_previews = matches!(mode, Mode::Native)
        && optional_env("ZULIP_RUST_NATIVE_WEBSITE_PREVIEWS")?.as_deref() == Some("1");
    let video_preview_proxy = if native_website_previews {
        env::var_os("ZULIP_RUST_NATIVE_WEBSITE_MEDIA_POLICY")
            .map(|path| {
                _zulip_backend::markdown_media::VideoPreviewProxy::from_file(std::path::Path::new(
                    &path,
                ))
            })
            .transpose()?
            .map(Into::into)
    } else {
        None
    };
    let config = ScheduledWriteConfig {
        alert_word_lowercase: env::var_os("ZULIP_RUST_ALERT_WORD_LOWERCASE_FILE")
            .map(|path| _zulip_backend::http::UnicodeLowercase::load(std::path::Path::new(&path)))
            .transpose()?
            .map(Into::into),
        message_writes: false,
        native_outgoing_webhooks: false,
        native_embedded_bots: false,
        native_website_previews,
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
        inline_image_preview: (native_attachments || native_website_previews).then_some(true),
        video_preview_proxy,
        channels: false,
        cross_realm_bot_emails: cross_realm_bot_emails.map(Into::into),
        realm_urls: serde_json::from_str::<HashMap<i32, String>>(&env::var(
            "ZULIP_RUST_SCHEDULED_REALM_URLS",
        )?)?
        .into(),
        emoji: matches!(mode, Mode::EmbeddedBots)
            .then(ScheduledEmoji::builtin)
            .transpose()
            .map_err(|error| error.to_string())?
            .map(Into::into),
    };
    let broker = ActivityConfig {
        url: &broker,
        shards,
        tornado_routing_file: tornado_routing.as_deref(),
    };
    match mode {
        Mode::ChannelEmail(source) => {
            use _zulip_backend::http::native_inbound_email::{
                Delivery, Envelope, MAX_EMAIL_BYTES, MAX_ENVELOPE_BYTES, RelayConfig, deliver,
            };
            let gateway = serde_json::from_str(&env::var("ZULIP_RUST_CHANNEL_EMAIL_GATEWAY")?)?;
            let locale = env::var_os("ZULIP_LOCALE_DIR").map(PathBuf::from);
            let attachment_storage =
                env::var_os("ZULIP_RUST_CHANNEL_EMAIL_ATTACHMENT_CONFIG").map(PathBuf::from);
            let redis_url = env::var("ZULIP_RUST_REDIS_URL")?;
            let prefix = optional_env("ZULIP_RUST_REDIS_KEY_PREFIX")?.unwrap_or_default();
            let rules = optional_env("ZULIP_RUST_CHANNEL_EMAIL_RATE_LIMIT_RULES")?
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| "[[60,50],[300,120],[3600,600]]".into());
            let relay = RelayConfig {
                broker,
                gateway: &gateway,
                rate_limit: RateLimitConfig {
                    url: &redis_url,
                    key_prefix: &prefix,
                    rules: &rules,
                    client_ip_source: ClientIpSource::Unspecified,
                    debug_rate_limiting: false,
                },
                locale: locale.as_deref(),
                attachment_storage: attachment_storage.as_deref(),
            };
            if matches!(source, ChannelEmailMode::Smtp) {
                let policy = PathBuf::from(env::var("ZULIP_RUST_NATIVE_CHANNEL_SMTP_POLICY")?);
                _zulip_backend::http::native_inbound_email::smtp::watch(
                    &database,
                    &config,
                    relay,
                    &policy,
                    shutdown_signal()?,
                )
                .await?;
                return Ok(ExitCode::SUCCESS);
            }
            if matches!(source, ChannelEmailMode::Imap) {
                let policy = PathBuf::from(env::var("ZULIP_RUST_NATIVE_CHANNEL_IMAP_POLICY")?);
                let delivered = _zulip_backend::http::native_inbound_email::imap::poll(
                    &database, &config, relay, &policy,
                )
                .await?;
                println!("Delivered channel emails from IMAP: {delivered}");
                return Ok(ExitCode::SUCCESS);
            }
            let mut input = Vec::new();
            io::stdin()
                .lock()
                .take((MAX_EMAIL_BYTES + MAX_ENVELOPE_BYTES + 2) as u64)
                .read_to_end(&mut input)?;
            let Some(separator) = input
                .iter()
                .position(|&byte| byte == b'\n')
                .filter(|&index| index <= MAX_ENVELOPE_BYTES)
            else {
                return Ok(ExitCode::from(65));
            };
            let Some(envelope) = Envelope::parse(&input[..separator]) else {
                return Ok(ExitCode::from(65));
            };
            match deliver(&database, &config, relay, envelope, &input[separator + 1..]).await {
                Ok(Delivery::Accepted) => {}
                Ok(Delivery::Rejected) => {
                    eprintln!("Channel email could not be delivered");
                    return Ok(ExitCode::from(65));
                }
                Ok(Delivery::RateLimited) => {
                    eprintln!("Channel email delivery limit reached");
                    return Ok(ExitCode::from(75));
                }
                Err(error) => {
                    eprintln!("Channel email delivery failed: {error}");
                    return Ok(ExitCode::from(75));
                }
            }
        }
        Mode::EmbeddedBots => {
            let storage_limit = optional_env("ZULIP_RUST_USER_STATE_SIZE_LIMIT")?
                .map_or(Ok(10_000_000), |limit| limit.parse())?;
            let giphy_origin = optional_env("ZULIP_RUST_NATIVE_GIPHY_ORIGIN")?
                .unwrap_or_else(|| "https://api.giphy.com".to_owned());
            let ca_bundle = optional_env("ZULIP_RUST_NATIVE_GIPHY_CA_BUNDLE")?
                .unwrap_or_else(|| "/etc/ssl/certs/ca-certificates.crt".to_owned());
            let settings =
                _zulip_backend::http::native_outgoing_webhooks::EmbeddedBotSettings::new(
                    storage_limit,
                    &giphy_origin,
                    ca_bundle,
                )?;
            _zulip_backend::http::native_outgoing_webhooks::watch_embedded_bots(
                &database,
                &config,
                broker,
                settings,
                shutdown_signal()?,
            )
            .await?;
        }
        Mode::OutgoingWebhooks => {
            let proxy = env::var("ZULIP_RUST_NATIVE_OUTGOING_WEBHOOK_PROXY")?;
            _zulip_backend::http::native_outgoing_webhooks::watch(
                &database,
                &config,
                broker,
                &proxy,
                shutdown_signal()?,
            )
            .await?
        }
        Mode::WebsitePreviews => {
            let proxy = env::var("ZULIP_RUST_NATIVE_WEBSITE_PREVIEW_PROXY")?;
            let media = PathBuf::from(
                env::var_os("ZULIP_RUST_NATIVE_WEBSITE_MEDIA_POLICY")
                    .ok_or("Website previews require a media proxy policy")?,
            );
            _zulip_backend::http::native_website_previews::watch(
                &database,
                broker,
                _zulip_backend::http::native_website_previews::Config {
                    origins: config.realm_urls,
                    cache: config.send_cache.expect("message cache is configured"),
                    media: _zulip_backend::markdown_media::VideoPreviewProxy::from_file(&media)?
                        .into(),
                    proxy,
                },
                shutdown_signal()?,
            )
            .await?;
        }
        Mode::LdapGroups => {
            let policy = PathBuf::from(env::var("ZULIP_RUST_NATIVE_LDAP_POLICY")?);
            let realm = optional_env("ZULIP_RUST_NATIVE_BROWSER_REALM")?.unwrap_or_default();
            let updated = _zulip_backend::http::native_ldap_groups::synchronize(
                &database, &realm, &policy, broker,
            )
            .await?;
            println!("LDAP group membership updates: {updated}");
        }
        Mode::LdapAvatars => {
            let realm = optional_env("ZULIP_RUST_NATIVE_BROWSER_REALM")?.unwrap_or_default();
            let policy = PathBuf::from(env::var("ZULIP_RUST_NATIVE_LDAP_POLICY")?);
            let cache = PathBuf::from(env::var("ZULIP_RUST_USER_SETTINGS_CACHE_MANIFEST")?);
            let profile = PathBuf::from(env::var("ZULIP_RUST_OWN_PROFILE_PILOT_DIR")?);
            let uploads = PathBuf::from(env::var("ZULIP_RUST_AVATAR_UPLOAD_CONFIG")?);
            let updated = _zulip_backend::http::native_ldap_avatars::synchronize(
                &database, &realm, &policy, &cache, &profile, &uploads, broker,
            )
            .await?;
            println!("Synchronized {updated} directory avatars.");
        }
        Mode::LdapEmails => {
            let policy = PathBuf::from(env::var("ZULIP_RUST_NATIVE_LDAP_POLICY")?);
            let cache = PathBuf::from(env::var("ZULIP_RUST_USER_SETTINGS_CACHE_MANIFEST")?);
            let profile = PathBuf::from(env::var("ZULIP_RUST_OWN_PROFILE_PILOT_DIR")?);
            let realm = optional_env("ZULIP_RUST_NATIVE_BROWSER_REALM")?.unwrap_or_default();
            let updated = _zulip_backend::http::native_ldap_emails::synchronize(
                &database, &realm, &policy, &cache, &profile, broker,
            )
            .await?;
            println!("LDAP delivery email updates: {updated}");
        }
        Mode::LdapAccountStatus => {
            let policy = PathBuf::from(env::var("ZULIP_RUST_NATIVE_LDAP_POLICY")?);
            let cache = PathBuf::from(env::var("ZULIP_RUST_USER_SETTINGS_CACHE_MANIFEST")?);
            let session_key = PathBuf::from(env::var("ZULIP_RUST_DJANGO_SECRET_KEY_FILE")?);
            let realm = optional_env("ZULIP_RUST_NATIVE_BROWSER_REALM")?.unwrap_or_default();
            let updated = _zulip_backend::http::native_ldap_lifecycle::synchronize(
                &database,
                &realm,
                &policy,
                &cache,
                broker,
                SessionConfig {
                    secret_file: &session_key,
                    backends: r#"["zproject.backends.ZulipLDAPAuthBackend"]"#,
                    cookie_name: "__Host-zulip-session",
                    csrf_cookie_name: "__Host-zulip-csrf",
                },
            )
            .await?;
            println!("LDAP account status updates: {updated}");
        }
        Mode::Ldap { fields } => {
            let policy =
                PathBuf::from(env::var_os("ZULIP_RUST_NATIVE_LDAP_POLICY").ok_or(
                    "Configure an LDAP policy before synchronizing directory profile names",
                )?);
            let cache = PathBuf::from(
                env::var_os("ZULIP_RUST_USER_SETTINGS_CACHE_MANIFEST")
                    .ok_or("LDAP profile synchronization requires the user cache policy")?,
            );
            let realm = optional_env("ZULIP_RUST_NATIVE_BROWSER_REALM")?.unwrap_or_default();
            let locale_dir = env::var_os("ZULIP_LOCALE_DIR")
                .map_or_else(|| PathBuf::from("locale"), PathBuf::from);
            let custom = if fields {
                Some(_zulip_backend::http::native_ldap_names::CustomFields {
                    settings: &config,
                    locales: &locale_dir,
                    notification_bot: notification_bot
                        .as_deref()
                        .ok_or("LDAP custom profile fields require a notification bot")?,
                })
            } else {
                None
            };
            let updated = _zulip_backend::http::native_ldap_names::synchronize(
                &database, &realm, &policy, &cache, broker, custom,
            )
            .await?;
            if fields {
                println!("Synchronized custom fields for {updated} directory profiles.");
            } else {
                println!("Synchronized {updated} directory profile names.");
            }
        }
        Mode::Native => {
            let subscriber_count_since_hours =
                optional_env("ZULIP_NATIVE_SUBSCRIBER_COUNT_SINCE_HOURS")?
                    .filter(|value| !value.is_empty())
                    .map_or(Ok(0), |value| value.parse())?;
            let soft_deactivation_cache =
                env::var_os("ZULIP_RUST_SOFT_DEACTIVATION_CACHE_MANIFEST").map(PathBuf::from);
            watch_native(
                &database,
                &config,
                broker,
                notification_bot.as_deref(),
                subscriber_count_since_hours,
                soft_deactivation_cache.as_deref(),
                shutdown_signal()?,
            )
            .await?
        }
        Mode::Django {
            executable,
            arguments,
        } => {
            let mut command = Command::new(executable);
            command.args(arguments);
            watch(
                &database,
                &config,
                broker,
                notification_bot.as_deref(),
                command,
                shutdown_signal()?,
            )
            .await?
        }
        Mode::Once => {
            let outcome =
                deliver_one(&database, &config, broker, notification_bot.as_deref()).await?;
            return Ok(match outcome {
                Outcome::Delivered => ExitCode::SUCCESS,
                Outcome::NoDueJob => ExitCode::from(3),
                Outcome::Delegate(_) => ExitCode::from(4),
            });
        }
    }
    Ok(ExitCode::SUCCESS)
}

enum ChannelEmailMode {
    Stdin,
    Smtp,
    Imap,
}

enum Mode {
    Once,
    Native,
    OutgoingWebhooks,
    EmbeddedBots,
    WebsitePreviews,
    Ldap {
        fields: bool,
    },
    LdapAccountStatus,
    LdapAvatars,
    LdapEmails,
    LdapGroups,
    ChannelEmail(ChannelEmailMode),
    Django {
        executable: OsString,
        arguments: Vec<OsString>,
    },
}
