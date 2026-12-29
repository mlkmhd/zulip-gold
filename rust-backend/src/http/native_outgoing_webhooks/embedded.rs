use std::collections::BTreeMap;

use serde_json::Value;
use tokio_postgres::{Row, Transaction};

use crate::draft_text::{is_python_whitespace, normalize_topic};

use super::super::bot_storage;
use super::{
    ActivityPublisher, AttachmentUse, Decision, EmbeddedBotSettings, Input, Reply,
    ScheduledWriteConfig, Target, WorkerError, channel_send, finish, normalize_body,
    prepare_send_body, reply_to_message, scheduled_permissions, virtual_fs::VirtualFs,
};

const FOLLOWUP_HELP: &str = "This plugin will allow users to flag messages as being follow-up items. \
Users should preface messages with \"@mention-bot\".

Before running this, make sure to create a stream called \"followup\" that your API user can send to.";

pub(super) async fn dispatch(
    tx: Transaction<'_>,
    activity: &ActivityPublisher,
    config: &ScheduledWriteConfig,
    job: &Row,
    ids: (i32, i64),
    client: (i32, &'static str),
    settings: &EmbeddedBotSettings,
) -> Result<(), WorkerError> {
    let bot: i32 = job.try_get("bot")?;
    match job.try_get::<_, &str>("name")? {
        "helloworld" => {
            return reply_to_message(
                tx,
                activity,
                config,
                job,
                ids,
                Reply::text("beep boop"),
                client,
            )
            .await;
        }
        "virtual_fs" => {
            let payload: Value = serde_json::from_str(job.try_get("payload")?)?;
            let source = payload["content"].as_str().unwrap_or_default();
            let content = if job.try_get::<_, Option<i64>>("channel")?.is_some() {
                strip_initial_mention(source, bot, job.try_get("bot_name")?)
            } else {
                Some(source)
            };
            if let Some(content) = content
                && let Some(sender) = payload["sender_email"].as_str()
                && let Some(key) = conversation_key(&payload["display_recipient"])
            {
                let Some(response) =
                    run_filesystem(&tx, bot, key, sender, content, settings.storage_limit).await?
                else {
                    finish(&tx, ids, bot).await?;
                    tx.commit().await?;
                    return Ok(());
                };
                return reply_to_message(
                    tx,
                    activity,
                    config,
                    job,
                    ids,
                    Reply::text(response),
                    client,
                )
                .await;
            }
        }
        "giphy" => {
            let payload: Value = serde_json::from_str(job.try_get("payload")?)?;
            let source = payload["content"].as_str().unwrap_or_default();
            let content = if job.try_get::<_, Option<i64>>("channel")?.is_some() {
                strip_initial_mention(source, bot, job.try_get("bot_name")?)
            } else {
                Some(source)
            };
            if let Some(keyword) = content
                && let Some(field) = tx.query_opt(
                    "SELECT value FROM zulip.zerver_botconfigdata WHERE bot_profile_id=$1 AND key='key'",
                    &[&bot],
                ).await?
                && let Some(response) = settings.giphy.reply(field.try_get(0)?, keyword.to_owned()).await?
            {
                return reply_to_message(tx, activity, config, job, ids, Reply::giphy(response), client)
                    .await;
            }
        }
        "followup" => {
            let payload: Value = serde_json::from_str(job.try_get("payload")?)?;
            let source = payload["content"].as_str().unwrap_or_default();
            let content = if job.try_get::<_, Option<i64>>("channel")?.is_some() {
                strip_initial_mention(source, bot, job.try_get("bot_name")?)
            } else {
                Some(source)
            };
            if let Some(content) = content {
                if let Some(response) = match content {
                    "" => Some(
                        "Please specify the message you want to send to followup stream after @mention-bot",
                    ),
                    "help" => Some(FOLLOWUP_HELP),
                    _ => None,
                } {
                    return reply_to_message(
                        tx,
                        activity,
                        config,
                        job,
                        ids,
                        Reply::text(response),
                        client,
                    )
                    .await;
                }
                if let Some(sender) = payload["sender_email"].as_str() {
                    let followup = FollowupMessage {
                        realm: job.try_get("realm_id")?,
                        bot,
                        sender,
                        content,
                    };
                    if let Some((target, content, body)) = followup.prepare(&tx, config).await? {
                        finish(&tx, ids, bot).await?;
                        let prepared = target
                            .prepare_webhook_reply(tx, config, bot, followup.realm, body)
                            .await?
                            .ok_or("Followup delivery lost access to its channel")?;
                        let cache = config
                            .send_cache
                            .as_ref()
                            .expect("message cache configured");
                        let input = Input::internal(content, Target::Channel(target));
                        prepared.send(&input, client, cache, activity).await?;
                        return Ok(());
                    }
                }
            }
        }
        _ => {}
    }
    finish(&tx, ids, bot).await?;
    tx.commit().await?;
    Ok(())
}

fn conversation_key(recipient: &Value) -> Option<String> {
    if let Some(channel) = recipient.as_str() {
        return Some(channel.to_owned());
    }
    let participants = recipient.as_array()?;
    let emails = participants
        .iter()
        .map(|participant| participant["email"].as_str())
        .collect::<Option<Vec<_>>>()?;
    Some(emails.join(" "))
}

async fn run_filesystem(
    tx: &Transaction<'_>,
    bot: i32,
    key: String,
    sender: &str,
    content: &str,
    limit: u64,
) -> Result<Option<String>, WorkerError> {
    bot_storage::lock_owner(tx, bot).await?;
    let row = tx
        .query_opt(
            "SELECT value FROM zulip.zerver_botstoragedata WHERE bot_profile_id=$1 AND key=$2",
            &[&bot, &key],
        )
        .await?;
    let mut filesystem = match row {
        Some(row) => serde_json::from_str::<VirtualFs>(row.try_get(0)?)?,
        None => VirtualFs::default(),
    };
    let response = filesystem.command(sender, content);
    let storage = BTreeMap::from([(key, filesystem.to_storage()?)]);
    if bot_storage::store_locked(tx, bot, storage, limit)
        .await?
        .is_some()
    {
        return Ok(None);
    }
    Ok(Some(format!("{sender}:\n{response}")))
}

fn strip_initial_mention<'a>(text: &'a str, bot: i32, name: &str) -> Option<&'a str> {
    let (mention, body) = text.strip_prefix("@**")?.split_once("**")?;
    if mention == name
        || mention
            .rsplit_once('|')
            .is_some_and(|(_, id)| id.parse::<i32>() == Ok(bot))
    {
        Some(body.trim_start_matches(is_python_whitespace))
    } else {
        None
    }
}

struct FollowupMessage<'a> {
    realm: i32,
    bot: i32,
    sender: &'a str,
    content: &'a str,
}

impl FollowupMessage<'_> {
    async fn prepare(
        &self,
        tx: &Transaction<'_>,
        config: &ScheduledWriteConfig,
    ) -> Result<
        Option<(
            channel_send::Target,
            String,
            super::super::scheduled_body::Body,
        )>,
        WorkerError,
    > {
        let Some(row) = tx
            .query_opt(
                "SELECT stream.id FROM zulip.zerver_stream stream
             WHERE stream.realm_id=$1 AND NOT stream.deactivated
               AND lower(stream.name)=lower(coalesce(
                 (SELECT field.value FROM zulip.zerver_botconfigdata field
                  WHERE field.bot_profile_id=$2 AND field.key='stream'), 'followup'))",
                &[&self.realm, &self.bot],
            )
            .await?
        else {
            return Ok(None);
        };
        let stream = row.try_get(0)?;
        let Some(topic) = normalize_topic(self.sender, 60) else {
            return Ok(None);
        };
        if !matches!(
            scheduled_permissions::channel(
                tx, self.bot, self.realm, stream, &topic, true, &mut None,
            )
            .await?,
            Decision::Checked(_)
        ) {
            return Ok(None);
        }
        let raw = format!("from {}: {}", self.sender, self.content);
        let Ok(content) = normalize_body(&raw, config.max_message_length) else {
            return Ok(None);
        };
        let origin = config
            .realm_urls
            .get(&self.realm)
            .ok_or("Missing Followup organization URL")?;
        let Some(body) = prepare_send_body(
            tx,
            config,
            self.realm,
            self.bot,
            &content,
            origin,
            AttachmentUse::Disabled,
        )
        .await?
        else {
            return Ok(None);
        };
        let target = channel_send::Target::for_stream_id(stream, topic.into_owned());
        Ok(Some((target, content.into_owned(), body.body)))
    }
}
