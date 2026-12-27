use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use tokio_postgres::{Error, Transaction};

use super::{
    form::Form, invitation_write, invite_resend, multiuse_invite_write,
    public_settings::BrandingPolicy,
};

pub(super) const PATH: &str = "/api/v1/invites";
pub(super) const SESSION_PATH: &str = "/json/invites";
pub(super) const FIELDS: &[&str] = &[
    "client",
    "group_ids",
    "include_realm_default_subscriptions",
    "invite_as",
    "invite_expires_in_minutes",
    "invitee_emails",
    "notify_referrer_on_join",
    "stream_ids",
    "welcome_message_custom_text",
];

pub(super) struct Change {
    options: multiuse_invite_write::Change,
    email: String,
    notify: bool,
}

impl Change {
    pub fn from_form(form: &Form, default_minutes: i32) -> Option<Self> {
        // The Python email parser also accepts address lists, labels and
        // comments. Handle the unambiguous single-address form here.
        let email = form
            .value("invitee_emails")?
            .trim_matches([' ', '\t', '\n', '\r']);
        if !is_plain_email(email) || form.value("stream_ids").is_none() {
            return None;
        }
        Some(Self {
            options: multiuse_invite_write::Change::from_form(form, default_minutes)?,
            email: email.to_owned(),
            notify: form
                .json_bool("notify_referrer_on_join")
                .ok()?
                .unwrap_or(true),
        })
    }

    pub async fn prepare<'a>(
        &self,
        transaction: Transaction<'a>,
        actor: i32,
        realm: i32,
        policy: &invite_resend::Policy,
        branding: &BrandingPolicy,
        account_policy: Option<&super::user_create::Policy>,
    ) -> Result<Option<Prepared<'a>>, Error> {
        let Some(invitation) = self
            .options
            .prepare_kind(
                transaction,
                actor,
                realm,
                branding,
                multiuse_invite_write::Kind::Email,
                false,
            )
            .await?
        else {
            return Ok(None);
        };
        let write = &invitation.write;
        let tx = &write.transaction;
        let (local, domain) = self.email.split_once('@').expect("validated address");
        let domain = domain.to_ascii_lowercase();
        let constraints = tx.query_one(
            "SELECT NOT (r.invite_required OR $4)
                    OR EXISTS (
                       SELECT 1 FROM zulip.zerver_userprofile u
                       WHERE upper(u.delivery_email::text)=upper($2::text)
                         AND (u.realm_id=r.id OR u.is_bot)
                    )
                    OR upper($2::text)=ANY($3::text[]) AS unavailable,
                    r.disallow_disposable_email_addresses,
                    EXISTS (SELECT 1 FROM zulip.zerver_realmdomain d WHERE d.realm_id=r.id
                       AND (d.domain = $5 OR (d.allow_subdomains AND right($5, length(d.domain)+1) = '.' || d.domain))) AS domain_allowed
             FROM zulip.zerver_realm r WHERE r.id=$1",
            &[&realm, &self.email, &policy.reserved_emails(), &write.is_administrator(), &domain],
        ).await?;
        if constraints.try_get::<_, bool>("unavailable")?
            || !policy.uses_native_mail()
                && (write.restricts_email_domains
                    && (local.contains('+')
                        || !constraints.try_get::<_, bool>("domain_allowed")?)
                    || !write.restricts_email_domains
                        && constraints.try_get::<_, bool>("disallow_disposable_email_addresses")?
                        && !policy.permits_domain(&domain))
        {
            return Ok(None);
        }

        let id: i64 = tx.query_one(
            "INSERT INTO zulip.zerver_preregistrationuser
                 (email, full_name, full_name_validated, referred_by_id, notify_referrer_on_join,
                  invited_at, realm_creation, welcome_message_custom_text, password_required,
                  status, realm_id, invited_as, include_realm_default_subscriptions, is_realm_importer)
             VALUES ($1, '', false, $2, $3, clock_timestamp(), false, $4, true,
                     0, $5, $6, $7, false) RETURNING id",
            &[&self.email, &actor, &self.notify, &self.options.welcome_text, &realm,
              &self.options.invite_as, &self.options.include_defaults],
        ).await?.try_get(0)?;
        if !self.options.channels.is_empty() {
            tx.execute(
                "INSERT INTO zulip.zerver_preregistrationuser_streams (preregistrationuser_id, stream_id)
                 SELECT $1, id FROM unnest($2::bigint[]) AS id",
                &[&id, &self.options.channels],
            ).await?;
        }
        if !self.options.groups.is_empty() {
            tx.execute(
                "INSERT INTO zulip.zerver_preregistrationuser_groups (preregistrationuser_id, namedusergroup_id)
                 SELECT $1, id FROM unnest($2::bigint[]) AS id",
                &[&id, &self.options.groups],
            ).await?;
        }
        let mut confirmed = false;
        for _ in 0..3 {
            let key = invitation_write::confirmation_key();
            let inserted = tx.execute(
                "WITH sent AS (SELECT clock_timestamp() AS sent_at)
                 INSERT INTO zulip.confirmation_confirmation
                    (object_id, date_sent, confirmation_key, content_type_id, type, realm_id, expiry_date)
                 SELECT $1, sent.sent_at, $2, $3, 2, $4, sent.sent_at + $5::integer * interval '1 minute'
                 FROM sent ON CONFLICT (type, confirmation_key) DO NOTHING",
                &[&id, &key, &invitation.content_type, &realm, &self.options.expires],
            ).await?;
            if inserted == 1 {
                confirmed = true;
                break;
            }
        }
        if !confirmed {
            return Ok(None);
        }
        let Some(email) = invite_resend::prepare_email(
            write,
            id,
            policy,
            branding,
            invite_resend::Delivery::Initial(self.options.expires),
            account_policy,
        )
        .await?
        else {
            return Ok(None);
        };
        let audience = invitation_write::audience(tx, realm, actor).await?;
        Ok(Some(Prepared {
            transaction: invitation.write.transaction,
            email,
            audience,
        }))
    }
}

fn is_plain_email(address: &str) -> bool {
    if address.len() > 254 || !invite_resend::simple_address(address) {
        return false;
    }
    let (local, domain) = address.split_once('@').expect("checked address");
    !local.starts_with('.')
        && !local.ends_with('.')
        && !local.contains("..")
        && (domain == "localhost" || domain.contains('.'))
        && domain.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
        })
}

pub(super) struct Prepared<'a> {
    pub transaction: Transaction<'a>,
    pub email: invite_resend::InvitationMail,
    pub audience: Vec<i32>,
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let target = if browser {
        "@zulip_django_invite_create_web"
    } else {
        "@zulip_django_invite_create_api"
    };
    (StatusCode::NOT_IMPLEMENTED, [("x-accel-redirect", target)]).into_response()
}
