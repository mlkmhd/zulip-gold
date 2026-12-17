use std::{
    io,
    path::{Path, PathBuf},
};

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_postgres::{Error, Transaction};

use super::{
    api_key_write::CacheManifest, form::Form, locale::Locales,
    own_profile_presentation::TimezoneAliases, realm_write::RealmWrite, user_reactivate,
    user_settings_write::UserCache,
};

pub(super) const PATH: &str = "/api/v1/realm/deactivate";
pub(super) const SESSION_PATH: &str = "/json/realm/deactivate";
pub(super) const FIELDS: &[&str] = &["client", "deletion_delay_days"];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FilePolicy {
    billing_enabled: bool,
    push_bouncer: bool,
    email_always_enqueued: bool,
    support_email: String,
    installation_name: String,
    default_time_zone: String,
    tzdata_file: PathBuf,
    min_deletion_days: Option<i32>,
    max_deletion_days: Option<i32>,
}

pub struct Policy {
    settings: FilePolicy,
    timezones: TimezoneAliases,
}

impl Policy {
    pub fn from_file(path: &Path) -> io::Result<Self> {
        let policy: FilePolicy = serde_json::from_slice(&std::fs::read(path)?)?;
        if policy.billing_enabled
            || policy.push_bouncer
            || !policy.email_always_enqueued
            || policy.installation_name.is_empty()
            || policy.default_time_zone.is_empty()
            || !super::invite_resend::simple_address(&policy.support_email)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Realm deactivation requires queued email with no billing or push bouncer",
            ));
        }
        let timezones = TimezoneAliases::parse(&std::fs::read_to_string(&policy.tzdata_file)?)
            .map_err(|line| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("Invalid time zone alias on line {}", line.0),
                )
            })?;
        Ok(Self {
            settings: policy,
            timezones,
        })
    }
}

pub(super) struct Change {
    delay: Option<i32>,
}

impl Change {
    pub fn from_form(form: &Form) -> Option<Self> {
        if form.value("method").is_some() {
            return None;
        }
        let delay = serde_json::from_str::<Option<i32>>(
            form.value("deletion_delay_days").unwrap_or("null"),
        )
        .ok()?;
        if delay.is_some_and(|days| days <= 0 || days > 1_000_000) {
            return None;
        }
        Some(Self { delay })
    }

    pub async fn prepare<'a>(
        &self,
        transaction: Transaction<'a>,
        actor: i32,
        realm: i32,
        policy: &Policy,
        manifest: &CacheManifest,
        locales: &Locales,
    ) -> Result<Option<Prepared<'a>>, Error> {
        let timezones = &policy.timezones;
        let policy = &policy.settings;
        if policy
            .max_deletion_days
            .is_some_and(|max| self.delay.is_none_or(|days| days > max))
            || policy
                .min_deletion_days
                .is_some_and(|min| self.delay.is_some_and(|days| days < min))
        {
            return Ok(None);
        }
        let write = RealmWrite::lock(transaction, actor, realm).await?;
        if !write.is_owner() {
            return Ok(None);
        }
        let tx = &write.transaction;
        let Some(row) = tx.query_opt(
            "SELECT r.name, r.string_id, r.workplace_users_group_id, g.name AS workplace_role,
                    actor.full_name
             FROM zulip.zerver_realm r
             JOIN zulip.zerver_userprofile actor ON actor.realm_id=r.id AND actor.id=$2 AND NOT actor.is_bot
             LEFT JOIN zulip.zerver_namedusergroup g ON g.usergroup_ptr_id=r.workplace_users_group_id
             WHERE r.id=$1 AND r.demo_organization_scheduled_deletion_date IS NULL",
            &[&realm, &actor],
        ).await? else {
            return Ok(None);
        };
        let Some((cache, recipients)) = manifest.realm_profiles(tx, realm).await? else {
            return Ok(None);
        };
        let subdomain: &str = row.try_get("string_id")?;
        let realm_cache = UserCache::from_keys(vec![
            format!("realm_user_dicts:{realm}"),
            format!("active_user_ids:{realm}"),
            format!("bot_dicts_in_realm:{realm}"),
            format!("realm_alert_words:{realm}"),
            format!("realm_alert_words_automaton:{realm}"),
            format!("active_non_guest_user_ids:{realm}"),
            format!("active_guest_user_ids:{realm}"),
            format!("realm_rendered_description:{subdomain}"),
            format!("realm_text_description:{subdomain}"),
        ]);
        let owners = tx.query(
            "SELECT id,delivery_email,default_language,coalesce(nullif(timezone,''),$2) AS timezone
             FROM zulip.zerver_userprofile WHERE realm_id=$1 AND NOT is_bot AND is_active AND role=100
             ORDER BY id",
            &[&realm, &policy.default_time_zone],
        ).await?;
        let mut emails = Vec::with_capacity(owners.len());
        let dates = tx
            .query_one(
                "WITH moment AS (SELECT clock_timestamp() AS at)
             SELECT at, at + ($1::integer::bigint * 86400) * interval '1 second' FROM moment",
                &[&self.delay],
            )
            .await?;
        let time: std::time::SystemTime = dates.try_get(0)?;
        let deletion: Option<std::time::SystemTime> = dates.try_get(1)?;
        for owner in owners {
            let id: i32 = owner.try_get(0)?;
            let email: &str = owner.try_get(1)?;
            let language: &str = owner.try_get(2)?;
            let timezone = timezones.canonical(owner.try_get::<_, &str>(3)?);
            if !super::invite_resend::simple_address(email) {
                return Ok(None);
            }
            let Some(local) = tx
                .query_opt(
                    "SELECT to_char($2::timestamptz AT TIME ZONE zone.name, 'YYYY-MM-DD'),
                        to_char($3::timestamptz AT TIME ZONE zone.name, 'YYYY-MM-DD')
                 FROM pg_timezone_names zone WHERE zone.name=$1",
                    &[&timezone, &time, &deletion],
                )
                .await?
            else {
                return Ok(None);
            };
            let mut context = json!({
                "realm_name":row.try_get::<_, &str>("name")?, "is_demo_organization":false,
                "acting_user":true, "initiated_deactivation":id == actor,
                "event_date":local.try_get::<_, &str>(0)?, "data_already_deleted":false,
                "scheduled_deletion_date":local.try_get::<_, Option<&str>>(1)?,
            });
            if id != actor {
                context["deactivating_owner"] = row.try_get::<_, &str>("full_name")?.into();
            }
            let name = locales
                .gettext(language, "{service_name} account security")
                .replace("{service_name}", &policy.installation_name);
            emails.push(json!({
                "template_prefix":"zerver/emails/realm_deactivated", "to_user_ids":null,
                "to_emails":[email], "from_name":name, "from_address":policy.support_email,
                "reply_to_email":null, "language":language, "date":null, "context":context,
                "realm_id":realm, "remove_suppressed_destination":false,
            }));
        }
        tx.execute(
            "UPDATE zulip.zerver_realm SET deactivated=true,
                 scheduled_deletion_date=coalesce($2,scheduled_deletion_date) WHERE id=$1",
            &[&realm, &deletion],
        )
        .await?;
        let role_counts = user_reactivate::role_count(&write, &row).await?;
        write
            .audit_as(
                201,
                json!({"10":role_counts,"deactivation_reason":"owner_request"}),
                Some(actor),
            )
            .await?;
        tx.execute(
            "DELETE FROM zulip.zerver_scheduledemail_users link USING zulip.zerver_scheduledemail mail
             WHERE link.scheduledemail_id=mail.id AND mail.realm_id=$1",
            &[&realm],
        ).await?;
        tx.execute(
            "DELETE FROM zulip.zerver_scheduledemail WHERE realm_id=$1",
            &[&realm],
        )
        .await?;
        let users = tx
            .query(
                "SELECT id FROM zulip.zerver_userprofile WHERE realm_id=$1",
                &[&realm],
            )
            .await?
            .iter()
            .map(|row| row.try_get(0))
            .collect::<Result<_, _>>()?;
        Ok(Some(Prepared {
            transaction: write.transaction,
            cache,
            realm_cache,
            recipients,
            users,
            emails,
        }))
    }
}

pub(super) struct Prepared<'a> {
    pub transaction: Transaction<'a>,
    pub cache: UserCache,
    pub realm_cache: UserCache,
    pub recipients: Vec<i32>,
    pub users: std::collections::HashSet<i32>,
    pub emails: Vec<Value>,
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let destination = if browser {
        "@zulip_django_realm_deactivate_web"
    } else {
        "@zulip_django_realm_deactivate_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", destination)],
    )
        .into_response()
}
