//! Deliver supported scheduled welcome emails from the ordinary Zulip job table.

use std::{error::Error, time::Duration};

use serde::Deserialize;
use tokio::time::sleep;
use tokio_postgres::Client;

use crate::{native_mail_job::TextEmail, postgres_connection};

#[derive(Deserialize)]
struct Scheduled {
    template_prefix: String,
    language: Option<String>,
    context: Context,
}

#[derive(Deserialize)]
struct Context {
    realm_name: String,
    realm_url: Option<String>,
    unsubscribe_link: String,
    support_email: Option<String>,
    #[serde(default)]
    corporate_enabled: bool,
    move_messages_link: Option<String>,
    rename_topics_link: Option<String>,
    move_channels_link: Option<String>,
    organization_type: Option<String>,
    zulip_guide_link: Option<String>,
    get_organization_started: Option<String>,
    invite_users: Option<String>,
    trying_out_zulip: Option<String>,
    why_zulip: Option<String>,
}

impl Scheduled {
    fn render(
        self,
        recipient: String,
        preferred_language: &str,
        support: &str,
    ) -> Option<(TextEmail, String)> {
        if self.context.corporate_enabled
            || self.language.as_deref().unwrap_or(preferred_language) != "en"
        {
            return None;
        }
        let c = self.context;
        let support = c.support_email.as_deref().unwrap_or(support);
        let (subject, content) = match self.template_prefix.as_str() {
            "zerver/emails/onboarding_zulip_topics" => (
                "Keep your conversations organized with topics".to_owned(),
                format!(
                    "Here are some tips for keeping your Zulip conversations organized with topics.\n\n\
                     In Zulip, channels determine who gets a message. Topics tell you what the message is about. Using topics, you can read Zulip one conversation at a time. You'll see each message in context, no matter how many different discussions are going on.\n\n\
                     To kick off a new conversation, just pick a channel and start a new topic. This way, the new conversation thread won't interrupt ongoing discussions. For a good topic name, think about finishing the sentence: “Hey, can we chat about…?”\n\n\
                     Don't stress about picking the perfect name for your topic. If anything is out of place, it's easy to move messages ({}), rename topics ({}), or even move a topic to a different channel ({}).\n\n\
                     Go to Zulip:\n<{}>\n",
                    c.move_messages_link?,
                    c.rename_topics_link?,
                    c.move_channels_link?,
                    c.realm_url?,
                ),
            ),
            "zerver/emails/onboarding_zulip_guide" => {
                let audience = match c.organization_type.as_deref()? {
                    "business" => "businesses",
                    "opensource" => "open-source projects",
                    "education" => "education",
                    "research" => "research",
                    "event" => "events and conferences",
                    "nonprofit" => "non-profits",
                    "community" => "communities",
                    _ => return None,
                };
                let subject = format!("Zulip guide for {audience}");
                let content = format!(
                    "As you are getting started with Zulip, we'd love to help you discover how it can work best for your needs. Check out this guide to key Zulip features for organizations like yours!\n\n\
                     View {}:\n<{}>\n\n\
                     If you have any questions, please contact this Zulip server's administrators at {}.\n",
                    subject, c.zulip_guide_link?, support,
                );
                (subject, content)
            }
            "zerver/emails/onboarding_team_to_zulip" => (
                "Choosing the chat app for your team".to_owned(),
                format!(
                    "If you've already decided to use Zulip for your organization, welcome! You can use our guide for moving to Zulip to get started. [ {} ]\n\n\
                     Otherwise, here is some advice we often hear from customers for evaluating any team chat product:\n\n\
                     1. Invite your teammates to explore with you and share their unique perspectives. [ {} ] Use the app itself to chat about your impressions.\n\n\
                     2. Run a week-long trial with your team, without using any other chat tools. This is the only way to truly experience how a new chat app will help your team communicate. [ {} ]\n\n\
                     Zulip is designed to enable efficient communication, and we hope these tips help your team experience it in action. [ {} ]\n\n\
                     If you have any questions, please contact this Zulip server's administrators at {}.\n",
                    c.get_organization_started?,
                    c.invite_users?,
                    c.trying_out_zulip?,
                    c.why_zulip?,
                    support,
                ),
            ),
            _ => return None,
        };
        let body = format!(
            "{content}\n----\nUnsubscribe from welcome emails for {}:\n{}\n",
            c.realm_name, c.unsubscribe_link,
        );
        Some((
            TextEmail {
                recipient,
                subject,
                body,
            },
            c.unsubscribe_link,
        ))
    }
}

pub(super) async fn watch(
    dsn: &str,
    support: &str,
    deliver: impl AsyncFn(TextEmail, String) -> Result<(), Box<dyn Error>>,
) -> Result<(), Box<dyn Error>> {
    let configuration = postgres_connection::local_config(dsn, "native scheduled welcome mail")?;
    loop {
        if let Err(error) = watch_connection(&configuration, support, &deliver).await {
            eprintln!("Native scheduled welcome delivery will retry: {error}");
        }
        sleep(Duration::from_secs(10)).await;
    }
}

async fn watch_connection(
    configuration: &tokio_postgres::Config,
    support: &str,
    deliver: &impl AsyncFn(TextEmail, String) -> Result<(), Box<dyn Error>>,
) -> Result<(), Box<dyn Error>> {
    let mut connection = postgres_connection::open(configuration, false).await?;
    loop {
        let mut after_id = 0;
        while let Some(id) = deliver_one(&mut connection, after_id, support, deliver).await? {
            after_id = id;
        }
        sleep(Duration::from_secs(10)).await;
    }
}

async fn deliver_one(
    client: &mut Client,
    after_id: i64,
    support: &str,
    deliver: &impl AsyncFn(TextEmail, String) -> Result<(), Box<dyn Error>>,
) -> Result<Option<i64>, Box<dyn Error>> {
    let tx = client.transaction().await?;
    let Some(job) = tx
        .query_opt(
            "SELECT j.id::bigint, j.data, j.realm_id
           FROM zulip.zerver_scheduledemail j JOIN zulip.zerver_realm r ON r.id=j.realm_id
          WHERE j.id > $1 AND j.type=1 AND j.address IS NULL
            AND j.scheduled_timestamp <= statement_timestamp() AND NOT r.deactivated
          ORDER BY j.id LIMIT 1 FOR UPDATE OF j SKIP LOCKED",
            &[&after_id],
        )
        .await?
    else {
        return Ok(None);
    };
    let id: i64 = job.try_get(0)?;
    let realm: i32 = job.try_get(2)?;
    let recipients = tx
        .query(
            "SELECT u.delivery_email::text, u.default_language, u.is_active
           FROM zulip.zerver_scheduledemail_users j
           JOIN zulip.zerver_userprofile u ON u.id=j.userprofile_id
          WHERE j.scheduledemail_id=$1 AND u.realm_id=$2 LIMIT 2",
            &[&id, &realm],
        )
        .await?;
    if let [recipient] = recipients.as_slice() {
        if recipient.try_get::<_, bool>(2)? {
            let scheduled = serde_json::from_str::<Scheduled>(job.try_get(1)?).ok();
            let Some((job, unsubscribe)) = scheduled.and_then(|scheduled| {
                scheduled.render(recipient.get(0), recipient.get(1), support)
            }) else {
                return Ok(Some(id));
            };
            deliver(job, unsubscribe).await?;
        }
        tx.execute(
            "DELETE FROM zulip.zerver_scheduledemail_users WHERE scheduledemail_id=$1",
            &[&id],
        )
        .await?;
        tx.execute(
            "DELETE FROM zulip.zerver_scheduledemail WHERE id=$1",
            &[&id],
        )
        .await?;
        tx.commit().await?;
    }
    Ok(Some(id))
}
