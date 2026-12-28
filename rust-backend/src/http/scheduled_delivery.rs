use std::{
    error::Error,
    future::{Future, pending, ready},
    path::Path,
    time::{Duration, SystemTime},
};

use tokio::process::Command;
use tokio_postgres::{Client, Error as DatabaseError, Row, Transaction};

use super::{
    ActivityConfig, ScheduledWriteConfig,
    activity::ActivityPublisher,
    channel_inactivity, channel_send, full_member_maintenance,
    message_render::Snapshot,
    message_send::{DirectMode, Input, Prepared, Target},
    reminder_write::{format_reminder, reminder_target},
    scheduled_messages::JobKind,
    soft_deactivation,
};
use crate::{
    draft_recipients::is_cross_realm_bot, draft_text::normalize_body, postgres_connection,
    reminder_context::normalize_note,
};

const CHANNEL: i16 = 2;
const DIRECT_MESSAGE_GROUP: i16 = 3;

type DeliveryError = Box<dyn Error + Send + Sync>;

#[derive(Clone, Copy)]
pub(super) struct Completion {
    id: i64,
    owner: i32,
    kind: JobKind,
}

pub(super) struct Removal<'a> {
    job: Completion,
    queue: &'a str,
}

impl<'a> Removal<'a> {
    pub(super) async fn prepare(
        job: Option<Completion>,
        activity: &'a ActivityPublisher,
        realm: i32,
    ) -> Result<Option<Self>, DeliveryError> {
        let Some(job) = job else {
            return Ok(None);
        };
        let queue = activity
            .notification_queue(realm, job.owner)
            .await
            .ok_or("no scheduled job owner queue")?;
        Ok(Some(Self { job, queue }))
    }

    pub(super) async fn record(
        &self,
        transaction: &Transaction<'_>,
        message: i32,
    ) -> Result<(), DeliveryError> {
        let updated = transaction
            .execute(
                "UPDATE zulip.zerver_scheduledmessage SET delivered=true, delivered_message_id=$2
                 WHERE id=$1::bigint AND NOT delivered AND NOT failed",
                &[&self.job.id, &message],
            )
            .await?;
        if updated != 1 {
            return Err("Scheduled job changed during delivery".into());
        }
        Ok(())
    }

    pub(super) async fn publish(self, activity: &ActivityPublisher) -> Result<(), DeliveryError> {
        activity
            .notify_user(
                self.queue,
                self.job.owner,
                self.job.kind.removed_event(self.job.id),
            )
            .await
    }
}

pub enum Outcome {
    Delivered,
    NoDueJob,
    Delegate(i64),
}

/// Attempt the oldest due job, using the same row lock as the Django worker.
/// A delegated job has no committed changes.
pub async fn deliver_one(
    dsn: &str,
    config: &ScheduledWriteConfig,
    broker: ActivityConfig<'_>,
    notification_bot: Option<&str>,
) -> Result<Outcome, DeliveryError> {
    config.validate().map_err(|error| error.to_string())?;
    let database = postgres_connection::local_config(dsn, "zulip-scheduled-worker")
        .map_err(|error| error.to_string())?;
    let mut database = postgres_connection::open(&database, false).await?;
    deliver(&mut database, config, broker, notification_bot, None).await
}

pub async fn watch(
    dsn: &str,
    config: &ScheduledWriteConfig,
    broker: ActivityConfig<'_>,
    notification_bot: Option<&str>,
    mut django: Command,
    shutdown: impl Future<Output = ()>,
) -> Result<(), DeliveryError> {
    #[cfg(unix)]
    django.process_group(0);
    django
        .env_remove("ZULIP_RUST_AMQP_URL")
        .env_remove("ZULIP_RUST_DATABASE_URL")
        .kill_on_drop(true);

    watch_jobs(
        dsn,
        config,
        broker,
        notification_bot,
        Some(django),
        shutdown,
    )
    .await
}

pub async fn watch_native(
    dsn: &str,
    config: &ScheduledWriteConfig,
    broker: ActivityConfig<'_>,
    notification_bot: Option<&str>,
    subscriber_count_since_hours: i32,
    soft_deactivation_cache: Option<&Path>,
    shutdown: impl Future<Output = ()>,
) -> Result<(), DeliveryError> {
    let cleanup = postgres_connection::local_config(dsn, "zulip-scheduled-worker")
        .map_err(|error| error.to_string())?;
    let day = Duration::from_secs(24 * 60 * 60);
    tokio::select! {
        result = watch_jobs(dsn, config, broker, notification_bot, None, shutdown) => result,
        () = periodic_maintenance(&cleanup, day, "Expired session cleanup", async |database| {
            database.execute(include_str!("../../sql/clear_expired_sessions.sql"), &[]).await?;
            Ok(())
        }) => Ok(()),
        () = periodic_maintenance(&cleanup, day, "Channel subscriber count reconciliation", async |database| {
            reconcile_subscriber_counts(database, subscriber_count_since_hours).await?;
            Ok(())
        }) => Ok(()),
        () = periodic_maintenance(&cleanup, 7 * day, "Channel inactivity cleanup", async |database| {
            channel_inactivity::reconcile(database, broker).await
        }) => Ok(()),
        () = periodic_maintenance(&cleanup, Duration::from_secs(60 * 60), "Full member reconciliation", async |database| {
            full_member_maintenance::reconcile(database, broker).await
        }) => Ok(()),
        () = async {
            if let Some(path) = soft_deactivation_cache {
                periodic_maintenance(&cleanup, day, "Soft deactivation", async |database| {
                    soft_deactivation::reconcile(database, path).await
                }).await;
            } else {
                pending::<()>().await;
            }
        } => Ok(()),
    }
}

async fn periodic_maintenance(
    connection: &tokio_postgres::Config,
    interval: Duration,
    job_name: &str,
    run: impl AsyncFn(&mut Client) -> Result<(), DeliveryError>,
) {
    loop {
        let result = async {
            let mut database = postgres_connection::open(connection, false).await?;
            run(&mut database).await
        }
        .await;
        let delay = match result {
            Ok(_) => interval,
            Err(error) => {
                eprintln!("{job_name} failed: {error}");
                Duration::from_secs(60)
            }
        };
        tokio::time::sleep(delay).await;
    }
}

async fn reconcile_subscriber_counts(
    database: &Client,
    since_hours: i32,
) -> Result<(), DatabaseError> {
    database
        .query_one(
            "SELECT set_config('zulip.subscriber_count_since_hours', $1::integer::text, false)",
            &[&since_hours],
        )
        .await?;
    let channels = database
        .query(
            include_str!("../../sql/reconcile_subscriber_counts.sql"),
            &[],
        )
        .await?;
    for channel in channels {
        database.batch_execute(channel.try_get(0)?).await?;
    }
    Ok(())
}

async fn watch_jobs(
    dsn: &str,
    config: &ScheduledWriteConfig,
    broker: ActivityConfig<'_>,
    notification_bot: Option<&str>,
    mut django: Option<Command>,
    shutdown: impl Future<Output = ()>,
) -> Result<(), DeliveryError> {
    config.validate().map_err(|error| error.to_string())?;
    let connection = postgres_connection::local_config(dsn, "zulip-scheduled-worker")
        .map_err(|error| error.to_string())?;
    let mut database = postgres_connection::open(&connection, false).await?;
    let mut after_id = None;

    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            biased;
            _ = &mut shutdown => return Ok(()),
            _ = ready(()) => {}
        }
        if database.is_closed() {
            database = postgres_connection::open(&connection, false).await?;
        }
        match deliver(&mut database, config, broker, notification_bot, after_id).await? {
            Outcome::Delivered => continue,
            Outcome::Delegate(job_id) => {
                let Some(django) = &mut django else {
                    eprintln!("Scheduled job {job_id} is pending native delivery support");
                    after_id = Some(job_id);
                    continue;
                };
                let status = django.status().await?;
                match status.code() {
                    Some(0) => continue,
                    Some(3) => {}
                    _ => {
                        return Err(
                            format!("Django scheduled job processor exited with {status}").into(),
                        );
                    }
                }
            }
            Outcome::NoDueJob => {}
        }
        let elapsed = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)?;
        after_id = None;
        let seconds = Duration::new(elapsed.as_secs() % 60, elapsed.subsec_nanos());
        tokio::select! {
            _ = &mut shutdown => return Ok(()),
            _ = tokio::time::sleep(Duration::from_secs(60) - seconds) => {}
        }
    }
}

async fn deliver(
    database: &mut Client,
    config: &ScheduledWriteConfig,
    broker: ActivityConfig<'_>,
    notification_bot: Option<&str>,
    after_id: Option<i64>,
) -> Result<Outcome, DeliveryError> {
    let cache = config
        .send_cache
        .as_ref()
        .ok_or("Message send cache is required")?;
    let transaction = database.transaction().await?;
    let Some(job) = transaction
        .query_opt(
            "WITH due AS MATERIALIZED (
             SELECT id, sender_id, realm_id, recipient_id, sending_client_id,
                    content, delivery_type, stream_id, subject, has_attachment, read_by_sender,
                    scheduled_timestamp, reminder_target_message_id, reminder_note
             FROM zulip.zerver_scheduledmessage
             WHERE NOT delivered AND NOT failed AND scheduled_timestamp <= statement_timestamp()
               AND ($1::bigint IS NULL OR id > $1)
             ORDER BY id LIMIT 1 FOR NO KEY UPDATE
         )
         SELECT due.id::bigint AS job_id, due.*, recipient.type AS recipient_type, client.name,
                clock_timestamp() <= due.scheduled_timestamp + interval '10 minutes' AS on_time
         FROM due
         JOIN zulip.zerver_recipient recipient ON recipient.id = due.recipient_id
         JOIN zulip.zerver_client client ON client.id = due.sending_client_id",
            &[&after_id],
        )
        .await?
    else {
        return Ok(Outcome::NoDueJob);
    };

    let job_id = job.try_get("job_id")?;
    let owner = job.try_get("sender_id")?;
    let realm = job.try_get("realm_id")?;
    let kind = match job.try_get::<_, i16>("delivery_type")? {
        kind if kind == JobKind::Message as i16 => JobKind::Message,
        kind if kind == JobKind::Reminder as i16 => JobKind::Reminder,
        _ => return Ok(Outcome::Delegate(job_id)),
    };
    let completion = Completion {
        id: job_id,
        owner,
        kind,
    };
    let prepared = match kind {
        JobKind::Message => prepare_message(transaction, config, &job, completion, realm).await?,
        JobKind::Reminder => {
            if job.try_get::<_, bool>("has_attachment")? {
                return Ok(Outcome::Delegate(job_id));
            }
            let Some(bot_email) = notification_bot else {
                return Ok(Outcome::Delegate(job_id));
            };
            prepare_reminder(transaction, config, &job, completion, realm, bot_email).await?
        }
    };
    let Some((input, prepared, client)) = prepared else {
        return Ok(Outcome::Delegate(job_id));
    };
    let activity = ActivityPublisher::connect(
        broker,
        true,
        config.inline_image_preview.is_some(),
        false,
        None,
        None,
        (false, false),
    )
    .await
    .map_err(|error| error.to_string())?;
    prepared.send(&input, client, cache, &activity).await?;
    Ok(Outcome::Delivered)
}

type PreparedDelivery<'tx, 'job> = (Input, Prepared<'tx>, (i32, &'job str));

async fn prepare_message<'tx, 'job>(
    transaction: Transaction<'tx>,
    config: &ScheduledWriteConfig,
    job: &'job Row,
    completion: Completion,
    realm: i32,
) -> Result<Option<PreparedDelivery<'tx, 'job>>, DatabaseError> {
    let content: &str = job.try_get("content")?;
    if !job.try_get::<_, bool>("on_time")? {
        return Ok(None);
    }

    let recipient: i32 = job.try_get("recipient_id")?;
    let has_attachment: bool = job.try_get("has_attachment")?;
    let target = match (job.try_get("recipient_type")?, job.try_get("stream_id")?) {
        (CHANNEL, Some(stream)) => {
            let Some(channel) = channel_send::Target::scheduled(stream, job.try_get("subject")?)
            else {
                return Ok(None);
            };
            Target::Channel(channel)
        }
        (DIRECT_MESSAGE_GROUP, None) => {
            let members = transaction
                .query(
                    "SELECT user_profile_id FROM zulip.zerver_subscription WHERE recipient_id = $1",
                    &[&recipient],
                )
                .await?
                .into_iter()
                .map(|row| row.try_get(0))
                .collect::<Result<Vec<i32>, _>>()?;
            if !members.contains(&completion.owner) {
                return Ok(None);
            }
            Target::Direct(members)
        }
        _ => return Ok(None),
    };
    let Some(input) = Input::scheduled(
        content,
        target,
        job.try_get("read_by_sender")?,
        config.max_message_length,
        has_attachment && config.inline_image_preview.is_some(),
    ) else {
        return Ok(None);
    };
    let Some(prepared) = input
        .prepare(transaction, config, completion.owner, realm)
        .await?
        .and_then(|prepared| prepared.for_scheduled_job(completion, recipient, has_attachment))
    else {
        return Ok(None);
    };
    Ok(Some((
        input,
        prepared,
        (job.try_get("sending_client_id")?, job.try_get("name")?),
    )))
}

async fn prepare_reminder<'tx>(
    transaction: Transaction<'tx>,
    config: &ScheduledWriteConfig,
    job: &Row,
    completion: Completion,
    realm: i32,
    bot_email: &str,
) -> Result<Option<PreparedDelivery<'tx, 'static>>, DatabaseError> {
    let bot_email = bot_email.trim();
    if !config
        .cross_realm_bot_emails
        .as_ref()
        .is_some_and(|emails| is_cross_realm_bot(bot_email, emails))
    {
        return Ok(None);
    }
    let (Some(target), Some(origin)) = (
        job.try_get::<_, Option<i32>>("reminder_target_message_id")?,
        config.realm_urls.get(&realm),
    ) else {
        return Ok(None);
    };
    let owner = completion.owner;
    let Some(bot) = transaction
        .query_opt(
            "SELECT bot.id, client.id
             FROM zulip.zerver_userprofile owner
             JOIN zulip.zerver_realm realm ON realm.id = owner.realm_id
             JOIN zulip.zerver_userprofile bot ON upper(bot.email::text) = upper($3::text)
             JOIN zulip.zerver_client client ON client.name = 'Internal'
             WHERE owner.id = $1 AND realm.id = $2 AND NOT realm.deactivated
               AND owner.is_active AND NOT owner.is_bot AND owner.default_language = 'en'
               AND bot.is_active AND bot.is_bot AND bot.bot_type = 1",
            &[&owner, &realm, &bot_email],
        )
        .await?
    else {
        return Ok(None);
    };
    let notifier = bot.try_get(0)?;
    let client = bot.try_get(1)?;
    let note: Option<&str> = job.try_get("reminder_note")?;
    let note = note.unwrap_or_default();
    let Some(note) = normalize_note(note, config.reminder_note_limit.unwrap_or_default()) else {
        return Ok(None);
    };
    let content = match reminder_target(&transaction, owner, realm, target).await? {
        Some(row) => {
            let Some(content) =
                format_reminder(&row, target, origin, note, config.max_message_length)?
            else {
                return Ok(None);
            };
            content
        }
        None if !transaction
            .query_one(
                "SELECT EXISTS(SELECT 1 FROM zulip.zerver_message WHERE id = $1)",
                &[&target],
            )
            .await?
            .try_get::<_, bool>(0)? =>
        {
            job.try_get("content")?
        }
        // An existing target can fail the visibility check or use an unsupported
        // format. Django resolves both cases against its full access rules.
        _ => return Ok(None),
    };
    let Ok(content) = normalize_body(&content, config.max_message_length) else {
        return Ok(None);
    };
    if content
        .match_indices('@')
        .any(|(index, _)| !content[index..].starts_with("@_**"))
    {
        return Ok(None);
    }
    let Some(snapshot) = Snapshot::load(&transaction, config, realm, owner, &content).await? else {
        return Ok(None);
    };
    let Some(body) = snapshot.render(content.into_owned(), Some(origin), &snapshot.rules()?) else {
        return Ok(None);
    };
    if !body.uploads.is_empty()
        || body.html.contains("<img ")
        || !reminder_links(&body.html, origin, target)
    {
        return Ok(None);
    }
    let input = Input::internal_direct(body.content.clone(), owner);
    let Some(prepared) = input
        .prepare_direct(
            transaction,
            config,
            notifier,
            realm,
            &[owner],
            DirectMode::BotMessage(body),
        )
        .await?
    else {
        return Ok(None);
    };
    Ok(Some((
        input,
        Prepared::Direct(prepared.for_scheduled_job(completion)),
        (client, "Internal"),
    )))
}

fn reminder_links(html: &str, origin: &str, target: i32) -> bool {
    let near = format!("/near/{target}");
    let with = format!("/with/{target}");
    let mut links = html.split("<a ").skip(1).peekable();
    links.peek().is_some()
        && links.all(|link| {
            let Some((_, rest)) = link.split_once("href=\"") else {
                return false;
            };
            let Some((url, _)) = rest.split_once('"') else {
                return false;
            };
            let relative = url.strip_prefix(origin).unwrap_or(url);
            let fragment = relative.strip_prefix('/').unwrap_or(relative);
            fragment.starts_with("#narrow/")
                && (fragment.ends_with(&near) || fragment.ends_with(&with))
        })
}
