use serde_json::Value;
use tokio_postgres::{Error, Transaction};

use crate::draft_text::is_python_whitespace;
use crate::http::{
    ScheduledWriteConfig,
    activity::ActivityPublisher,
    api_key_write::CacheManifest,
    locale::Locales,
    message_send::{self, DirectMode, Input},
    scheduled_body::Body,
    user_settings_write::UserCache,
};

use super::{Policy, RoleMessages};

pub(super) struct ProfileUpdate {
    pub cache: UserCache,
    pub events: Vec<(Vec<i32>, Value)>,
}

pub(super) struct ProfileNotice {
    input: Input,
    body: Body,
    sender: i32,
    client: i32,
    target: i32,
}

impl ProfileNotice {
    pub(super) async fn prepare(
        tx: &Transaction<'_>,
        policy: &Policy,
        messages: &RoleMessages,
        target: i32,
        content: String,
    ) -> Result<Option<Self>, Error> {
        let messages = &messages.settings;
        if messages.realm_urls.get(&policy.realm_id) != Some(&policy.origin)
            || content.chars().count() > messages.max_message_length
        {
            return Ok(None);
        }
        let Some(email) = policy.role_notification_bot.as_deref() else {
            return Ok(None);
        };
        if !messages
            .cross_realm_bot_emails
            .as_ref()
            .is_some_and(|bots| crate::draft_recipients::is_cross_realm_bot(email, bots))
        {
            return Ok(None);
        }
        let Some(bot) = tx
            .query_opt(
                "SELECT bot.id, c.id FROM zulip.zerver_userprofile bot
                 JOIN zulip.zerver_client c ON c.name='Internal'
                 WHERE upper(bot.email::text)=upper($1::text) AND bot.is_bot AND bot.is_active",
                &[&email],
            )
            .await?
        else {
            return Ok(None);
        };
        let sender = bot.try_get(0)?;
        let Some((body, None)) = message_send::prepare_send_body(
            tx,
            messages,
            policy.realm_id,
            sender,
            &content,
            &policy.origin,
            false,
        )
        .await?
        else {
            return Ok(None);
        };
        Ok(Some(Self {
            input: Input::internal_direct(content, target),
            body,
            sender,
            client: bot.try_get(1)?,
            target,
        }))
    }

    pub(super) async fn send(
        self,
        tx: Transaction<'_>,
        realm: i32,
        messages: &ScheduledWriteConfig,
        activity: &ActivityPublisher,
        update: ProfileUpdate,
        profile_cache: &CacheManifest,
    ) -> Result<bool, Box<dyn std::error::Error + Send + Sync>> {
        let cache = messages
            .send_cache
            .as_ref()
            .expect("validated role notice cache");
        let Some(direct) = self
            .input
            .prepare_direct(
                tx,
                messages,
                self.sender,
                realm,
                &[self.target],
                DirectMode::ProfileNotice(self.body),
            )
            .await?
        else {
            return Ok(false);
        };
        let mut notifications = Vec::new();
        for (audience, event) in update.events {
            let queues = activity
                .notification_queues(realm, &audience)
                .await
                .ok_or("no SCIM role event queues")?;
            notifications.push((queues, event));
        }
        let mut notifications = notifications.into_iter();
        let (role_queues, role_event) = notifications.next().ok_or("missing SCIM role event")?;
        let (tx, mut notice) = direct.stage_notice(&self.input, self.client, cache).await?;
        let notice_queues = activity
            .notification_queues(realm, &notice.recipients)
            .await
            .ok_or("no SCIM role notice queues")?;
        profile_cache.invalidate(&update.cache).await?;
        notice.warm(cache).await;
        tx.commit().await?;
        profile_cache.invalidate(&update.cache).await?;
        activity.notify_queues(role_queues, role_event).await?;
        notice.publish(activity, notice_queues).await?;
        for (queues, event) in notifications {
            activity.notify_queues(queues, event).await?;
        }
        Ok(true)
    }
}

pub(super) fn localized_change(
    locales: &Locales,
    profile_language: &str,
    field_name: &str,
    old_value: &str,
    new_value: &str,
) -> Option<String> {
    const INTRO: &str = "The following changes have been made to your account.";
    const CHANGES: &str =
        "\n- **Old {field_name}:** {old_value}\n- **New {field_name}:** {new_value}\n";
    let intro = locales.translated(profile_language, INTRO)?;
    let changes = locales
        .translated(profile_language, CHANGES)?
        .replace("{field_name}", field_name)
        .replace("{old_value}", old_value)
        .replace("{new_value}", new_value);
    if changes.contains(['{', '}']) {
        return None;
    }
    let content = format!("{intro}{changes}");
    Some(content.trim_matches(is_python_whitespace).to_owned())
}
