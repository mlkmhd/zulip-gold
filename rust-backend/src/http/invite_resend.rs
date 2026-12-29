use std::{io, path::Path};

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_postgres::{Error, Transaction};

use super::{
    activity::ActivityPublisher,
    invitation_write,
    public_settings::BrandingPolicy,
    realm_write::RealmWrite,
    user_reads::native_signup::{EMAIL_AUTH, VALID_REALM},
};
use crate::native_mail_job::{self, TextEmail};

pub(super) const PATH: &str = "/api/v1/invites/{id}/resend";
pub(super) const SESSION_PATH: &str = "/json/invites/{id}/resend";
pub(super) const QUEUE: &str = "email_senders";
const DEFAULT_NATIVE_EXPIRY_MINUTES: i32 = 10 * 24 * 60;
const MINIMUM_REMINDER_MINUTES: i32 = 4 * 24 * 60;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    open_realm_creation: bool,
    development_log_emails: bool,
    corporate_enabled: bool,
    from_address: String,
    tokenized_from_address: Option<String>,
    initial_invitation_minutes: Option<i32>,
    billing_enabled: Option<bool>,
    reserved_system_bot_emails: Option<Vec<String>>,
    disposable_domains: Option<std::collections::HashSet<String>>,
    #[serde(skip)]
    native_mail: bool,
    #[serde(skip)]
    native_reminders: bool,
}

impl Policy {
    pub fn from_file(path: &Path) -> io::Result<Self> {
        let mut policy: Self = serde_json::from_slice(&std::fs::read(path)?)?;
        if policy
            .initial_invitation_minutes
            .is_some_and(|minutes| minutes <= 0)
            || policy.initial_invitation_minutes.is_some()
                && (policy.billing_enabled != Some(false)
                    || policy.reserved_system_bot_emails.is_none())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Initial invitations require billing disabled, positive default expiry and reserved bot addresses",
            ));
        }
        if let Some(emails) = &mut policy.reserved_system_bot_emails {
            for email in emails {
                *email = email.trim().to_uppercase();
            }
        }
        if policy.open_realm_creation
            || policy.development_log_emails
            || !simple_address(&policy.from_address)
            || policy.tokenized_from_address.as_ref().is_some_and(|value| {
                value.matches("{token}").count() != 1
                    || !simple_address(&value.replace("{token}", "token"))
            })
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invitation resend requires closed realm creation, email logging disabled and valid sender addresses",
            ));
        }
        Ok(policy)
    }

    pub fn with_native_mail(mut self, enabled: bool, reminders: bool) -> io::Result<Self> {
        if enabled {
            let minutes = self
                .initial_invitation_minutes
                .unwrap_or(DEFAULT_NATIVE_EXPIRY_MINUTES);
            if self.corporate_enabled
                || self.tokenized_from_address.is_some()
                || self.billing_enabled != Some(false)
                || self.reserved_system_bot_emails.is_none()
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Native invitations require a single sender, billing disabled and reserved bot addresses",
                ));
            }
            if minutes >= MINIMUM_REMINDER_MINUTES && !reminders {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Native invitations lasting four days or more require scheduled invitation delivery",
                ));
            }
            self.initial_invitation_minutes = Some(minutes);
        }
        self.native_mail = enabled;
        self.native_reminders = reminders;
        Ok(self)
    }

    pub fn uses_native_mail(&self) -> bool {
        self.native_mail
    }

    pub(super) fn initial_minutes(&self) -> Option<i32> {
        self.initial_invitation_minutes
    }

    pub(super) fn reserved_emails(&self) -> &[String] {
        self.reserved_system_bot_emails
            .as_deref()
            .unwrap_or_default()
    }

    pub(super) fn permits_domain(&self, domain: &str) -> bool {
        self.disposable_domains
            .as_ref()
            .is_some_and(|blocked| !blocked.contains(&domain.to_ascii_lowercase()))
    }

    fn sender(&self) -> String {
        self.tokenized_from_address.as_ref().map_or_else(
            || self.from_address.clone(),
            |template| template.replace("{token}", &invitation_write::confirmation_key()),
        )
    }
}

pub(super) fn simple_address(address: &str) -> bool {
    address.split_once('@').is_some_and(|(local, domain)| {
        !local.is_empty()
            && !domain.is_empty()
            && local
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b".+_-".contains(&byte))
            && domain
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b".-".contains(&byte))
    })
}

pub(super) struct Prepared<'a> {
    pub transaction: Transaction<'a>,
    pub email: InvitationMail,
}

pub(super) enum InvitationMail {
    Legacy(Value),
    Native(TextEmail),
}

impl InvitationMail {
    pub(super) async fn publish(
        self,
        activity: &ActivityPublisher,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        match self {
            Self::Legacy(event) => activity.publish(QUEUE, event).await,
            Self::Native(mail) => {
                activity
                    .publish_durable(native_mail_job::QUEUE, serde_json::to_value(mail)?)
                    .await
            }
        }
    }
}

pub(super) async fn prepare<'tx>(
    transaction: Transaction<'tx>,
    actor: i32,
    realm: i32,
    id: i64,
    policy: &Policy,
    branding: &BrandingPolicy,
    account_policy: Option<&super::user_create::Policy>,
) -> Result<Option<Prepared<'tx>>, Error> {
    let write = RealmWrite::lock(transaction, actor, realm).await?;
    if !write.has_actor() {
        return Ok(None);
    }
    let Some(email) = prepare_email(
        &write,
        id,
        policy,
        branding,
        Delivery::Resend,
        account_policy,
    )
    .await?
    else {
        return Ok(None);
    };
    Ok(Some(Prepared {
        transaction: write.transaction,
        email,
    }))
}

#[derive(Clone, Copy)]
pub(super) enum Delivery {
    Initial(Option<i32>),
    Resend,
}

pub(super) async fn prepare_email(
    write: &RealmWrite<'_>,
    id: i64,
    policy: &Policy,
    branding: &BrandingPolicy,
    delivery: Delivery,
    account_policy: Option<&super::user_create::Policy>,
) -> Result<Option<InvitationMail>, Error> {
    let (actor, realm) = (write.actor, write.realm);
    let tx = &write.transaction;
    let rows = tx.query(
        "SELECT p.email,p.referred_by_id,p.invited_as,referrer.full_name,referrer.delivery_email,
                r.string_id,r.name AS realm_name,r.default_language,confirmation.confirmation_key,
                CASE WHEN confirmation.realm_id IS NULL THEN NULL ELSE confirmed.string_id END AS confirmation_realm,
                confirmation.realm_id IS NULL OR confirmation.realm_id=r.id AS confirmation_realm_ok,
                confirmation.expiry_date, p.invited_at
         FROM zulip.zerver_preregistrationuser p
         JOIN zulip.zerver_realm r ON r.id=p.realm_id AND r.id=$2
         JOIN zulip.zerver_userprofile referrer ON referrer.id=p.referred_by_id AND referrer.realm_id=r.id
         JOIN zulip.zerver_userprofile actor ON actor.id=$1 AND actor.role<>600 AND NOT actor.is_bot
         JOIN zulip.django_content_type kind ON kind.app_label='zerver' AND kind.model='preregistrationuser'
         JOIN zulip.confirmation_confirmation confirmation ON confirmation.content_type_id=kind.id
               AND confirmation.object_id=p.id AND confirmation.type=2
         LEFT JOIN zulip.zerver_realm confirmed ON confirmed.id=confirmation.realm_id
         WHERE p.id=$3 AND p.status=0
         FOR NO KEY UPDATE OF p",
        &[&actor, &realm, &id],
    ).await?;
    let [row] = rows.as_slice() else {
        return Ok(None);
    };
    let owner: i32 = row.try_get("referred_by_id")?;
    if owner != actor
        && (!write.is_administrator()
            || row.try_get::<_, i16>("invited_as")? == 100 && !write.is_owner())
    {
        return Ok(None);
    }
    let email: &str = row.try_get("email")?;
    let key: &str = row.try_get("confirmation_key")?;
    if !row.try_get::<_, bool>("confirmation_realm_ok")?
        || !simple_address(email)
        || key.is_empty()
        || !key.bytes().all(|byte| byte.is_ascii_alphanumeric())
    {
        return Ok(None);
    }
    let expiry: Option<std::time::SystemTime> = row.try_get("expiry_date")?;
    let invited_at: Option<std::time::SystemTime> = match delivery {
        Delivery::Initial(_) => Some(row.try_get("invited_at")?),
        Delivery::Resend => None,
    };
    let timestamp = tx
        .query_one(
            "WITH sent AS (SELECT coalesce($1::timestamptz, clock_timestamp()) AS at)
         SELECT at,to_char(at AT TIME ZONE 'UTC','Dy, DD Mon YYYY HH24:MI:SS \"+0000\"') FROM sent",
            &[&invited_at],
        )
        .await?;
    let now: std::time::SystemTime = timestamp.try_get(0)?;
    let rfc2822_date: String = timestamp.try_get(1)?;
    let reminder = expiry.filter(|date| match delivery {
        Delivery::Initial(minutes) => {
            minutes.is_some_and(|minutes| minutes >= MINIMUM_REMINDER_MINUTES)
        }
        Delivery::Resend => date
            .duration_since(now)
            .is_ok_and(|remaining| remaining.as_secs() >= 4 * 86_400),
    });
    if policy.native_mail {
        let Some(account) = account_policy.filter(|account| account.public_signup_enabled()) else {
            return Ok(None);
        };
        if (reminder.is_some() && !policy.native_reminders)
            || expiry.is_some_and(|date| date < now)
            || row.try_get::<_, &str>("default_language")? != "en"
            || row.try_get::<_, Option<&str>>("confirmation_realm")? != Some("")
            || account.check_realm_email(tx, realm, email).await?.is_none()
            || !native_signup_invitation(tx, id, realm, account).await?
        {
            return Ok(None);
        }
    }
    tx.execute(
        "WITH event AS (SELECT $2::timestamptz AT TIME ZONE 'UTC' AS sent),
              bucket AS (
                  SELECT CASE WHEN sent = date_trunc('day', sent) THEN sent
                         ELSE date_trunc('day', sent) + interval '1 day' END AS boundary FROM event
              )
         INSERT INTO zulip.analytics_realmcount (realm_id,property,subgroup,end_time,value)
         SELECT $1,'invites_sent::day',NULL,boundary AT TIME ZONE 'UTC',1 FROM bucket
         ON CONFLICT (realm_id,property,end_time) WHERE subgroup IS NULL
         DO UPDATE SET value=analytics_realmcount.value+EXCLUDED.value",
        &[&realm, &now],
    )
    .await?;
    invitation_write::clear_reminders(tx, email).await?;
    let origin = match (
        policy.native_mail,
        row.try_get::<_, Option<&str>>("confirmation_realm")?,
    ) {
        (false, Some(subdomain)) => branding.realm_url(subdomain),
        _ => branding.root_domain_uri.clone(),
    };
    let activate_url = format!("{}/accounts/do_confirm/{key}", origin.trim_end_matches('/'));
    let name: &str = row.try_get("full_name")?;
    let referrer: &str = row.try_get("delivery_email")?;
    let realm_name: &str = row.try_get("realm_name")?;
    let language: &str = row.try_get("default_language")?;
    if let Some(expiry) = reminder {
        let reminder = expiry - std::time::Duration::from_secs(2 * 86_400);
        let data = json!({
            "template_prefix":"zerver/emails/invitation_reminder",
            "from_name":null,
            "from_address":"TOKENIZED_NO_REPLY",
            "language":language,
            "context":{
                "realm_url":branding.realm_url(row.try_get("string_id")?),
                "realm_name":realm_name,
                "root_domain_url":branding.root_domain_uri,
                "external_url_scheme":branding.external_uri_scheme,
                "external_host":branding.external_host,
                "user_name":name,
                "corporate_enabled":policy.corporate_enabled,
                "activate_url":activate_url,
                "referrer_name":name,
                "referrer_email":referrer,
                "referrer_realm_name":realm_name,
            },
        });
        tx.execute(
            "INSERT INTO zulip.zerver_scheduledemail (scheduled_timestamp,data,realm_id,address,type)
             VALUES ($1,$2,$3,$4,3)",
            &[&reminder, &data.to_string(), &realm, &email],
        ).await?;
    }
    if policy.native_mail {
        return Ok(Some(InvitationMail::Native(TextEmail {
            recipient: email.to_owned(),
            subject: format!("Invitation to join {realm_name} on Zulip"),
            body: format!(
                "{name} invited you to join {realm_name} on Zulip.\n\nAccept the invitation: {activate_url}\n"
            ),
        })));
    }
    let event = json!({
        "template_prefix":"zerver/emails/invitation",
        "to_emails":[email],
        "from_address":policy.sender(),
        "language":language,
        "context":{
            "referrer_full_name":name,
            "referrer_email":referrer,
            "activate_url":activate_url,
            "referrer_realm_name":realm_name,
            "corporate_enabled":policy.corporate_enabled,
        },
        "remove_suppressed_destination":true,
        "realm_id":realm,
        "date":rfc2822_date,
    });
    Ok(Some(InvitationMail::Legacy(event)))
}

async fn native_signup_invitation(
    tx: &Transaction<'_>,
    id: i64,
    realm: i32,
    account: &super::user_create::Policy,
) -> Result<bool, Error> {
    let row = tx.query_opt(
        &format!("SELECT NOT p.full_name_validated AND coalesce(p.welcome_message_custom_text,'')=''
            AND NOT p.realm_creation AND NOT p.is_realm_importer AND p.external_auth_id IS NULL
            AND p.password_required AND p.multiuse_invite_id IS NULL AND p.created_user_id IS NULL
            AND NOT EXISTS (SELECT 1 FROM zulip.zerver_preregistrationuser_groups groups
                WHERE groups.preregistrationuser_id=p.id)
            AND NOT EXISTS (SELECT 1 FROM zulip.zerver_preregistrationuser_streams chosen
                LEFT JOIN zulip.zerver_stream channel ON channel.id=chosen.stream_id AND channel.realm_id=p.realm_id
                WHERE chosen.preregistrationuser_id=p.id
                  AND (channel.id IS NULL OR channel.invite_only OR channel.deactivated))
         FROM zulip.zerver_preregistrationuser p JOIN zulip.zerver_realm r ON r.id=p.realm_id
         WHERE p.id=$1 AND r.id=$2 AND r.string_id='' AND {VALID_REALM} AND {EMAIL_AUTH}
           AND (r.default_avatar_source='G' OR $3) AND (NOT r.send_welcome_emails OR $4)"),
        &[&id, &realm, &account.supports_generated_avatars(), &account.supports_welcome_delivery()],
    ).await?;
    row.map_or(Ok(false), |row| row.try_get(0))
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let target = if browser {
        "@zulip_django_invite_resend_web"
    } else {
        "@zulip_django_invite_resend_api"
    };
    (StatusCode::NOT_IMPLEMENTED, [("x-accel-redirect", target)]).into_response()
}
