//! Dispatch native embedded bots and outgoing webhooks.

mod embedded;
pub(super) mod giphy;
mod virtual_fs;

use std::{error::Error, future::Future, time::Duration};

use serde_json::{Value, json};
use tokio_postgres::{Client, Error as DatabaseError, Row, Transaction};

use super::{
    ActivityConfig, ScheduledWriteConfig,
    activity::{ActivityPublisher, resolve_client},
    channel_send,
    message_send::{AttachmentUse, DirectMode, Input, Target, prepare_send_body},
    persisted_send::Widget,
    scheduled_permissions::{self, Decision},
};
use crate::{
    draft_text::normalize_body,
    outbound_post::{self, PostOptions},
    postgres_connection,
};

type WorkerError = Box<dyn Error + Send + Sync>;
const MAX_ATTEMPTS: i16 = 3;
const MAX_RESPONSE: usize = 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(10);
const RESPONSE_CLIENT: &str = "OutgoingWebhookResponse";
const CA_BUNDLE: &str = "/etc/ssl/certs/ca-certificates.crt";

pub(super) async fn enqueue(
    tx: &Transaction<'_>,
    message: i32,
    bots: &[i32],
    payload: &Value,
) -> Result<(), DatabaseError> {
    tx.execute(
        "INSERT INTO zulip.native_outgoing_webhook (message_id,service_id,payload)
         SELECT $1,service.id,CASE WHEN bot.bot_type=4 AND service.name='helloworld' THEN '' ELSE $3 END
         FROM zulip.zerver_service service JOIN zulip.zerver_userprofile bot ON bot.id=service.user_profile_id
         WHERE service.user_profile_id=ANY($2::integer[])
           AND ((bot.bot_type=3 AND service.interface IN (1,2)) OR (bot.bot_type=4 AND service.name IN ('helloworld','followup','virtual_fs','giphy')))
         ON CONFLICT DO NOTHING",
        &[&message, &bots, &payload.to_string()],
    )
    .await?;
    Ok(())
}

pub async fn watch(
    dsn: &str,
    config: &ScheduledWriteConfig,
    activity: ActivityConfig<'_>,
    proxy: &str,
    shutdown: impl Future<Output = ()>,
) -> Result<(), WorkerError> {
    let proxy_url =
        validate_url(proxy).ok_or("Configure an HTTP Smokescreen proxy for outgoing webhooks")?;
    if proxy_url.scheme() != "http" || proxy_url.path() != "/" || proxy_url.query().is_some() {
        return Err("The outgoing webhook proxy must be a plain HTTP proxy origin".into());
    }
    watch_bot_jobs(dsn, config, activity, WorkerMode::Webhook(proxy), shutdown).await
}

pub async fn watch_embedded_bots(
    dsn: &str,
    config: &ScheduledWriteConfig,
    activity: ActivityConfig<'_>,
    settings: EmbeddedBotSettings,
    shutdown: impl Future<Output = ()>,
) -> Result<(), WorkerError> {
    watch_bot_jobs(
        dsn,
        config,
        activity,
        WorkerMode::Embedded(&settings),
        shutdown,
    )
    .await
}

pub struct EmbeddedBotSettings {
    storage_limit: u64,
    giphy: giphy::Provider,
}

impl EmbeddedBotSettings {
    pub fn new(
        storage_limit: u64,
        giphy_origin: &str,
        ca_bundle: String,
    ) -> Result<Self, WorkerError> {
        Ok(Self {
            storage_limit,
            giphy: giphy::Provider::new(giphy_origin, ca_bundle)?,
        })
    }
}

#[derive(Clone, Copy)]
enum WorkerMode<'a> {
    Webhook(&'a str),
    Embedded(&'a EmbeddedBotSettings),
}

async fn watch_bot_jobs(
    dsn: &str,
    config: &ScheduledWriteConfig,
    activity: ActivityConfig<'_>,
    mode: WorkerMode<'_>,
    shutdown: impl Future<Output = ()>,
) -> Result<(), WorkerError> {
    let configuration = postgres_connection::local_config(dsn, "native message-triggered bot")
        .map_err(|error| error.to_string())?;
    let activity =
        ActivityPublisher::connect(activity, true, false, false, None, None, (false, false))
            .await
            .map_err(|error| error.to_string())?;
    let mut connection = postgres_connection::open(&configuration, false).await?;
    let name = match mode {
        WorkerMode::Webhook(_) => RESPONSE_CLIENT,
        WorkerMode::Embedded(_) => "Internal",
    };
    let response_client = (resolve_client(&connection, name).await?, name);
    tokio::pin!(shutdown);
    loop {
        let pause = match process(&mut connection, &activity, config, mode, response_client).await {
            Ok(true) => Duration::ZERO,
            Ok(false) => Duration::from_secs(1),
            Err(error) => {
                eprintln!("Native message-triggered bot job will retry: {error}");
                Duration::from_secs(10)
            }
        };
        tokio::select! {
            biased;
            _ = &mut shutdown => return Ok(()),
            () = tokio::time::sleep(pause) => {}
        }
    }
}

fn validate_url(value: &str) -> Option<url::Url> {
    let url = url::Url::parse(value).ok()?;
    (matches!(url.scheme(), "http" | "https")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none())
    .then_some(url)
}

async fn pending(tx: &Transaction<'_>, bot_type: i16) -> Result<Option<Row>, DatabaseError> {
    tx.query_opt(
        "SELECT q.message_id,q.service_id,q.payload,q.attempts,q.reply,q.reply_widget,
                service.interface,service.base_url,service.token,service.name,
                message.realm_id,message.subject,channel.id AS channel,
                bot.id AS bot,bot.email AS bot_email,bot.full_name AS bot_name,
                CASE WHEN recipient.type=3 THEN ARRAY(
                    SELECT membership.user_profile_id FROM zulip.zerver_subscription membership
                    WHERE membership.recipient_id=recipient.id AND membership.active
                          AND membership.user_profile_id<>bot.id
                    ORDER BY membership.user_profile_id
                ) ELSE ARRAY[message.sender_id] END AS recipients,
                (NOT realm.deactivated
                 AND bot.realm_id=realm.id AND bot.is_active AND bot.is_bot
                 AND sender.realm_id=realm.id AND NOT sender.is_bot AND sender.is_active
                 AND (public_channel.visible OR EXISTS (SELECT FROM zulip.zerver_usermessage receipt
                      WHERE receipt.message_id=message.id AND receipt.user_profile_id=bot.id))
                 AND (recipient.type=1
                   OR (recipient.type=2 AND channel.id IS NOT NULL AND NOT channel.deactivated
                       AND (public_channel.visible OR EXISTS (SELECT FROM zulip.zerver_subscription subscription
                            WHERE subscription.recipient_id=recipient.id AND subscription.active
                              AND subscription.is_user_active AND subscription.user_profile_id=bot.id)))
                   OR (recipient.type=3 AND (SELECT count(*) FROM zulip.zerver_subscription subscription
                      WHERE subscription.recipient_id=recipient.id AND subscription.active
                        AND subscription.user_profile_id IN (bot.id,sender.id)) = 2
                     AND NOT EXISTS (
                     SELECT FROM zulip.zerver_subscription membership
                     JOIN zulip.zerver_userprofile participant ON participant.id=membership.user_profile_id
                     WHERE membership.recipient_id=recipient.id AND membership.active
                        AND (participant.realm_id<>realm.id OR NOT participant.is_active
                             OR participant.is_mirror_dummy OR participant.role=600)
                 )))) AS eligible
         FROM zulip.native_outgoing_webhook q
         JOIN zulip.zerver_service service ON service.id=q.service_id
         JOIN zulip.zerver_message message ON message.id=q.message_id
         JOIN zulip.zerver_recipient recipient ON recipient.id=message.recipient_id
         LEFT JOIN zulip.zerver_stream channel ON recipient.type=2 AND channel.recipient_id=recipient.id
                                              AND channel.realm_id=message.realm_id
         JOIN zulip.zerver_realm realm ON realm.id=message.realm_id
         JOIN zulip.zerver_userprofile bot ON bot.id=service.user_profile_id
         JOIN zulip.zerver_userprofile sender ON sender.id=message.sender_id
         CROSS JOIN LATERAL (SELECT channel.id IS NOT NULL AND bot.role<>600
                AND (NOT channel.invite_only OR channel.is_web_public) AS visible) public_channel
         WHERE bot.bot_type=$1 AND NOT q.handled AND q.next_attempt<=statement_timestamp()
         ORDER BY q.next_attempt,q.message_id,q.service_id LIMIT 1 FOR UPDATE OF q SKIP LOCKED",
        &[&bot_type],
    ).await
}

async fn process(
    connection: &mut Client,
    activity: &ActivityPublisher,
    config: &ScheduledWriteConfig,
    mode: WorkerMode<'_>,
    response_client: (i32, &'static str),
) -> Result<bool, WorkerError> {
    let tx = connection.transaction().await?;
    let bot_type = match mode {
        WorkerMode::Webhook(_) => 3,
        WorkerMode::Embedded(_) => 4,
    };
    let Some(job) = pending(&tx, bot_type).await? else {
        return Ok(false);
    };
    let ids = (job.try_get("message_id")?, job.try_get("service_id")?);
    let channel: Option<i64> = job.try_get("channel")?;
    let realm: i32 = job.try_get("realm_id")?;
    let bot: i32 = job.try_get("bot")?;
    if job.try_get::<_, Option<bool>>("eligible")? != Some(true) {
        finish(&tx, ids, bot).await?;
        tx.commit().await?;
        return Ok(true);
    }
    if let Some(channel) = channel
        && !matches!(
            scheduled_permissions::channel(
                &tx,
                bot,
                realm,
                channel,
                job.try_get("subject")?,
                true,
                &mut None,
            )
            .await?,
            Decision::Checked(_)
        )
    {
        finish(&tx, ids, bot).await?;
        tx.commit().await?;
        return Ok(true);
    }
    if let Some(reply) = job.try_get::<_, Option<String>>("reply")? {
        let widget = job
            .try_get::<_, Option<&str>>("reply_widget")?
            .map(serde_json::from_str::<Value>)
            .transpose()?
            .as_ref()
            .and_then(Widget::choices);
        reply_to_message(
            tx,
            activity,
            config,
            &job,
            ids,
            Reply {
                content: reply,
                widget,
                giphy_media: false,
            },
            response_client,
        )
        .await?;
        return Ok(true);
    }
    let proxy = match mode {
        WorkerMode::Webhook(proxy) => proxy,
        WorkerMode::Embedded(settings) => {
            embedded::dispatch(tx, activity, config, &job, ids, response_client, settings).await?;
            return Ok(true);
        }
    };
    let interface: i16 = job.try_get("interface")?;
    let Some(origin) = config.realm_urls.get(&realm) else {
        return Err("Missing realm URL for outgoing webhooks".into());
    };
    let outcome = match (interface, channel) {
        (2, None) => {
            Outcome::text("Failure! Slack outgoing webhooks don't support direct messages.")
        }
        (1 | 2, _) => request(&job, proxy, origin, interface).await?,
        _ => Outcome::Done,
    };
    match outcome {
        Outcome::Reply(reply) => set_reply(&tx, ids, &reply).await?,
        Outcome::Done => finish(&tx, ids, job.try_get("bot")?).await?,
        Outcome::Retry => {
            if job.try_get::<_, i16>("attempts")? + 1 >= MAX_ATTEMPTS {
                set_reply(&tx, ids, &Reply::text("Failure! Bot is unavailable")).await?;
            } else {
                tx.execute(
                    "UPDATE zulip.native_outgoing_webhook SET attempts=attempts+1,
                     next_attempt=statement_timestamp()+interval '10 seconds'
                     WHERE message_id=$1 AND service_id=$2",
                    &[&ids.0, &ids.1],
                )
                .await?;
            }
        }
    }
    tx.commit().await?;
    Ok(true)
}

enum Outcome {
    Reply(Reply),
    Done,
    Retry,
}

struct Reply {
    content: String,
    widget: Option<Widget>,
    giphy_media: bool,
}

impl Reply {
    fn text(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            widget: None,
            giphy_media: false,
        }
    }

    fn giphy(content: String) -> Self {
        let giphy_media = content.ends_with(giphy::ATTRIBUTION);
        Self {
            content,
            widget: None,
            giphy_media,
        }
    }
}

impl Outcome {
    fn text(content: impl Into<String>) -> Self {
        Self::Reply(Reply::text(content))
    }
}

async fn request(
    job: &Row,
    proxy: &str,
    origin: &str,
    interface: i16,
) -> Result<Outcome, WorkerError> {
    let Some(url) = validate_url(job.try_get("base_url")?) else {
        return Ok(Outcome::text(
            "Failure! The outgoing webhook URL is invalid.",
        ));
    };
    let mut message: Value = serde_json::from_str(job.try_get("payload")?)?;
    if let Some(fields) = message.as_object_mut() {
        fields.retain(|name, _| {
            matches!(
                name.as_str(),
                "id" | "sender_id"
                    | "sender_full_name"
                    | "sender_email"
                    | "recipient_id"
                    | "type"
                    | "display_recipient"
                    | "timestamp"
                    | "client"
                    | "content"
                    | "rendered_content"
                    | "reactions"
                    | "submessages"
                    | "subject"
                    | "is_me_message"
                    | "topic_links"
                    | "stream_id"
            )
        });
        fields.insert("content_type".into(), json!("text/x-markdown"));
    }
    let token: &str = job.try_get("token")?;
    let channel: Option<i64> = job.try_get("channel")?;
    let slack = interface == 2;
    let (body, content_type) = if slack {
        let realm: i32 = job.try_get("realm_id")?;
        let channel = channel.ok_or("Slack webhook request requires a channel")?;
        let timestamp = message["timestamp"]
            .as_i64()
            .unwrap_or_default()
            .to_string();
        let host = origin.split_once("://").expect("validated realm URL").1;
        let params = [
            ("token", token),
            ("team_id", &format!("T{realm}")),
            ("team_domain", host),
            ("channel_id", &format!("C{channel}")),
            (
                "channel_name",
                message["display_recipient"].as_str().unwrap_or_default(),
            ),
            ("thread_ts", &timestamp),
            ("timestamp", &timestamp),
            ("user_id", &format!("U{}", message["sender_id"])),
            (
                "user_name",
                message["sender_full_name"].as_str().unwrap_or_default(),
            ),
            ("text", message["content"].as_str().unwrap_or_default()),
            ("trigger_word", "mention"),
            ("service_id", &job.try_get::<_, i32>("bot")?.to_string()),
        ];
        (
            form_urlencoded::Serializer::new(String::new())
                .extend_pairs(params)
                .finish()
                .into_bytes(),
            "application/x-www-form-urlencoded",
        )
    } else {
        let payload = json!({
            "data": message["content"], "message": message,
            "bot_email": job.try_get::<_, &str>("bot_email")?,
            "bot_full_name": job.try_get::<_, &str>("bot_name")?,
            "token": token,
            "trigger": if channel.is_some() { "mention" } else { "direct_message" },
        });
        (serde_json::to_vec(&payload)?, "application/json")
    };
    let proxy = proxy.to_owned();
    let response = tokio::task::spawn_blocking(move || {
        outbound_post::post(
            url.as_str(),
            &body,
            vec![
                ("Content-Type".into(), content_type.into()),
                ("User-Agent".into(), "ZulipOutgoingWebhook".into()),
            ],
            PostOptions {
                ca_bundle: CA_BUNDLE,
                proxy: Some((&proxy, "webhook")),
                connect_timeout: Some(TIMEOUT),
                deadline: Some(TIMEOUT),
                idle_timeout: Some(TIMEOUT),
                response_limit: Some(MAX_RESPONSE),
                decode_compression: true,
            },
            || true,
        )
    })
    .await?;
    let Ok(response) = response else {
        return Ok(Outcome::Retry);
    };
    if !(200..300).contains(&response.status) {
        return Ok(Outcome::text(format!(
            "Failure! Third party responded with {}",
            response.status
        )));
    }
    let Some(result) = serde_json::from_slice::<Value>(&response.body).ok() else {
        return Ok(Outcome::text("Failure! Invalid JSON in response"));
    };
    if result == "" || result["response_not_required"] == true {
        return Ok(Outcome::Done);
    }
    if !result.is_object() {
        return Ok(Outcome::text("Failure! Invalid response format"));
    }
    let content = if slack {
        result.get("text")
    } else {
        result
            .get("response_string")
            .or_else(|| result.get("content"))
    };
    let Some(content) = content
        .and_then(Value::as_str)
        .filter(|content| !content.trim().is_empty())
    else {
        return Ok(Outcome::Done);
    };
    let widget = match result
        .get("widget_content")
        .filter(|value| !slack && !value.is_null())
    {
        Some(value) => {
            let Some(widget) = Widget::choices(value) else {
                return Ok(Outcome::text("Failure! Invalid widget content"));
            };
            Some(widget)
        }
        None => None,
    };
    Ok(Outcome::Reply(Reply {
        content: content.to_owned(),
        widget,
        giphy_media: false,
    }))
}

async fn set_reply(
    tx: &Transaction<'_>,
    ids: (i32, i64),
    reply: &Reply,
) -> Result<(), DatabaseError> {
    let widget = reply
        .widget
        .as_ref()
        .map(|value| serde_json::to_string(value).expect("widget serializes"));
    tx.execute(
        "UPDATE zulip.native_outgoing_webhook SET reply=$3, reply_widget=$4
         WHERE message_id=$1 AND service_id=$2",
        &[&ids.0, &ids.1, &reply.content, &widget],
    )
    .await?;
    Ok(())
}

async fn finish(tx: &Transaction<'_>, ids: (i32, i64), bot: i32) -> Result<(), DatabaseError> {
    tx.execute(
        "UPDATE zulip.native_outgoing_webhook SET handled=true,payload='',reply=NULL,reply_widget=NULL WHERE message_id=$1 AND service_id=$2",
        &[&ids.0, &ids.1],
    ).await?;
    tx.execute(
        "UPDATE zulip.zerver_usermessage SET flags=flags|1 WHERE message_id=$1 AND user_profile_id=$2
         AND NOT EXISTS (SELECT FROM zulip.native_outgoing_webhook pending
            JOIN zulip.zerver_service service ON service.id=pending.service_id
            WHERE pending.message_id=$1 AND service.user_profile_id=$2 AND NOT pending.handled)",
        &[&ids.0, &bot],
    ).await?;
    Ok(())
}

async fn reply_to_message(
    tx: Transaction<'_>,
    activity: &ActivityPublisher,
    config: &ScheduledWriteConfig,
    job: &Row,
    ids: (i32, i64),
    reply: Reply,
    client: (i32, &'static str),
) -> Result<(), WorkerError> {
    let bot: i32 = job.try_get("bot")?;
    let realm: i32 = job.try_get("realm_id")?;
    let Some(origin) = config.realm_urls.get(&realm) else {
        return Err("Missing realm URL for outgoing webhook reply".into());
    };
    let normalized = normalize_body(&reply.content, config.max_message_length).ok();
    let mut content = normalized
        .as_deref()
        .unwrap_or("Failure! Invalid message content in response");
    let media_link = reply
        .giphy_media
        .then_some(content.strip_suffix(giphy::ATTRIBUTION))
        .flatten();
    let mut rendered = prepare_send_body(
        &tx,
        config,
        realm,
        bot,
        media_link.unwrap_or(content),
        origin,
        if media_link.is_some() {
            AttachmentUse::GiphyReply
        } else {
            AttachmentUse::Disabled
        },
    )
    .await?;
    if media_link.is_some()
        && let Some(rendered) = rendered.as_mut()
    {
        content.clone_into(&mut rendered.body.content);
        rendered.body.html.push_str(giphy::ATTRIBUTION_HTML);
    }
    if rendered.is_none() {
        content = "Failure! Invalid message content in response";
        rendered = prepare_send_body(
            &tx,
            config,
            realm,
            bot,
            content,
            origin,
            AttachmentUse::Disabled,
        )
        .await?;
    }
    let rendered = rendered.ok_or("Could not render the outgoing webhook response")?;
    finish(&tx, ids, bot).await?;
    let cache = config
        .send_cache
        .as_ref()
        .expect("message cache configured");
    if let Some(stream) = job.try_get::<_, Option<i64>>("channel")? {
        let target = channel_send::Target::for_stream_id(stream, job.try_get("subject")?);
        let prepared = target
            .prepare_webhook_reply(tx, config, bot, realm, rendered.body)
            .await?
            .ok_or("Outgoing webhook response lost access to the channel")?;
        let mut input = Input::internal(content.to_owned(), Target::Channel(target));
        input.widget = reply.widget;
        prepared.send(&input, client, cache, activity).await?;
        return Ok(());
    }
    let recipients: Vec<i32> = job.try_get("recipients")?;
    let mut input = Input::internal_direct_to(content.to_owned(), recipients.clone());
    input.widget = reply.widget;
    let prepared = input
        .prepare_direct(
            tx,
            config,
            bot,
            realm,
            &recipients,
            DirectMode::WebhookReply(rendered.body),
        )
        .await?;
    let prepared =
        prepared.ok_or("Outgoing webhook response lost access to the direct conversation")?;
    prepared.send(&input, client, cache, activity).await?;
    Ok(())
}
