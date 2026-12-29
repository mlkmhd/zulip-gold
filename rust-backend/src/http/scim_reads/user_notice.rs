use std::collections::BTreeMap;

use serde_json::Value;
use tokio_postgres::{Error, Transaction};

use crate::draft_text::is_python_whitespace;
use crate::http::{
    ScheduledWriteConfig,
    activity::ActivityPublisher,
    locale::Locales,
    message_send::{self, DirectMode, DirectNotice, Input, MessageSendCache},
    scheduled_body::Body,
    user_settings_write::UserCache,
};

use super::Policy;

pub(in crate::http) enum Notification<'a> {
    Event(Vec<i32>, Value),
    Message(DirectNotice, &'a MessageSendCache),
}

impl Notification<'_> {
    pub(in crate::http) fn recipients(&self) -> &[i32] {
        match self {
            Self::Event(recipients, _) => recipients,
            Self::Message(notice, _) => &notice.recipients,
        }
    }

    pub(in crate::http) async fn warm(&mut self) {
        if let Self::Message(notice, cache) = self {
            notice.warm(cache).await;
        }
    }

    pub(in crate::http) async fn publish(
        self,
        activity: &ActivityPublisher,
        queues: BTreeMap<&str, Vec<i32>>,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        match self {
            Self::Event(_, event) => Ok(activity.notify_queues(queues, event).await?),
            Self::Message(notice, _) => notice.publish(activity, queues).await,
        }
    }
}

impl From<(Vec<i32>, Value)> for Notification<'_> {
    fn from((recipients, event): (Vec<i32>, Value)) -> Self {
        Self::Event(recipients, event)
    }
}

pub(super) struct ProfileUpdate {
    pub cache: UserCache,
    pub events: Vec<(Vec<i32>, Value)>,
}

pub(in crate::http) struct ProfileNotice {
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
        messages: &ScheduledWriteConfig,
        bot_email: Option<&str>,
        target: i32,
        content: String,
    ) -> Result<Option<Self>, Error> {
        Self::prepare_for_realm(
            tx,
            (policy.realm_id, &policy.origin),
            messages,
            bot_email,
            target,
            content,
        )
        .await
    }

    pub(in crate::http) async fn prepare_for_realm(
        tx: &Transaction<'_>,
        (realm, origin): (i32, &str),
        messages: &ScheduledWriteConfig,
        bot_email: Option<&str>,
        target: i32,
        content: String,
    ) -> Result<Option<Self>, Error> {
        if !messages
            .realm_urls
            .get(&realm)
            .is_some_and(|configured| configured == origin)
            || content.chars().count() > messages.max_message_length
        {
            return Ok(None);
        }
        let Some(email) = bot_email else {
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
        let Some(rendered) = message_send::prepare_send_body(
            tx,
            messages,
            realm,
            sender,
            &content,
            origin,
            message_send::AttachmentUse::Disabled,
        )
        .await?
        else {
            return Ok(None);
        };
        Ok(Some(Self {
            input: Input::internal_direct(content, target),
            body: rendered.body,
            sender,
            client: bot.try_get(1)?,
            target,
        }))
    }

    pub(in crate::http) async fn stage<'tx, 'config>(
        self,
        tx: Transaction<'tx>,
        realm: i32,
        messages: &'config ScheduledWriteConfig,
    ) -> Result<
        Option<(Transaction<'tx>, Notification<'config>)>,
        Box<dyn std::error::Error + Send + Sync>,
    > {
        let cache = messages
            .send_cache
            .as_ref()
            .expect("validated profile notice cache");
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
            return Ok(None);
        };
        let (tx, notice) = direct.stage_notice(&self.input, self.client, cache).await?;
        Ok(Some((tx, Notification::Message(notice, cache))))
    }
}

pub(super) fn localized_change(
    locales: &Locales,
    profile_language: &str,
    field_name: &str,
    old_value: &str,
    new_value: &str,
) -> Option<String> {
    localized_changes(
        locales,
        profile_language,
        [(field_name, old_value, new_value)],
    )
}

pub(in crate::http) fn localized_changes<'a>(
    locales: &Locales,
    profile_language: &str,
    changes: impl IntoIterator<Item = (&'a str, &'a str, &'a str)>,
) -> Option<String> {
    const INTRO: &str = "The following changes have been made to your account.";
    const CHANGES: &str =
        "\n- **Old {field_name}:** {old_value}\n- **New {field_name}:** {new_value}\n";
    let mut content = locales.translated(profile_language, INTRO)?.to_owned();
    let template = locales.translated(profile_language, CHANGES)?;
    for (index, (field_name, old_value, new_value)) in changes.into_iter().enumerate() {
        if index > 0 {
            content.push_str("____\n\n");
        }
        let old_value = if old_value.is_empty() {
            "*None*"
        } else {
            old_value
        };
        let new_value = if new_value.is_empty() {
            "*None*"
        } else {
            new_value
        };
        let mut rest = template;
        while let Some((prefix, replacement)) = rest.split_once('{') {
            if prefix.contains('}') {
                return None;
            }
            let (field, suffix) = replacement.split_once('}')?;
            let value = match field {
                "field_name" => field_name,
                "old_value" => old_value,
                "new_value" => new_value,
                _ => return None,
            };
            content.push_str(prefix);
            content.push_str(value);
            rest = suffix;
        }
        if rest.contains('}') {
            return None;
        }
        content.push_str(rest);
    }
    Some(content.trim_matches(is_python_whitespace).to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_notice_substitutes_template_fields_once() {
        let content = localized_change(
            &Locales::default(),
            "en",
            "full name",
            "Before {new_value}",
            "After {field_name}",
        )
        .unwrap();
        assert_eq!(
            content,
            "The following changes have been made to your account.\n- **Old full name:** Before {new_value}\n- **New full name:** After {field_name}"
        );
    }
}
