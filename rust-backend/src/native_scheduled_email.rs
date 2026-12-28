//! Deliver supported scheduled notifications and invitation reminders.

use std::{collections::HashMap, error::Error, time::Duration};

use serde::Deserialize;
use tokio::time::{Instant, sleep};
use tokio_postgres::{Client, Transaction};

use crate::{
    native_digest_enqueue, native_mail_job::TextEmail, native_mail_worker::ScheduledMail,
    postgres_connection,
};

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
    unsubscribe_link: Option<String>,
    activate_url: Option<String>,
    referrer_name: Option<String>,
    referrer_email: Option<String>,
    referrer_realm_name: Option<String>,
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
    show_message_content: Option<bool>,
    new_messages_count: Option<u64>,
    new_streams_count: Option<u64>,
    #[serde(default)]
    message_content_disabled_by_realm: bool,
    #[serde(default)]
    message_content_disabled_by_user: bool,
}

impl Scheduled {
    fn render(
        self,
        recipient: String,
        preferred_language: &str,
        support: &str,
        digest: bool,
    ) -> Option<(TextEmail, Option<String>)> {
        if self.context.corporate_enabled
            || self.language.as_deref().unwrap_or(preferred_language) != "en"
        {
            return None;
        }
        if digest {
            return (self.template_prefix == "zerver/emails/digest")
                .then(|| self.context.digest(recipient))
                .flatten();
        }
        let c = self.context;
        let unsubscribe = c.unsubscribe_link?;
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
            c.realm_name, unsubscribe,
        );
        Some((
            TextEmail {
                recipient,
                subject,
                body,
            },
            Some(unsubscribe),
        ))
    }
}

impl Context {
    fn digest(self, recipient: String) -> Option<(TextEmail, Option<String>)> {
        if self.show_message_content != Some(false) {
            return None;
        }
        let messages = self.new_messages_count?;
        let channels = self.new_streams_count?;
        let realm = self.realm_name;
        let origin = self.realm_url?;
        let parsed = url::Url::parse(&origin).ok()?;
        if parsed.scheme() != "https" || parsed.origin().ascii_serialization() != origin {
            return None;
        }
        let unsubscribe = self.unsubscribe_link?;
        let key = unsubscribe
            .strip_prefix(&origin)?
            .strip_prefix("/accounts/unsubscribe/digest/")?;
        let valid_key = match key.len() {
            24 => key.bytes().all(|b| matches!(b, b'a'..=b'z' | b'2'..=b'7')),
            40 => key
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()),
            _ => false,
        };
        if !valid_key {
            return None;
        }
        let summary = match (messages, channels) {
            (0, 0) => return None,
            (0, _) => format!("There are {channels} new channels in {realm}."),
            (_, 0) => format!("You have {messages} new messages in {realm}."),
            (_, _) => format!(
                "You have {messages} new messages, and there are {channels} new channels in {realm}."
            ),
        };
        let privacy = if self.message_content_disabled_by_realm {
            format!(
                "This email does not include message content because your organization hides message content in email notifications. See {origin}/help/hide-message-content-in-emails for more details."
            )
        } else if self.message_content_disabled_by_user {
            format!(
                "This email does not include message content because you have chosen to hide message content in email notifications. See {origin}/help/email-notifications#hide-message-content for more details."
            )
        } else {
            return None;
        };
        Some((
            TextEmail {
                recipient,
                subject: format!("Zulip digest for {realm}"),
                body: format!(
                    "{summary}\n\n{privacy}\n\nLog in to Zulip to catch up: {origin}.\n\n--\nManage email preferences:\n\n{origin}/#settings/notifications\n\nUnsubscribe from digest emails:\n\n{unsubscribe}\n"
                ),
            },
            Some(unsubscribe),
        ))
    }
}

pub(super) async fn watch(
    dsn: &str,
    support: &str,
    mail: ScheduledMail,
    digest_origins: Option<&HashMap<i32, String>>,
    deliver: impl AsyncFn(TextEmail, Option<String>) -> Result<(), Box<dyn Error>>,
) -> Result<(), Box<dyn Error>> {
    let configuration = postgres_connection::local_config(dsn, "native scheduled mail")?;
    loop {
        if let Err(error) =
            watch_connection(&configuration, support, mail, digest_origins, &deliver).await
        {
            eprintln!("Native scheduled mail delivery will retry: {error}");
        }
        sleep(Duration::from_secs(10)).await;
    }
}

async fn watch_connection(
    configuration: &tokio_postgres::Config,
    support: &str,
    mail: ScheduledMail,
    digest_origins: Option<&HashMap<i32, String>>,
    deliver: &impl AsyncFn(TextEmail, Option<String>) -> Result<(), Box<dyn Error>>,
) -> Result<(), Box<dyn Error>> {
    let mut connection = postgres_connection::open(configuration, false).await?;
    let mut next_digest_check = Instant::now();
    loop {
        if let Some(origins) = digest_origins
            && Instant::now() >= next_digest_check
        {
            native_digest_enqueue::enqueue(&mut connection, origins).await?;
            next_digest_check = Instant::now() + Duration::from_secs(15 * 60);
        }
        let mut after_id = 0;
        while let Some(id) = deliver_one(&mut connection, after_id, support, mail, deliver).await? {
            after_id = id;
        }
        sleep(Duration::from_secs(10)).await;
    }
}

async fn deliver_one(
    client: &mut Client,
    after_id: i64,
    support: &str,
    mail: ScheduledMail,
    deliver: &impl AsyncFn(TextEmail, Option<String>) -> Result<(), Box<dyn Error>>,
) -> Result<Option<i64>, Box<dyn Error>> {
    let tx = client.transaction().await?;
    let Some(job) = tx
        .query_opt(
            "SELECT j.id::bigint, j.data, j.realm_id, j.address, r.default_language,
                    j.type=2 AS digest, r.digest_emails_enabled
           FROM zulip.zerver_scheduledemail j JOIN zulip.zerver_realm r ON r.id=j.realm_id
          WHERE j.id > $1 AND (((($2 AND j.type=1) OR ($4 AND j.type=2)) AND j.address IS NULL)
            OR ($3 AND j.type=3 AND j.address IS NOT NULL
                AND NOT EXISTS (SELECT 1 FROM zulip.zerver_scheduledemail_users m WHERE m.scheduledemail_id=j.id)))
            AND j.scheduled_timestamp <= statement_timestamp() AND NOT r.deactivated
          ORDER BY j.id LIMIT 1 FOR UPDATE OF j SKIP LOCKED",
            &[&after_id, &mail.welcome, &mail.invitations, &mail.digests],
        )
        .await?
    else {
        return Ok(None);
    };
    let id: i64 = job.try_get(0)?;
    let realm: i32 = job.try_get(2)?;
    if let Some(address) = job.try_get::<_, Option<String>>(3)? {
        let locale: &str = job.try_get(4)?;
        let raw: &str = job.try_get(1)?;
        if deliver_invitation_reminder(&tx, realm, address, locale, raw, deliver).await? {
            tx.execute(
                "DELETE FROM zulip.zerver_scheduledemail WHERE id=$1",
                &[&id],
            )
            .await?;
            tx.commit().await?;
        }
        return Ok(Some(id));
    }
    let digest: bool = job.try_get("digest")?;
    let realm_allows_digest: bool = job.try_get("digest_emails_enabled")?;
    let recipients = tx
        .query(
            "SELECT u.delivery_email::text, u.default_language, u.is_active,
                u.enable_digest_emails AND NOT u.is_bot AS receives_digest
           FROM zulip.zerver_scheduledemail_users j
           JOIN zulip.zerver_userprofile u ON u.id=j.userprofile_id
          WHERE j.scheduledemail_id=$1 AND u.realm_id=$2 LIMIT 2",
            &[&id, &realm],
        )
        .await?;
    if let [recipient] = recipients.as_slice() {
        if recipient.try_get::<_, bool>(2)?
            && (!digest
                || (realm_allows_digest && recipient.try_get::<_, bool>("receives_digest")?))
        {
            let scheduled = serde_json::from_str::<Scheduled>(job.try_get(1)?).ok();
            let Some((job, unsubscribe)) = scheduled.and_then(|scheduled| {
                scheduled.render(recipient.get(0), recipient.get(1), support, digest)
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

// A false result leaves unsupported legacy records available for the Django worker.
async fn deliver_invitation_reminder(
    tx: &Transaction<'_>,
    realm: i32,
    address: String,
    locale: &str,
    raw: &str,
    deliver: &impl AsyncFn(TextEmail, Option<String>) -> Result<(), Box<dyn Error>>,
) -> Result<bool, Box<dyn Error>> {
    let Ok(scheduled) = serde_json::from_str::<Scheduled>(raw) else {
        return Ok(false);
    };
    if scheduled.template_prefix != "zerver/emails/invitation_reminder"
        || scheduled.context.corporate_enabled
        || scheduled.language.as_deref().unwrap_or(locale) != "en"
    {
        return Ok(false);
    }
    let ctx = scheduled.context;
    let (Some(link), Some(sender), Some(sender_email), Some(name)) = (
        ctx.activate_url,
        ctx.referrer_name,
        ctx.referrer_email,
        ctx.referrer_realm_name,
    ) else {
        return Ok(false);
    };
    let Some(key) = link
        .strip_prefix("https://")
        .and_then(|url| url.split_once("/accounts/do_confirm/"))
        .map(|(_, key)| key.trim_end_matches('/'))
        .filter(|key| {
            key.len() == 24 && key.bytes().all(|b| matches!(b, b'a'..=b'z' | b'2'..=b'7'))
        })
    else {
        return Ok(false);
    };
    let active: bool = tx.query_one(
        "SELECT EXISTS (SELECT 1 FROM zulip.confirmation_confirmation c
          JOIN zulip.django_content_type t ON t.id=c.content_type_id
          JOIN zulip.zerver_preregistrationuser p ON p.id=c.object_id AND p.realm_id=c.realm_id
         WHERE c.type=2 AND c.realm_id=$1 AND c.confirmation_key=$2
           AND c.expiry_date>=statement_timestamp() AND t.app_label='zerver' AND t.model='preregistrationuser'
           AND p.status=0 AND p.referred_by_id IS NOT NULL AND lower(p.email::text)=lower($3::text))",
        &[&realm, &key, &address],
    ).await?.try_get(0)?;
    if active {
        deliver(TextEmail {
            recipient: address,
            subject: format!("Reminder: Join {sender} at {name}"),
            body: format!(
                "Hi again,\n\nThis is a friendly reminder that {sender} ({sender_email}) wants you to join them on Zulip -- the team communication tool designed for productivity.\n\n\
                 To get started, click the link below.\n<{link}>\n\nThis is the last reminder you'll receive for this invitation.\n\n\
                 This invitation expires in two days. If the invitation expires, you'll need to ask {sender} for another one.\n"
            ),
        }, None).await?;
    }
    Ok(true)
}
