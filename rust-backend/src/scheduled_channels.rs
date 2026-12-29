//! Resolve channel links only after checking the sender's content access.
//! Channel names are case-sensitive. Topic history uses case-insensitive
//! lookup, but the displayed topic and fragment preserve the original text.

use std::{collections::HashMap, sync::LazyLock};

use regex::Regex;
#[cfg(feature = "http")]
use tokio_postgres::{Error, Transaction};

use super::scheduled_body::attribute;
#[cfg(feature = "http")]
use crate::{
    http::scheduled_permissions::channel_groups, markdown_channel_links::possible_references,
    mention_data::TOPIC_ANCHORS_SQL, message_topic::channel_topic_policy_violation,
};
use crate::{markdown_channel_spans::channel_link, markdown_code::escape_code};

#[derive(Default)]
pub(super) struct Channels(HashMap<String, Channel>);

struct Channel {
    id: i64,
    #[cfg(feature = "http")]
    recipient: i32,
    #[cfg(feature = "http")]
    public_history: bool,
    empty_only: bool,
    anchors: HashMap<String, Option<i64>>,
}

static MESSAGE_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d+$").unwrap());

fn split_topic(topic: &str) -> (&str, Option<&str>) {
    if let Some((name, id)) = topic.rsplit_once('@')
        && MESSAGE_ID.is_match(id)
    {
        (name, Some(id))
    } else {
        (topic, None)
    }
}

impl Channels {
    #[cfg(feature = "http")]
    pub(super) async fn load(
        tx: &Transaction<'_>,
        realm: i32,
        sender: i32,
        content: &str,
    ) -> Result<Self, Error> {
        let mut channels = Self::default();
        let (names, topics) = possible_references(content);
        if names.is_empty() {
            return Ok(channels);
        }
        let names: Vec<_> = names.into_iter().collect();
        let rows = tx
            .query(
                "SELECT s.id, s.name, s.recipient_id, s.history_public_to_subscribers,
                    s.topics_policy, r.topics_policy AS realm_policy,
                    s.can_subscribe_group_id, s.can_add_subscribers_group_id,
                    u.role = 600 AS guest,
                    s.is_web_public OR (NOT s.invite_only AND u.role <> 600) OR EXISTS (
                        SELECT 1 FROM zulip.zerver_subscription sub
                        WHERE sub.recipient_id = s.recipient_id AND sub.active
                          AND sub.user_profile_id = u.id
                    ) AS accessible
             FROM zulip.zerver_stream s
             JOIN zulip.zerver_realm r ON r.id = s.realm_id
             JOIN zulip.zerver_userprofile u ON u.realm_id = r.id AND u.id = $1
             WHERE s.realm_id = $2 AND s.name = ANY($3::text[]) AND s.recipient_id IS NOT NULL",
                &[&sender, &realm, &names],
            )
            .await?;
        let mut groups = None;
        for row in rows {
            // Content access never inherits a bot owner's subscription.
            if !row.try_get::<_, bool>("accessible")? {
                if row.try_get::<_, bool>("guest")? {
                    continue;
                }
                let ids = match &groups {
                    Some(ids) => ids,
                    None => groups.insert(channel_groups(tx, sender).await?),
                };
                if !ids.contains(&row.try_get("can_subscribe_group_id")?)
                    && !ids.contains(&row.try_get("can_add_subscribers_group_id")?)
                {
                    continue;
                }
            }
            channels.0.insert(
                row.try_get("name")?,
                Channel {
                    id: row.try_get("id")?,
                    recipient: row.try_get("recipient_id")?,
                    public_history: row.try_get("history_public_to_subscribers")?,
                    empty_only: channel_topic_policy_violation(
                        row.try_get("topics_policy")?,
                        row.try_get("realm_policy")?,
                        false,
                    )
                    .is_some(),
                    anchors: HashMap::new(),
                },
            );
        }
        // Only look up history for accessible channels. Keep the original
        // spellings as keys even when two links refer to the same topic.
        let mut names = Vec::new();
        let mut subjects = Vec::new();
        let mut recipients = Vec::new();
        let mut public = Vec::new();
        for (name, topic) in topics {
            let Some(channel) = channels.0.get(&name) else {
                continue;
            };
            if split_topic(&topic).1.is_some() || (channel.empty_only && !topic.is_empty()) {
                continue;
            }
            names.push(name);
            subjects.push(topic);
            recipients.push(channel.recipient);
            public.push(channel.public_history);
        }
        if !names.is_empty() {
            let rows = tx
                .query(
                    TOPIC_ANCHORS_SQL,
                    &[&realm, &sender, &names, &subjects, &recipients, &public],
                )
                .await?;
            for row in rows {
                let channel = channels
                    .0
                    .get_mut(row.try_get::<_, &str>("name")?)
                    .expect("queried only accessible channels");
                let anchor: Option<i32> = row.try_get("anchor")?;
                channel
                    .anchors
                    .insert(row.try_get("topic")?, anchor.map(i64::from));
            }
        }
        Ok(channels)
    }

    pub(super) fn render<'a>(&self, html: &mut String, token: &'a str) -> Option<&'a str> {
        let (body, after) = token.strip_prefix("#**")?.split_once("**")?;
        if after.starts_with('*')
            || body.contains(['*', '<', '[', ']', '\\', '\x60'])
            || body.chars().any(char::is_control)
        {
            return None;
        }
        let (name, topic, message) = if let Some((name, raw)) = body.split_once('>') {
            let (topic, message) = split_topic(raw);
            (name, Some(topic), message)
        } else {
            (body, None, None)
        };
        // A failed lookup leaves the original stars for ordinary Markdown
        // emphasis. Use only the sender's text, never a hidden row's ID.
        let channel = self
            .0
            .get(name)
            .filter(|channel| !channel.empty_only || topic.is_none_or(str::is_empty));
        let Some(channel) = channel else {
            // A channel whose literal name includes '>' may still match the
            // lower-priority channel-only pattern.
            if topic.is_some() && self.0.contains_key(body) {
                return None;
            }
            html.push('#');
            return token.get(1..);
        };
        let anchor = match (topic, message) {
            (Some(topic), None) => *channel.anchors.get(topic)?,
            _ => None,
        };
        let link = channel_link(channel.id, name, topic, anchor, message);
        html.push_str("<a");
        for (key, value) in link.attributes {
            html.push(' ');
            html.push_str(&attribute(key, &value));
        }
        html.push('>');
        html.push_str(&escape_code(&link.text));
        if link.empty_topic {
            html.push_str("<em>general chat</em>");
            html.push_str(link.tail.unwrap_or_default());
        }
        html.push_str("</a>");
        Some(after)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(empty_only: bool) -> Channels {
        Channels(HashMap::from([(
            "Team chat".to_owned(),
            Channel {
                id: 33,
                #[cfg(feature = "http")]
                recipient: 64,
                #[cfg(feature = "http")]
                public_history: false,
                empty_only,
                anchors: HashMap::from([("a & b".to_owned(), Some(104)), (String::new(), None)]),
            },
        )]))
    }

    #[test]
    fn uses_exact_names_and_keeps_history_separate_from_message_links() {
        let links = fixture(false);
        let mut html = String::new();
        assert_eq!(
            links.render(&mut html, "#**team chat**"),
            Some("**team chat**")
        );
        assert_eq!(links.render(&mut html, "#**Hidden**"), Some("**Hidden**"));
        assert_eq!(html, "##");
        html.clear();
        assert_eq!(links.render(&mut html, "#**Team chat>a & b**!"), Some("!"));
        assert_eq!(
            html,
            r##"<a class="stream-topic" data-stream-id="33" href="/#narrow/channel/33-Team-chat/topic/a.20.26.20b/with/104">#Team chat &gt; a &amp; b</a>"##
        );
        html.clear();
        links.render(&mut html, "#**Team chat>a & b@۲**").unwrap();
        assert!(html.contains("/near/۲"));
        assert!(!html.contains("/with/"));
    }

    #[test]
    fn channel_links_continue_a_nested_quote() {
        use crate::{scheduled_body::Body, scheduled_emoji::Emoji, scheduled_mentions::Mentions};
        let mut mentions = Mentions::default();
        mentions.channels = fixture(false);
        let body = Body::render_message(
            ">> #**Team chat**\n> #**Team chat>**".into(),
            None,
            &Emoji::default(),
            "",
            &mentions,
        )
        .unwrap();
        assert!(body.html.contains("</a><br>\n<a class=\"stream-topic\""));
    }

    #[test]
    fn empty_only_channels_leave_nonempty_topics_for_emphasis() {
        let links = fixture(true);
        let mut html = String::new();
        for token in ["#**Team chat>a & b**", "#**Team chat>test@07**"] {
            assert_eq!(links.render(&mut html, token), token.get(1..));
        }
        assert_eq!(html, "##");
        html.clear();
        links.render(&mut html, "#**Team chat>@07**").unwrap();
        assert!(html.contains("/topic//near/07"));
        assert!(html.ends_with("<em>general chat</em> @ 💬</a>"));
    }

    #[test]
    fn unresolved_channel_links_preserve_only_emphasized_input() {
        use crate::{scheduled_body::Body, scheduled_emoji::Emoji, scheduled_mentions::Mentions};
        let mut mentions = Mentions::default();
        mentions.channels = fixture(true);
        let body = Body::render_message(
            "#**team chat** #**Hidden>a & b** #**Team chat>test@07**".into(),
            None,
            &Emoji::default(),
            "",
            &mentions,
        )
        .unwrap();
        assert_eq!(
            body.html,
            "<p>#<strong>team chat</strong> #<strong>Hidden&gt;a &amp; b</strong> #<strong>Team chat&gt;test@07</strong></p>"
        );
    }
}
