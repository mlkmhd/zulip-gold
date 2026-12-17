use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use rand::distr::{Alphanumeric, SampleString};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Semaphore;
use tokio_postgres::{Error, Transaction};

use super::{
    ScheduledWriteConfig,
    activity::ActivityPublisher,
    message_send::{self, DirectMode},
    own_profile_presentation::DefaultAvatarPolicy,
    realm_write::RealmWrite,
    scheduled_body::{self, Body},
    scheduled_previews,
    user_create_profile::{self, Identity},
    user_reactivate,
    user_settings_write::UserCache,
};
use crate::draft_recipients::is_cross_realm_bot;

pub(super) const FIELDS: &[&str] = &["client", "email", "full_name", "password"];
pub(super) const QUEUE: &str = "deferred_email_senders";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    corporate_enabled: bool,
    billing_enabled: bool,
    ldap_enabled: bool,
    development_log_emails: bool,
    standard_password_hasher: bool,
    minimum_length: usize,
    maximum_length: usize,
    minimum_guesses: u64,
    root_url: String,
    external_host: String,
    external_url_scheme: String,
    email_sender_name: Option<String>,
    email_sender_address: String,
    profile_cache_manifest: PathBuf,
    welcome_bot_email: String,
    navigation_video_url: String,
    default_avatar_uri: String,
    gravatar_enabled: bool,
    gravatar_realm_overrides: BTreeMap<i32, bool>,
}

pub struct Policy {
    settings: Settings,
    slots: Arc<Semaphore>,
}

impl Policy {
    pub fn from_file(path: &Path) -> io::Result<Self> {
        let settings: Settings = serde_json::from_slice(&std::fs::read(path)?)?;
        if settings.minimum_length > settings.maximum_length
            || settings.maximum_length > 100
            || !scheduled_body::external_video_link(&settings.navigation_video_url)
            || !matches!(
                settings.external_url_scheme.as_str(),
                "http://" | "https://"
            )
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid account creation policy",
            ));
        }
        Ok(Self {
            settings,
            slots: Arc::new(Semaphore::new(2)),
        })
    }

    pub(super) fn input(&self, form: &super::form::Form) -> Option<Identity> {
        if self.settings.billing_enabled
            || self.settings.ldap_enabled
            || self.settings.development_log_emails
            || !self.settings.standard_password_hasher
        {
            return None;
        }
        Identity::parse(
            form,
            self.settings.minimum_length,
            self.settings.maximum_length,
        )
    }
}

pub(super) struct Prepared<'a> {
    write: RealmWrite<'a>,
    identity: Identity,
    slot: Option<tokio::sync::OwnedSemaphorePermit>,
    realm_name: String,
    origin: String,
    group_ids: [i64; 2],
    workplace_is_members: bool,
    welcome_bot: i32,
    internal_client: i32,
}

pub(super) async fn prepare<'a>(
    transaction: Transaction<'a>,
    (actor, realm): (i32, i32),
    identity: &Identity,
    config: &ScheduledWriteConfig,
    policy: &Policy,
) -> Result<Option<Prepared<'a>>, Error> {
    let (Some(origin), Some(bot_emails)) = (
        config.realm_urls.get(&realm),
        config.cross_realm_bot_emails.as_deref(),
    ) else {
        return Ok(None);
    };
    if !is_cross_realm_bot(&policy.settings.welcome_bot_email, bot_emails) {
        return Ok(None);
    }
    let write = RealmWrite::lock(transaction, actor, realm).await?;
    if !write.is_administrator() {
        return Ok(None);
    }
    let Some(row) = write.transaction.query_opt(
        "SELECT r.name, members.usergroup_ptr_id, full_members.usergroup_ptr_id,
             workplace.name, bot.id, internal.id
         FROM zulip.zerver_realm r
         JOIN zulip.zerver_realmuserdefault defaults ON defaults.realm_id=r.id
         JOIN zulip.zerver_userprofile admin ON admin.id=$1 AND admin.can_create_users AND NOT admin.is_bot
         JOIN zulip.zerver_namedusergroup members ON members.realm_id=r.id
            AND members.name='role:members' AND members.is_system_group
         JOIN zulip.zerver_namedusergroup full_members ON full_members.realm_id=r.id
            AND full_members.name='role:fullmembers' AND full_members.is_system_group
         JOIN zulip.zerver_namedusergroup workplace ON workplace.usergroup_ptr_id=r.workplace_users_group_id
            AND workplace.realm_id=r.id AND workplace.is_system_group
            AND workplace.name IN ('role:members','role:everyone')
         JOIN zulip.zerver_namedusergroup user_access ON user_access.usergroup_ptr_id=r.can_access_all_users_group_id
            AND user_access.is_system_group AND user_access.name='role:everyone'
         JOIN zulip.zerver_userprofile bot ON upper(bot.email::text)=upper($4::text)
            AND bot.is_bot AND bot.is_active
         JOIN zulip.zerver_client internal ON internal.name='Internal'
         WHERE r.id=$2 AND r.default_language='en' AND r.default_avatar_source='G'
           AND r.waiting_period_threshold=0 AND NOT r.emails_restricted_to_domains
           AND NOT r.disallow_disposable_email_addresses AND NOT r.require_unique_names
           AND r.signup_announcements_stream_id IS NULL AND NOT r.send_welcome_emails
           AND r.welcome_message_custom_text='' AND r.demo_organization_scheduled_deletion_date IS NULL
           AND r.org_type NOT IN (30,35) AND defaults.email_address_visibility=1
           AND NOT EXISTS (SELECT 1 FROM zulip.zerver_defaultstream d WHERE d.realm_id=$2)
           AND NOT EXISTS (SELECT 1 FROM zulip.zerver_onboardingusermessage o WHERE o.realm_id=$2)
           AND NOT EXISTS (SELECT 1 FROM zulip.zerver_userprofile u WHERE u.realm_id=$2 AND
              upper(u.delivery_email::text)=upper($3::text))
           AND NOT EXISTS (SELECT 1 FROM zulip.zerver_preregistrationuser i
                WHERE upper(i.email::text)=upper($3::text))
           AND NOT EXISTS (SELECT 1 FROM zulip.zerver_scheduledemail e
                WHERE e.type=3 AND upper(e.address::text)=upper($3::text))",
        &[&actor, &realm, &identity.email, &policy.settings.welcome_bot_email],
    ).await? else {
        return Ok(None);
    };
    let Ok(slot) = policy.slots.clone().try_acquire_owned() else {
        return Ok(None);
    };
    let password = identity.password.clone();
    let guesses = policy.settings.minimum_guesses;
    let Ok(true) =
        tokio::task::spawn_blocking(move || zxcvbn::zxcvbn(&password, &[]).guesses() >= guesses)
            .await
    else {
        return Ok(None);
    };
    Ok(Some(Prepared {
        write,
        identity: Identity {
            email: identity.email.clone(),
            full_name: identity.full_name.clone(),
            password: identity.password.clone(),
        },
        slot: Some(slot),
        realm_name: row.try_get(0)?,
        origin: origin.clone(),
        group_ids: [row.try_get(1)?, row.try_get(2)?],
        workplace_is_members: row.try_get::<_, &str>(3)? == "role:members",
        welcome_bot: row.try_get(4)?,
        internal_client: row.try_get(5)?,
    }))
}

impl Prepared<'_> {
    pub(super) async fn audit_count(&self) -> Result<Value, Error> {
        let users = self.write.transaction.query(
            "SELECT is_bot,role,count(*) FROM zulip.zerver_userprofile WHERE realm_id=$1 AND is_active
             GROUP BY is_bot,role",
            &[&self.write.realm],
        ).await?;
        let mut counts = json!({"100":0,"200":0,"300":0,"400":0,"600":0});
        let (mut humans, mut guests, mut bots): (i64, i64, i64) = (0, 0, 0);
        for row in users {
            let is_bot: bool = row.try_get(0)?;
            let role: i16 = row.try_get(1)?;
            let count: i64 = row.try_get(2)?;
            if is_bot {
                bots += count;
            } else {
                humans += count;
                if role == 600 {
                    guests += count;
                }
                counts[role.to_string()] = json!(count);
            }
        }
        counts["non_workplace_users"] = json!(if self.workplace_is_members { guests } else { 0 });
        counts["workplace_users"] = json!(if self.workplace_is_members {
            humans - guests
        } else {
            humans
        });
        Ok(json!({"11":counts,"12":bots}))
    }

    fn email(&self, policy: &Policy, target: i32) -> Value {
        let settings = &policy.settings;
        json!({
            "template_prefix":"zerver/emails/account_registered",
            "from_name":settings.email_sender_name,
            "from_address":settings.email_sender_address,
            "language":null,
            "context":{
                "realm_url":self.origin,
                "realm_name":self.realm_name,
                "root_domain_url":settings.root_url,
                "external_url_scheme":settings.external_url_scheme,
                "external_host":settings.external_host,
                "user_name":self.identity.full_name,
                "corporate_enabled":settings.corporate_enabled,
                "realm_creation":false,
                "email":self.identity.email,
                "is_realm_admin":false,
                "getting_organization_started_link":format!("{}/help/moving-to-zulip",self.origin),
                "getting_user_started_link":format!("{}/help/getting-started-with-zulip",self.origin),
            },
            "to_user_ids":[target],
            "to_emails":null,
        })
    }
}

pub(super) struct CreatedEffects {
    pub target: i32,
    pub recipients: Vec<i32>,
    pub events: [Value; 3],
    pub email: Value,
    pub cache: UserCache,
    pub cache_manifest: PathBuf,
}

impl Prepared<'_> {
    pub(super) async fn create(
        mut self,
        policy: &Policy,
        config: &ScheduledWriteConfig,
        activity: &ActivityPublisher,
    ) -> Result<i32, Box<dyn std::error::Error + Send + Sync>> {
        let password = std::mem::take(&mut self.identity.password);
        let slot = self.slot.take().expect("reserved credential hasher");
        let password_hash = tokio::task::spawn_blocking(move || {
            let _slot = slot;
            user_create_profile::hash_password(&password)
        })
        .await?
        .ok_or("could not hash new account password")?;
        let api_key = Alphanumeric.sample_string(&mut rand::rng(), 32);
        let tx = &self.write.transaction;
        let realm = self.write.realm;
        let actor = self.write.actor;
        let profile = user_create_profile::insert(
            tx,
            realm,
            &self.identity.email,
            &self.identity.full_name,
            &password_hash,
            &api_key,
        )
        .await?;
        let target: i32 = profile.try_get("id")?;
        let date_joined: std::time::SystemTime = profile.try_get("date_joined")?;
        let formatted_joined: &str = profile.try_get("date_joined_api")?;
        tx.execute(
            "INSERT INTO zulip.zerver_usergroupmembership (user_profile_id,user_group_id)
             SELECT $1,group_id FROM unnest($2::bigint[]) AS group_id",
            &[&target, &&self.group_ids[..]],
        )
        .await?;
        let counts = json!({"10":self.audit_count().await?});
        tx.execute(
            "INSERT INTO zulip.zerver_realmauditlog
             (realm_id,acting_user_id,modified_user_id,event_type,event_time,extra_data,backfilled)
             VALUES ($1,$2,$3,101,$4,CAST($5 AS text)::jsonb,false)",
            &[&realm, &actor, &target, &date_joined, &counts.to_string()],
        )
        .await?;
        tx.execute(
            "INSERT INTO zulip.zerver_realmauditlog
             (realm_id,acting_user_id,modified_user_id,modified_user_group_id,event_type,event_time,extra_data,backfilled)
             SELECT $1,$2,$3,group_id,703,$4,'{}'::jsonb,false
             FROM unnest($5::bigint[]) AS group_id",
            &[&realm, &actor, &target, &date_joined, &&self.group_ids[..]],
        ).await?;
        tx.execute(
            "INSERT INTO zulip.zerver_onboardingstep (user_id,onboarding_step,timestamp)
             VALUES ($1,'visibility_policy_banner',$2)",
            &[&target, &date_joined],
        )
        .await?;
        let settings = &policy.settings;
        let avatar = DefaultAvatarPolicy {
            gravatar_enabled: settings.gravatar_enabled,
            gravatar_realm_overrides: &settings.gravatar_realm_overrides,
            default_avatar_uri: Some(&settings.default_avatar_uri),
        }
        .resolve(realm, 1, &self.identity.email, str::to_lowercase, |_| None)
        .ok_or("invalid default avatar URL")?;
        let data = json!({
            "person":{
                "user_id":target,
                "email":self.identity.email,
                "avatar_url":avatar,
                "avatar_source":"G",
                "avatar_version":1,
                "full_name":self.identity.full_name,
                "is_admin":false,
                "is_owner":false,
                "is_guest":false,
                "role":400,
                "is_active":true,
                "is_imported_stub":false,
                "timezone":"",
                "date_joined":formatted_joined,
                "delivery_email":self.identity.email,
                "is_bot":false,
                "profile_data":{},
            },
            "inaccessible_user":false,
            "type":"realm_user",
            "op":"add",
        });
        let [members, full_members] = self.group_ids.map(|group_id| {
            json!({
                "group_id":group_id, "user_ids":[target], "type":"user_group", "op":"add_members",
            })
        });
        let recipients = tx
            .query(
                "SELECT id FROM zulip.zerver_userprofile WHERE realm_id=$1 AND is_active",
                &[&realm],
            )
            .await?
            .iter()
            .map(|row| row.try_get(0))
            .collect::<Result<Vec<_>, Error>>()?;
        let cache = UserCache::from_keys(user_reactivate::profile_keys(
            target,
            realm,
            &self.identity.email,
            &self.identity.email,
            &api_key,
        ));
        cache.invalidate(&settings.profile_cache_manifest).await?;
        let effects = CreatedEffects {
            target,
            recipients,
            events: [data, members, full_members],
            email: self.email(policy, target),
            cache,
            cache_manifest: settings.profile_cache_manifest.clone(),
        };
        let url = &settings.navigation_video_url;
        let content = format!(
            "Hello, and welcome to Zulip!👋 \n\n\nTo learn more, check out our [getting started guide](/help/getting-started-with-zulip)! \n\n\nYou can always come back to the [Welcome to Zulip video]({url}) for a quick app overview."
        );
        let href = scheduled_body::attribute("href", url);
        let html = format!(
            "<p>Hello, and welcome to Zulip!<span aria-label=\"wave\" class=\"emoji emoji-1f44b\" role=\"img\" title=\"wave\">:wave:</span> </p>\n\
             <p>To learn more, check out our <a href=\"/help/getting-started-with-zulip\">getting started guide</a>! </p>\n\
             <p>You can always come back to the <a {href}>Welcome to Zulip video</a> for a quick app overview.</p>"
        );
        let mut body = Body::without_uploads(content.clone(), html);
        if !scheduled_previews::prepare(tx, realm, &mut body, config)
            .await?
            .is_some_and(|thumbnails| thumbnails.is_empty())
        {
            return Err("unsupported new-account video preview".into());
        }
        let input = message_send::Input::internal_direct(content, target);
        let direct = input
            .prepare_direct(
                self.write.transaction,
                config,
                self.welcome_bot,
                realm,
                &[target],
                DirectMode::Onboarding(body, Box::new(effects)),
            )
            .await?
            .ok_or("could not prepare welcome direct message")?;
        direct
            .send(
                &input,
                (self.internal_client, "Internal"),
                config
                    .send_cache
                    .as_ref()
                    .expect("account creation requires message cache"),
                activity,
            )
            .await?;
        Ok(target)
    }
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let target = if browser {
        "@zulip_django_user_create_web"
    } else {
        "@zulip_django_user_create_api"
    };
    (StatusCode::NOT_IMPLEMENTED, [("x-accel-redirect", target)]).into_response()
}
