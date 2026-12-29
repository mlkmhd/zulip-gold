use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

use axum::{
    http::{StatusCode, Uri},
    response::{IntoResponse, Response},
};
use rand::distr::{Alphanumeric, SampleString};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio_postgres::{Error, Row, Transaction};

use super::{
    ScheduledWriteConfig,
    activity::ActivityPublisher,
    email_domain_policy::{DisposableDomains, DomainCheck, check_domain},
    generated_avatar::GeneratedAvatars,
    message_send::{self, DirectMode},
    own_profile_presentation::{DefaultAvatarPolicy, version_default_url},
    peer_profile_card::may_show_delivery_email,
    realm_write::{RealmWrite, active_recipients},
    scheduled_body::{self, Body},
    scheduled_previews,
    user_create_channel::DefaultChannels,
    user_create_guest_peers::prepare_guest_peers,
    user_create_history::OnboardingHistory,
    user_create_profile::{self, AccountRole, Identity, NewProfile},
    user_reactivate,
    user_reads::native_welcome_email,
    user_settings_write::UserCache,
};
use crate::{
    account_identity::standard_domain,
    draft_recipients::is_cross_realm_bot,
    native_mail_job::{self, TextEmail},
};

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
    use_native_mail: bool,
    disposable_domains: Option<DisposableDomains>,
    generated_avatars: Option<Arc<GeneratedAvatars>>,
    welcome_delivery: bool,
    slots: Arc<Semaphore>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RestrictedProfile {
    email_domain: String,
    avatar_url: String,
}

impl RestrictedProfile {
    fn for_native_realm(origin: &str) -> Option<Self> {
        let uri: Uri = origin.parse().ok()?;
        let email_domain = uri.host().filter(|host| standard_domain(host))?;
        Some(Self {
            email_domain: email_domain.to_ascii_lowercase(),
            avatar_url: "/static/images/unknown-user-avatar.png".to_owned(),
        })
    }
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
            use_native_mail: false,
            disposable_domains: None,
            generated_avatars: None,
            welcome_delivery: false,
            slots: Arc::new(Semaphore::new(2)),
        })
    }

    pub(super) fn uses_native_mail(&self) -> bool {
        self.use_native_mail
    }

    pub fn with_native_mail(mut self, enabled: bool) -> Self {
        self.use_native_mail = enabled;
        self
    }

    pub fn with_native_disposable_domains(mut self, path: Option<&Path>) -> io::Result<Self> {
        self.disposable_domains = path.map(DisposableDomains::load).transpose()?;
        Ok(self)
    }

    pub(super) fn with_generated_avatars(mut self, avatars: Option<Arc<GeneratedAvatars>>) -> Self {
        if self.use_native_mail {
            self.generated_avatars = avatars;
        }
        self
    }

    pub fn with_welcome_delivery(mut self, welcome_delivery: bool) -> Self {
        self.welcome_delivery = welcome_delivery;
        self
    }

    pub(super) fn supports_welcome_delivery(&self) -> bool {
        self.use_native_mail && self.welcome_delivery
    }

    pub(super) fn supports_generated_avatars(&self) -> bool {
        self.generated_avatars.is_some()
    }

    pub(super) fn checks_disposable_domains(&self) -> bool {
        self.disposable_domains.is_some()
    }

    pub(super) async fn check_realm_email(
        &self,
        tx: &Transaction<'_>,
        realm: i32,
        email: &str,
    ) -> Result<Option<(bool, bool)>, Error> {
        let Some(row) = tx
            .query_opt(
                "SELECT emails_restricted_to_domains, disallow_disposable_email_addresses
             FROM zulip.zerver_realm WHERE id=$1 AND NOT deactivated",
                &[&realm],
            )
            .await?
        else {
            return Ok(None);
        };
        let restrictions = (row.try_get(0)?, row.try_get(1)?);
        let result = check_domain(
            tx,
            realm,
            email,
            restrictions,
            self.disposable_domains.as_ref(),
        )
        .await?;
        Ok(matches!(result, DomainCheck::Allowed).then_some(restrictions))
    }

    fn enabled(&self) -> bool {
        !self.settings.billing_enabled
            && !self.settings.ldap_enabled
            && !self.settings.development_log_emails
            && self.settings.standard_password_hasher
    }

    fn avatars(&self) -> DefaultAvatarPolicy<'_> {
        DefaultAvatarPolicy {
            gravatar_enabled: self.settings.gravatar_enabled,
            gravatar_realm_overrides: &self.settings.gravatar_realm_overrides,
            default_avatar_uri: Some(&self.settings.default_avatar_uri),
        }
    }

    pub fn public_signup_enabled(&self) -> bool {
        self.enabled() && self.use_native_mail && !self.settings.corporate_enabled
    }

    pub(super) fn signup_input(
        &self,
        form: &super::form::Form,
        verified_email: &str,
    ) -> Option<Identity> {
        if !self.public_signup_enabled() {
            return None;
        }
        Identity::from_email(
            form,
            verified_email,
            self.settings.minimum_length,
            self.settings.maximum_length,
        )
    }

    pub(super) fn input(&self, form: &super::form::Form) -> Option<Identity> {
        if !self.enabled() {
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
    transaction: Transaction<'a>,
    realm: i32,
    actor: Option<i32>,
    email: String,
    full_name: String,
    password: Option<(String, OwnedSemaphorePermit)>,
    realm_name: String,
    origin: String,
    group_ids: Vec<i64>,
    role: AccountRole,
    restricted_profile: Option<RestrictedProfile>,
    restrict_guests: bool,
    email_visibility: i16,
    default_channels: Option<DefaultChannels>,
    signup_referrer: Option<i32>,
    guest_peer_profiles: Vec<Value>,
    history: OnboardingHistory,
    workplace_is_members: bool,
    welcome_bot: i32,
    internal_client: i32,
    identicon_realm_uuid: Option<String>,
    send_welcome_emails: bool,
}

pub(super) struct AccountOptions<'a> {
    pub role: AccountRole,
    pub restricted_profile: Option<&'a RestrictedProfile>,
    pub skip_default_channels: bool,
    pub signup_id: Option<i64>,
    pub signup_referrer: Option<i32>,
}

pub(super) async fn prepare<'a>(
    transaction: Transaction<'a>,
    (actor, realm): (i32, i32),
    identity: &Identity,
    config: &ScheduledWriteConfig,
    policy: &Policy,
) -> Result<Option<Prepared<'a>>, Error> {
    let write = RealmWrite::lock(transaction, actor, realm).await?;
    if !write.is_administrator() {
        return Ok(None);
    }
    let restrictions = if policy.use_native_mail {
        let Some(restrictions) = policy
            .check_realm_email(&write.transaction, realm, &identity.email)
            .await?
        else {
            return Ok(None);
        };
        restrictions
    } else {
        (false, false)
    };
    let prepared = prepare_locked(
        write.transaction,
        (Some(actor), realm),
        (&identity.email, &identity.full_name),
        restrictions,
        AccountOptions {
            role: AccountRole::Member,
            restricted_profile: None,
            skip_default_channels: false,
            signup_id: None,
            signup_referrer: None,
        },
        config,
        policy,
    )
    .await?;
    if let Some(prepared) = prepared {
        Ok(prepared.with_password(policy, identity).await)
    } else {
        Ok(None)
    }
}

pub(super) async fn prepare_signup<'a>(
    transaction: Transaction<'a>,
    realm: i32,
    account: AccountOptions<'_>,
    identity: &Identity,
    config: &ScheduledWriteConfig,
    policy: &Policy,
) -> Result<Option<Prepared<'a>>, Error> {
    let Some(restrictions) = policy
        .check_realm_email(&transaction, realm, &identity.email)
        .await?
    else {
        return Ok(None);
    };
    let prepared = prepare_locked(
        transaction,
        (None, realm),
        (&identity.email, &identity.full_name),
        restrictions,
        account,
        config,
        policy,
    )
    .await?;
    if let Some(prepared) = prepared {
        Ok(prepared.with_password(policy, identity).await)
    } else {
        Ok(None)
    }
}

pub(super) async fn prepare_scim<'a>(
    transaction: Transaction<'a>,
    realm: i32,
    identity: (&str, &str),
    checked_email_restrictions: (bool, bool),
    account: AccountOptions<'_>,
    config: &ScheduledWriteConfig,
    policy: &Policy,
) -> Result<Option<Prepared<'a>>, Error> {
    prepare_locked(
        transaction,
        (None, realm),
        identity,
        checked_email_restrictions,
        account,
        config,
        policy,
    )
    .await
}

async fn prepare_locked<'a>(
    transaction: Transaction<'a>,
    (actor, realm): (Option<i32>, i32),
    (email, full_name): (&str, &str),
    (checked_domain_restriction, checked_disposable_restriction): (bool, bool),
    AccountOptions {
        role,
        restricted_profile,
        skip_default_channels,
        signup_id,
        signup_referrer,
    }: AccountOptions<'_>,
    config: &ScheduledWriteConfig,
    policy: &Policy,
) -> Result<Option<Prepared<'a>>, Error> {
    let (Some(origin), Some(bot_emails)) = (
        config.realm_urls.get(&realm),
        config.cross_realm_bot_emails.as_deref(),
    ) else {
        return Ok(None);
    };
    if !policy.enabled() || !is_cross_realm_bot(&policy.settings.welcome_bot_email, bot_emails) {
        return Ok(None);
    }
    let native_profile = if policy.use_native_mail {
        RestrictedProfile::for_native_realm(origin)
    } else {
        None
    };
    let restricted_profile = restricted_profile.or(native_profile.as_ref());
    let Some(row) = transaction.query_opt(
        "SELECT r.name, primary_group.usergroup_ptr_id, full_members.usergroup_ptr_id,
             workplace.name, bot.id, internal.id, user_access.name, defaults.email_address_visibility,
             EXISTS (SELECT 1 FROM zulip.zerver_defaultstream d WHERE d.realm_id=r.id),
             EXISTS (SELECT 1 FROM zulip.zerver_onboardingusermessage o WHERE o.realm_id=r.id),
             CASE WHEN r.default_avatar_source='J' THEN r.uuid::text END, r.send_welcome_emails
         FROM zulip.zerver_realm r
         JOIN zulip.zerver_realmuserdefault defaults ON defaults.realm_id=r.id
         JOIN zulip.zerver_namedusergroup primary_group ON primary_group.realm_id=r.id
            AND primary_group.name=$7 AND primary_group.is_system_group
         JOIN zulip.zerver_namedusergroup full_members ON full_members.realm_id=r.id
            AND full_members.name='role:fullmembers' AND full_members.is_system_group
         JOIN zulip.zerver_namedusergroup workplace ON workplace.usergroup_ptr_id=r.workplace_users_group_id
            AND workplace.realm_id=r.id AND workplace.is_system_group
            AND workplace.name IN ('role:members','role:everyone')
         JOIN zulip.zerver_namedusergroup user_access ON user_access.usergroup_ptr_id=r.can_access_all_users_group_id
            AND user_access.realm_id=r.id AND user_access.is_system_group
            AND (user_access.name='role:everyone' OR ($8 AND user_access.name='role:members'))
         JOIN zulip.zerver_userprofile bot ON upper(bot.email::text)=upper($4::text)
            AND bot.is_bot AND bot.is_active
         JOIN zulip.zerver_client internal ON internal.name='Internal'
         WHERE r.id=$2 AND r.default_language='en'
           AND (r.default_avatar_source='G' OR ($10 AND r.default_avatar_source='J'))
           AND ($1::integer IS NULL OR EXISTS (SELECT 1 FROM zulip.zerver_userprofile admin
                WHERE admin.id=$1 AND admin.realm_id=r.id AND admin.can_create_users AND NOT admin.is_bot))
           AND r.waiting_period_threshold=0 AND r.emails_restricted_to_domains=$5
           AND r.disallow_disposable_email_addresses=$6 AND NOT r.require_unique_names
           AND r.signup_announcements_stream_id IS NULL AND (NOT r.send_welcome_emails OR $11)
           AND r.welcome_message_custom_text='' AND r.demo_organization_scheduled_deletion_date IS NULL
           AND r.org_type NOT IN (30,35)
           AND (defaults.email_address_visibility=1 OR ($8 AND defaults.email_address_visibility IN (2,3,4,5)))
           AND NOT EXISTS (SELECT 1 FROM zulip.zerver_userprofile u WHERE u.realm_id=$2 AND
              upper(u.delivery_email::text)=upper($3::text))
           AND NOT EXISTS (SELECT 1 FROM zulip.zerver_preregistrationuser i
                WHERE upper(i.email::text)=upper($3::text) AND $9::bigint IS NULL)
           AND NOT EXISTS (SELECT 1 FROM zulip.zerver_scheduledemail e
                WHERE e.type=3 AND upper(e.address::text)=upper($3::text))",
        &[&actor, &realm, &email, &policy.settings.welcome_bot_email,
          &checked_domain_restriction, &checked_disposable_restriction, &role.primary_group(),
          &restricted_profile.is_some(), &signup_id, &policy.supports_generated_avatars(),
          &policy.supports_welcome_delivery()],
    ).await? else {
        return Ok(None);
    };
    let mut group_ids = vec![row.try_get(1)?];
    if role == AccountRole::Member {
        group_ids.push(row.try_get(2)?);
    }
    let restrict_guests = row.try_get::<_, &str>(6)? == "role:members";
    let email_visibility = row.try_get(7)?;
    let history = if row.try_get(9)? {
        if actor.is_some() && !policy.use_native_mail {
            return Ok(None);
        }
        let Some(history) = OnboardingHistory::load(&transaction, realm).await? else {
            return Ok(None);
        };
        history
    } else {
        OnboardingHistory::default()
    };
    let default_channels = if let Some(signup) = signup_id {
        let Some(channels) = DefaultChannels::load_for_signup(
            &transaction,
            realm,
            role,
            signup,
            !skip_default_channels,
        )
        .await?
        else {
            return Ok(None);
        };
        (!channels.is_empty()).then_some(channels)
    } else if !skip_default_channels && row.try_get(8)? {
        if actor.is_some() && !policy.use_native_mail {
            return Ok(None);
        }
        let Some(channels) = DefaultChannels::load(&transaction, realm, role).await? else {
            return Ok(None);
        };
        Some(channels)
    } else {
        None
    };
    let guest_peer_profiles = match &default_channels {
        Some(channels) if restrict_guests && role == AccountRole::Guest => {
            let Some(profiles) = prepare_guest_peers(
                &transaction,
                realm,
                &channels.recipient_ids(),
                &policy.avatars(),
                bot_emails,
                (policy.use_native_mail, policy.generated_avatars.as_deref()),
            )
            .await?
            else {
                return Ok(None);
            };
            profiles
        }
        _ => Vec::new(),
    };
    Ok(Some(Prepared {
        transaction,
        realm,
        actor,
        email: email.to_owned(),
        full_name: full_name.to_owned(),
        password: None,
        realm_name: row.try_get(0)?,
        origin: origin.clone(),
        group_ids,
        role,
        restricted_profile: restricted_profile
            .filter(|_| restrict_guests || email_visibility != 1)
            .cloned(),
        restrict_guests,
        email_visibility,
        default_channels,
        signup_referrer,
        guest_peer_profiles,
        history,
        workplace_is_members: row.try_get::<_, &str>(3)? == "role:members",
        welcome_bot: row.try_get(4)?,
        internal_client: row.try_get(5)?,
        identicon_realm_uuid: row.try_get(10)?,
        send_welcome_emails: row.try_get(11)?,
    }))
}

impl Prepared<'_> {
    pub(super) async fn audit_count(&self) -> Result<Value, Error> {
        let users = self.transaction.query(
            "SELECT is_bot,role,count(*) FROM zulip.zerver_userprofile WHERE realm_id=$1 AND is_active
             GROUP BY is_bot,role",
            &[&self.realm],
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

    fn native_email(&self) -> TextEmail {
        let mut body = format!(
            "Welcome to Zulip!\n\nYou've joined {}.\n\nOrganization URL: {}\nYour account email: {}\n\nGetting started: {}/help/getting-started-with-zulip\n",
            self.realm_name, self.origin, self.email, self.origin,
        );
        if self.role.is_admin() {
            use std::fmt::Write as _;
            writeln!(
                body,
                "Moving your organization to Zulip: {}/help/moving-to-zulip",
                self.origin
            )
            .expect("writing to String succeeds");
        }
        TextEmail {
            recipient: self.email.clone(),
            subject: format!("{} on Zulip: Your new account details", self.realm_name),
            body,
        }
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
            "user_name":self.full_name,
                "corporate_enabled":settings.corporate_enabled,
                "realm_creation":false,
            "email":self.email,
                "is_realm_admin":self.role.is_admin(),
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
    pub notifications: Vec<(Vec<i32>, Vec<Value>)>,
    email_queue: &'static str,
    email: Value,
    pub cache: UserCache,
    pub cache_manifest: PathBuf,
}

impl CreatedEffects {
    pub(super) async fn queues<'a>(
        &self,
        activity: &'a ActivityPublisher,
        realm: i32,
    ) -> Option<Vec<BTreeMap<&'a str, Vec<i32>>>> {
        let mut queues = Vec::with_capacity(self.notifications.len());
        for (recipients, _) in &self.notifications {
            queues.push(activity.notification_queues(realm, recipients).await?);
        }
        Some(queues)
    }

    pub(super) async fn publish(
        self,
        activity: &ActivityPublisher,
        queues: Vec<BTreeMap<&str, Vec<i32>>>,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        self.cache.invalidate(&self.cache_manifest).await?;
        for ((_, events), queues) in self.notifications.into_iter().zip(queues) {
            for event in events {
                activity.notify_queues(queues.clone(), event).await?;
            }
        }
        if self.email_queue == native_mail_job::QUEUE {
            activity
                .publish_durable(self.email_queue, self.email)
                .await?;
        } else {
            activity.publish(QUEUE, self.email).await?;
        }
        Ok(())
    }
}

pub(super) struct CreatedAccount {
    pub id: i32,
    pub profile: Row,
}

pub(super) struct PreparedCreation<'a> {
    account: CreatedAccount,
    input: message_send::Input,
    direct: message_send::PreparedDirect<'a>,
    client: i32,
    public_profiles: bool,
}

pub(super) struct StagedCreation<'a> {
    pub account: CreatedAccount,
    pub transaction: Transaction<'a>,
    pub notices: message_send::AccountNotices,
    pub public_profiles: bool,
}

impl<'a> PreparedCreation<'a> {
    pub(super) async fn stage(
        self,
        config: &ScheduledWriteConfig,
    ) -> Result<StagedCreation<'a>, Box<dyn std::error::Error + Send + Sync>> {
        let cache = config
            .send_cache
            .as_ref()
            .expect("account creation requires message cache");
        let (transaction, notices) = self
            .direct
            .stage_account(&self.input, self.client, cache)
            .await?;
        Ok(StagedCreation {
            account: self.account,
            transaction,
            notices,
            public_profiles: self.public_profiles,
        })
    }
}

impl<'a> Prepared<'a> {
    async fn with_password(mut self, policy: &Policy, identity: &Identity) -> Option<Self> {
        let Some(password) = &identity.password else {
            return Some(self);
        };
        let slot = policy.slots.clone().try_acquire_owned().ok()?;
        let candidate = password.clone();
        let guesses = policy.settings.minimum_guesses;
        if !tokio::task::spawn_blocking(move || {
            zxcvbn::zxcvbn(&candidate, &[]).guesses() >= guesses
        })
        .await
        .ok()?
        {
            return None;
        }
        self.password = Some((password.clone(), slot));
        Some(self)
    }

    pub(super) async fn create(
        self,
        policy: &Policy,
        config: &ScheduledWriteConfig,
        activity: &ActivityPublisher,
    ) -> Result<CreatedAccount, Box<dyn std::error::Error + Send + Sync>> {
        let prepared = self.prepare_creation(policy, config).await?;
        prepared
            .direct
            .send(
                &prepared.input,
                (prepared.client, "Internal"),
                config
                    .send_cache
                    .as_ref()
                    .expect("account creation requires message cache"),
                activity,
            )
            .await?;
        Ok(prepared.account)
    }

    pub(super) async fn prepare_creation(
        mut self,
        policy: &Policy,
        config: &ScheduledWriteConfig,
    ) -> Result<PreparedCreation<'a>, Box<dyn std::error::Error + Send + Sync>> {
        let password_hash = if let Some((password, slot)) = self.password.take() {
            tokio::task::spawn_blocking(move || {
                let _slot = slot;
                user_create_profile::hash_password(&password)
            })
            .await?
            .ok_or("could not hash new account password")?
        } else {
            user_create_profile::unusable_password()
        };
        let api_key = Alphanumeric.sample_string(&mut rand::rng(), 32);
        let tx = &self.transaction;
        let realm = self.realm;
        let fake_email_domain = self
            .restricted_profile
            .as_ref()
            .filter(|_| self.email_visibility != 1)
            .map(|profile| profile.email_domain.as_str());
        let avatar_source = if self.identicon_realm_uuid.is_some() {
            "J"
        } else {
            "G"
        };
        let profile = user_create_profile::insert(
            tx,
            NewProfile {
                realm,
                email: &self.email,
                email_visibility: self.email_visibility,
                fake_email_domain,
                full_name: &self.full_name,
                password_hash: &password_hash,
                api_key: &api_key,
                avatar_source,
                role: self.role,
                bot: None,
            },
        )
        .await?;
        let target: i32 = profile.try_get("id")?;
        let display_email: &str = profile.try_get("email")?;
        let actor = self.actor.unwrap_or(target);
        if self.send_welcome_emails {
            native_welcome_email::enqueue(
                tx,
                target,
                realm,
                &self.realm_name,
                &self.origin,
                self.role.is_admin(),
            )
            .await?;
        }
        let date_joined: std::time::SystemTime = profile.try_get("date_joined")?;
        let formatted_joined: &str = profile.try_get("date_joined_api")?;
        user_create_profile::insert_memberships(tx, target, &self.group_ids).await?;
        let counts = self.audit_count().await?;
        user_create_profile::insert_audit(
            tx,
            (realm, actor, target),
            date_joined,
            &counts,
            &self.group_ids,
        )
        .await?;
        tx.execute(
            "INSERT INTO zulip.zerver_onboardingstep (user_id,onboarding_step,timestamp)
             VALUES ($1,'visibility_policy_banner',$2)",
            &[&target, &date_joined],
        )
        .await?;
        let settings = &policy.settings;
        let avatar = if let Some(uuid) = &self.identicon_realm_uuid {
            policy
                .generated_avatars
                .as_ref()
                .expect("generated avatar storage was checked under the realm lock")
                .save(target, realm, uuid, 1)
                .await?
        } else if policy.use_native_mail && self.email_visibility != 1 {
            version_default_url(&policy.settings.default_avatar_uri, 1)
                .ok_or("invalid default avatar URL")?
        } else {
            policy
                .avatars()
                .resolve(realm, 1, &self.email, str::to_lowercase, |_| None)
                .ok_or("invalid default avatar URL")?
        };
        let data = user_create_profile::person_add_event(
            target,
            (display_email, &self.email),
            &self.full_name,
            (avatar_source, &avatar),
            formatted_joined,
            self.role,
            None,
        );
        let subscribed_guest_profile = (self.restrict_guests && self.default_channels.is_some())
            .then(|| {
                let mut event = data.clone();
                if !may_show_delivery_email(false, AccountRole::Guest.id(), self.email_visibility) {
                    event["person"]["delivery_email"] = Value::Null;
                }
                event
            });
        let group_events = self.group_ids.iter().map(|group_id| {
            json!({
                "group_id":group_id, "user_ids":[target], "type":"user_group", "op":"add_members",
            })
        });
        let mut notifications = if let Some(restricted) = &self.restricted_profile {
            let mut visible = Vec::new();
            let mut no_delivery_email = Vec::new();
            let mut hidden = Vec::new();
            let mut all = Vec::new();
            for row in tx
                .query(
                    "SELECT id, role FROM zulip.zerver_userprofile
                 WHERE realm_id=$1 AND is_active ORDER BY id",
                    &[&realm],
                )
                .await?
            {
                let id = row.try_get(0)?;
                let role = row.try_get(1)?;
                if self.restrict_guests && role == AccountRole::Guest.id() {
                    hidden.push(id);
                } else if may_show_delivery_email(id == target, role, self.email_visibility) {
                    visible.push(id);
                } else {
                    no_delivery_email.push(id);
                }
                all.push(id);
            }
            let mut notifications = Vec::new();
            let redacted = (!no_delivery_email.is_empty()).then(|| {
                let mut event = data.clone();
                event["person"]["delivery_email"] = Value::Null;
                event
            });
            if !visible.is_empty() {
                notifications.push((visible, vec![data]));
            }
            if let Some(event) = redacted {
                notifications.push((no_delivery_email, vec![event]));
            }
            if !hidden.is_empty() {
                let email = format!("user{target}@{}", restricted.email_domain);
                let event = user_create_profile::inaccessible_person_event(
                    target,
                    &email,
                    &restricted.avatar_url,
                );
                notifications.push((hidden, vec![event]));
            }
            notifications.push((all, group_events.collect()));
            notifications
        } else {
            let events = std::iter::once(data).chain(group_events).collect();
            vec![(active_recipients(tx, realm).await?, events)]
        };
        if let Some(channels) = &self.default_channels {
            notifications.extend(
                channels
                    .subscribe(
                        tx,
                        realm,
                        target,
                        self.signup_referrer,
                        subscribed_guest_profile,
                        std::mem::take(&mut self.guest_peer_profiles),
                    )
                    .await?,
            );
        }
        let recipients = self
            .default_channels
            .as_ref()
            .map_or_else(Vec::new, DefaultChannels::history_recipient_ids);
        self.history.write(tx, realm, target, &recipients).await?;
        let cache = UserCache::from_keys(user_reactivate::profile_keys(
            target,
            realm,
            display_email,
            &self.email,
            &api_key,
        ));
        cache.invalidate(&settings.profile_cache_manifest).await?;
        let effects = CreatedEffects {
            target,
            notifications,
            email_queue: if policy.use_native_mail {
                native_mail_job::QUEUE
            } else {
                QUEUE
            },
            email: if policy.use_native_mail {
                serde_json::to_value(self.native_email()).expect("native mail job is serializable")
            } else {
                self.email(policy, target)
            },
            cache,
            cache_manifest: settings.profile_cache_manifest.clone(),
        };
        let url = &settings.navigation_video_url;
        let (tracked_text, tracked_html) = if self.history.has_tracked_messages() {
            (
                "  I've kicked off some conversations to help you get started. You can find them in your [Inbox](/#inbox).\n",
                "  I've kicked off some conversations to help you get started. You can find them in your <a href=\"/#inbox\">Inbox</a>.",
            )
        } else {
            (" ", " ")
        };
        let (setup_text, setup_html) = if self.role.is_admin() {
            (
                "  We also have a guide for [moving your organization to Zulip](/help/moving-to-zulip).\n",
                "  We also have a guide for <a href=\"/help/moving-to-zulip\">moving your organization to Zulip</a>.",
            )
        } else {
            (" ", " ")
        };
        let content = format!(
            "Hello, and welcome to Zulip!👋{tracked_text}\n\n\nTo learn more, check out our [getting started guide](/help/getting-started-with-zulip)!{setup_text}\n\n\nYou can always come back to the [Welcome to Zulip video]({url}) for a quick app overview."
        );
        let href = scheduled_body::attribute("href", url);
        let html = format!(
            "<p>Hello, and welcome to Zulip!<span aria-label=\"wave\" class=\"emoji emoji-1f44b\" role=\"img\" title=\"wave\">:wave:</span>{tracked_html}</p>\n\
             <p>To learn more, check out our <a href=\"/help/getting-started-with-zulip\">getting started guide</a>!{setup_html}</p>\n\
             <p>You can always come back to the <a {href}>Welcome to Zulip video</a> for a quick app overview.</p>"
        );
        let mut body = Body::without_uploads(content.clone(), html);
        if (!policy.use_native_mail || config.video_preview_proxy.is_some())
            && !scheduled_previews::prepare(tx, realm, &mut body, config)
                .await?
                .is_some_and(|thumbnails| thumbnails.is_empty())
        {
            return Err("unsupported new-account video preview".into());
        }
        let input = message_send::Input::internal_direct(content, target);
        let direct = input
            .prepare_direct(
                self.transaction,
                config,
                self.welcome_bot,
                realm,
                &[target],
                DirectMode::Onboarding(body, Box::new(effects)),
            )
            .await?
            .ok_or("could not prepare welcome direct message")?;
        Ok(PreparedCreation {
            account: CreatedAccount {
                id: target,
                profile,
            },
            input,
            direct,
            client: self.internal_client,
            public_profiles: !self.restrict_guests,
        })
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
