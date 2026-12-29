use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

use rand::distr::{Alphanumeric, SampleString};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio_postgres::{Error, Row, Transaction};

use super::{
    activity::ActivityPublisher,
    form::Form,
    generated_avatar::GeneratedAvatars,
    native_outgoing_webhooks::giphy::Provider as GiphyProvider,
    own_profile_presentation::DefaultAvatarPolicy,
    realm_write::RealmWrite,
    user_create_profile::{self, BotProfile, NewProfile},
    user_reactivate,
    user_settings_write::UserCache,
};

pub(super) const FIELDS: &[&str] = &[
    "bot_type",
    "client",
    "config_data",
    "default_all_public_streams",
    "default_events_register_stream",
    "default_sending_stream",
    "full_name",
    "interface_type",
    "payload_url",
    "service_name",
    "short_name",
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    bot_domains: BTreeMap<i32, String>,
    default_avatar_uri: String,
    system_bot_emails: Vec<String>,
    gravatar_enabled: bool,
    gravatar_realm_overrides: BTreeMap<i32, bool>,
    default_properties: Map<String, Value>,
    profile_cache_manifest: PathBuf,
    billing_enabled: bool,
    #[serde(skip)]
    generated_avatars: Option<Arc<GeneratedAvatars>>,
    #[serde(skip)]
    embedded_bots: bool,
    #[serde(skip)]
    giphy: Option<GiphyProvider>,
}

impl Policy {
    pub fn from_file(path: &Path) -> io::Result<Self> {
        let settings: Self = serde_json::from_slice(&std::fs::read(path)?)?;
        if settings.bot_domains.is_empty()
            || settings.default_properties.is_empty()
            || settings.bot_domains.values().any(|domain| {
                *domain != domain.to_ascii_lowercase()
                    || !super::password_api_key::standard_email(&format!("bot@{domain}"))
            })
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid bot creation policy",
            ));
        }
        Ok(settings)
    }

    pub fn with_giphy_provider(
        mut self,
        origin: &str,
        ca_bundle: String,
    ) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        self.giphy = Some(GiphyProvider::new(origin, ca_bundle)?);
        Ok(self)
    }

    pub(super) fn with_generated_avatars(mut self, avatars: Option<Arc<GeneratedAvatars>>) -> Self {
        self.generated_avatars = avatars;
        self
    }

    pub(super) fn with_embedded_bots(mut self, enabled: bool) -> Self {
        self.embedded_bots = enabled;
        self
    }

    pub(super) fn supports_embedded_bots(&self) -> bool {
        self.embedded_bots && !self.billing_enabled
    }

    pub(super) fn input(&self, form: &Form) -> Option<Input> {
        if self.billing_enabled
            || form.value("method").is_some()
            || form
                .value("interface_type")
                .map(serde_json::from_str::<i16>)
                .transpose()
                .ok()?
                .unwrap_or(1)
                != 1
            || [
                "default_events_register_stream",
                "default_sending_stream",
                "payload_url",
            ]
            .iter()
            .any(|field| form.value(field).is_some())
        {
            return None;
        }
        let full_name = form.value("full_name")?;
        let short_name = form.value("short_name")?;
        if !user_create_profile::standard_full_name(full_name)
            || !(1..=59).contains(&short_name.len())
            || !short_name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        {
            return None;
        }
        let service_name = form.value("service_name");
        let config_data = form.value("config_data");
        let kind = form
            .value("bot_type")
            .map(serde_json::from_str::<i16>)
            .transpose()
            .ok()?
            .unwrap_or(1);
        let embedded = match kind {
            1 if service_name.is_none() && config_data.is_none() => None,
            4 if self.supports_embedded_bots() => Some(EmbeddedService::from_form(
                service_name
                    .filter(|name| !name.is_empty())
                    .unwrap_or(short_name),
                config_data,
            )?),
            _ => return None,
        };
        Some(Input {
            kind,
            embedded,
            full_name: full_name.to_owned(),
            short_name: short_name.to_owned(),
            subscribe_to_all_public: form
                .json_bool("default_all_public_streams")
                .ok()?
                .unwrap_or(false),
        })
    }
}

#[derive(Clone)]
pub(super) struct Input {
    kind: i16,
    embedded: Option<EmbeddedService>,
    full_name: String,
    short_name: String,
    subscribe_to_all_public: bool,
}

#[derive(Clone)]
enum EmbeddedService {
    HelloWorld,
    Followup(String),
    Giphy(String),
    VirtualFs,
}

impl EmbeddedService {
    fn from_form(service: &str, config: Option<&str>) -> Option<Self> {
        let mut config = config
            .map(serde_json::from_str::<BTreeMap<String, String>>)
            .transpose()
            .ok()?
            .unwrap_or_default();
        match service {
            "helloworld" if config.is_empty() => Some(Self::HelloWorld),
            "virtual_fs" if config.is_empty() => Some(Self::VirtualFs),
            "giphy" => {
                let key = config.remove("key")?;
                (config.is_empty() && !key.is_empty()).then_some(Self::Giphy(key))
            }
            "followup" => {
                let stream = config.remove("stream").unwrap_or_else(|| "followup".into());
                (config.is_empty()
                    && !stream.trim().is_empty()
                    && stream.len() <= 240
                    && !stream.chars().any(char::is_control))
                .then_some(Self::Followup(stream))
            }
            _ => None,
        }
    }

    fn name(&self) -> &'static str {
        match self {
            Self::HelloWorld => "helloworld",
            Self::VirtualFs => "virtual_fs",
            Self::Followup(_) => "followup",
            Self::Giphy(_) => "giphy",
        }
    }

    fn setting(&self) -> Option<(&'static str, &str)> {
        match self {
            Self::HelloWorld | Self::VirtualFs => None,
            Self::Followup(stream) => Some(("stream", stream)),
            Self::Giphy(key) => Some(("key", key)),
        }
    }

    fn configuration(&self) -> Value {
        if let Some((key, value)) = self.setting() {
            json!([{"service_name":self.name(), "config_data":{(key):value}}])
        } else {
            json!([])
        }
    }
}

pub(super) struct Prepared<'a> {
    write: RealmWrite<'a>,
    settings: Row,
    email: String,
    input: Input,
}

pub(super) enum Preparation<'a> {
    Ready(Box<Prepared<'a>>),
    Reject(&'static str),
    Delegate,
}

pub(super) async fn prepare<'a>(
    transaction: Transaction<'a>,
    (actor, realm): (i32, i32),
    input: &Input,
    policy: &Policy,
) -> Result<Preparation<'a>, Error> {
    let Some(domain) = policy.bot_domains.get(&realm) else {
        return Ok(Preparation::Delegate);
    };
    let email = format!("{}-bot@{domain}", input.short_name);
    if email.len() > 254
        || policy
            .system_bot_emails
            .iter()
            .any(|name| email.eq_ignore_ascii_case(name))
    {
        return Ok(Preparation::Delegate);
    }
    let write = RealmWrite::lock(transaction, actor, realm).await?;
    if !write.has_actor() {
        return Ok(Preparation::Delegate);
    }
    let Some(settings) = write.transaction.query_opt(
        "WITH RECURSIVE memberships(id) AS (
             SELECT user_group_id FROM zulip.zerver_usergroupmembership WHERE user_profile_id=$1
             UNION
             SELECT m.supergroup_id FROM zulip.zerver_groupgroupmembership m
             JOIN memberships g ON g.id=m.subgroup_id
         )
         SELECT member_group.usergroup_ptr_id AS member_group,
              full_member_group.usergroup_ptr_id AS full_member_group,
              r.workplace_users_group_id, workplace.name AS workplace_role,
              CASE WHEN r.default_avatar_source='J' THEN r.uuid::text END AS identicon_realm_uuid,
              u.is_bot, u.role=600 AS is_guest,
              EXISTS(SELECT 1 FROM memberships WHERE id=r.can_create_bots_group_id) AS can_create,
              EXISTS(SELECT 1 FROM zulip.zerver_userprofile x WHERE x.realm_id=r.id
                  AND upper(x.delivery_email::text)=upper($3::text)) AS email_used,
              EXISTS(SELECT 1 FROM zulip.zerver_userprofile x WHERE x.realm_id=r.id
                  AND x.is_active AND x.full_name=$4) AS name_used
         FROM zulip.zerver_realm r
         JOIN zulip.zerver_userprofile u ON u.id=$1 AND u.realm_id=r.id AND u.is_active
         JOIN zulip.zerver_realmuserdefault d ON d.realm_id=r.id
         JOIN zulip.zerver_namedusergroup member_group ON member_group.realm_id=r.id
              AND member_group.name='role:members' AND member_group.is_system_group
         JOIN zulip.zerver_namedusergroup full_member_group ON full_member_group.realm_id=r.id
              AND full_member_group.name='role:fullmembers' AND full_member_group.is_system_group
         LEFT JOIN zulip.zerver_namedusergroup workplace ON workplace.usergroup_ptr_id=r.workplace_users_group_id
              AND workplace.realm_id=r.id AND workplace.is_system_group
         WHERE r.id=$2 AND r.default_language='en'
              AND (r.default_avatar_source='G' OR ($5 AND r.default_avatar_source='J'))
              AND NOT r.require_unique_names AND r.waiting_period_threshold=0
              AND r.demo_organization_scheduled_deletion_date IS NULL",
        &[&actor, &realm, &email, &input.full_name, &policy.generated_avatars.is_some()],
    ).await? else {
        return Ok(Preparation::Delegate);
    };
    for (column, message) in [
        ("is_guest", "Not allowed for guest users"),
        ("is_bot", "This endpoint does not accept bot requests."),
        ("email_used", "Email is already in use."),
        ("name_used", "Name is already in use."),
    ] {
        if settings.try_get::<_, bool>(column)? {
            return Ok(Preparation::Reject(message));
        }
    }
    if !settings.try_get::<_, bool>("can_create")? {
        return Ok(Preparation::Reject("Insufficient permission"));
    }
    if let Some(EmbeddedService::Giphy(key)) = &input.embedded {
        let Some(giphy) = &policy.giphy else {
            return Ok(Preparation::Delegate);
        };
        if !giphy.accepts_key(key.clone()).await {
            return Ok(Preparation::Reject("Invalid configuration data!"));
        }
    }
    Ok(Preparation::Ready(Box::new(Prepared {
        write,
        settings,
        email,
        input: input.clone(),
    })))
}

impl Prepared<'_> {
    pub(super) async fn create(
        self,
        policy: &Policy,
        activity: &ActivityPublisher,
    ) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
        let realm = self.write.realm;
        let owner = self.write.actor;
        let tx = &self.write.transaction;
        let api_key = Alphanumeric.sample_string(&mut rand::rng(), 32);
        let password = user_create_profile::unusable_password();
        let identicon_uuid: Option<&str> = self.settings.try_get("identicon_realm_uuid")?;
        let avatar_source = if identicon_uuid.is_some() { "J" } else { "G" };
        let profile = user_create_profile::insert(
            tx,
            NewProfile {
                realm,
                email: &self.email,
                email_visibility: 1,
                fake_email_domain: None,
                full_name: &self.input.full_name,
                password_hash: &password,
                api_key: &api_key,
                avatar_source,
                role: user_create_profile::AccountRole::Member,
                bot: Some(BotProfile {
                    model_defaults: &policy.default_properties,
                    owner,
                    kind: self.input.kind,
                    subscribe_to_all_public: self.input.subscribe_to_all_public,
                }),
            },
        )
        .await?;
        let target: i32 = profile.try_get("id")?;
        if let Some(service) = &self.input.embedded {
            let token = Alphanumeric.sample_string(&mut rand::rng(), 32);
            tx.execute(
                "INSERT INTO zulip.zerver_service (name, base_url, token, interface, user_profile_id)
                 VALUES ($1, '', $2, 1, $3)",
                &[&service.name(), &token, &target],
            )
            .await?;
            if let Some((key, value)) = service.setting() {
                tx.execute(
                    "INSERT INTO zulip.zerver_botconfigdata (bot_profile_id, key, value)
                     VALUES ($1, $2, $3)",
                    &[&target, &key, &value],
                )
                .await?;
            }
        }
        let registered = profile.try_get("date_joined")?;
        let groups = [
            self.settings.try_get("member_group")?,
            self.settings.try_get("full_member_group")?,
        ];
        user_create_profile::insert_memberships(tx, target, &groups).await?;
        let counts = user_reactivate::role_count(&self.write, &self.settings).await?;
        user_create_profile::insert_audit(tx, (realm, owner, target), registered, &counts, &groups)
            .await?;

        let avatar = if let Some(uuid) = identicon_uuid {
            policy
                .generated_avatars
                .as_ref()
                .expect("generated avatar storage was checked under the realm lock")
                .save(target, realm, uuid, 1)
                .await?
        } else {
            DefaultAvatarPolicy {
                gravatar_enabled: policy.gravatar_enabled,
                gravatar_realm_overrides: &policy.gravatar_realm_overrides,
                default_avatar_uri: Some(&policy.default_avatar_uri),
            }
            .resolve(realm, 1, &self.email, str::to_lowercase, |_| None)
            .ok_or("invalid default avatar URL")?
        };
        let person = user_create_profile::person_add_event(
            target,
            (&self.email, &self.email),
            &self.input.full_name,
            (avatar_source, &avatar),
            profile.try_get("date_joined_api")?,
            user_create_profile::AccountRole::Member,
            Some((owner, self.input.kind)),
        );
        let recipients = self.write.recipients().await?;
        let admins = tx.query(
            "SELECT id FROM zulip.zerver_userprofile WHERE realm_id=$1 AND is_active AND NOT is_bot
             AND (id=$2 OR role IN (100,200)) ORDER BY id",
            &[&realm, &owner],
        ).await?.iter().map(|row| row.try_get::<_, i32>(0)).collect::<Result<Vec<_>, Error>>()?;
        let queues = activity
            .notification_queues(realm, &recipients)
            .await
            .ok_or("bot recipients unavailable")?;
        let admin_queues = activity
            .notification_queues(realm, &admins)
            .await
            .ok_or("bot owner recipients unavailable")?;
        let mut cache_keys =
            user_reactivate::profile_keys(target, realm, &self.email, &self.email, &api_key);
        cache_keys.push(format!("bot_dicts_in_realm:{realm}"));
        let cache = UserCache::from_keys(cache_keys);
        cache.invalidate(&policy.profile_cache_manifest).await?;
        self.write.transaction.commit().await?;
        cache.invalidate(&policy.profile_cache_manifest).await?;
        activity.notify_queues(queues.clone(), person).await?;
        for group_id in groups {
            activity.notify_queues(queues.clone(), json!({"type":"user_group", "op":"add_members", "group_id":group_id, "user_ids":[target]})).await?;
        }
        let bot = json!({
            "user_id":target,
            "default_sending_stream":null,
            "default_events_register_stream":null,
            "default_all_public_streams":self.input.subscribe_to_all_public,
        });
        let mut descriptor = bot.clone();
        descriptor["services"] = self
            .input
            .embedded
            .as_ref()
            .map_or_else(|| json!([]), EmbeddedService::configuration);
        activity
            .notify_queues(
                admin_queues,
                json!({"type":"realm_bot", "op":"add", "bot":descriptor}),
            )
            .await?;
        let mut response = bot;
        response["api_key"] = json!(api_key);
        response["avatar_url"] = json!(avatar);
        Ok(response)
    }
}
