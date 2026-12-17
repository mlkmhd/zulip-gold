use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio_postgres::{Error, Transaction};

use super::{
    api_key_write::CacheManifest,
    form::Form,
    own_profile::ProfileReadRehearsal,
    peer_profile_card::{AvatarInput, AvatarResult, resolve_runtime_avatar},
    realm_write::RealmWrite,
    user_settings_write::UserCache,
};

pub(super) const PATH: &str = "/api/v1/bots/{id}";
pub(super) const SESSION_PATH: &str = "/json/bots/{id}";
const FIELDS: &[&str] = &[
    "client",
    "default_sending_stream",
    "default_events_register_stream",
    "default_all_public_streams",
];

pub(super) struct Change {
    bot: i32,
    sending: Option<String>,
    registering: Option<String>,
    all_public: Option<bool>,
}

pub(super) struct Prepared<'a> {
    pub transaction: Transaction<'a>,
    pub cache: UserCache,
    pub events: Vec<(Vec<i32>, Value)>,
    pub response: Value,
}

struct Channel {
    id: i64,
    name: String,
    private: bool,
}

impl Change {
    pub fn from_form(bot: i32, form: &Form) -> Option<Self> {
        if !form.ignored_parameters(FIELDS).is_empty() {
            return None;
        }
        Some(Self {
            bot,
            sending: form.value(FIELDS[1]).map(str::to_owned),
            registering: form.value(FIELDS[2]).map(str::to_owned),
            all_public: form.json_bool("default_all_public_streams").ok()?,
        })
    }

    pub async fn prepare<'tx>(
        &self,
        transaction: Transaction<'tx>,
        actor: i32,
        realm: i32,
        manifest: &CacheManifest,
        avatars: &ProfileReadRehearsal,
    ) -> Result<Option<Prepared<'tx>>, Error> {
        let write = RealmWrite::lock(transaction, actor, realm).await?;
        if !write.has_actor() {
            return Ok(None);
        }
        let tx = &write.transaction;
        let id = self.bot;
        let Some(row) = tx.query_opt(
            "SELECT bot.email,bot.delivery_email,bot.api_key,bot.full_name,bot.avatar_source,bot.avatar_version,
                    bot.default_all_public_streams,bot.bot_owner_id,owner.email AS owner_email,
                    sending.id AS sending_id,sending.name AS sending_name,sending.invite_only AS sending_private,
                    registering.id AS registering_id,registering.name AS registering_name,registering.invite_only AS registering_private
             FROM zulip.zerver_userprofile bot
             JOIN zulip.zerver_userprofile actor ON actor.id=$3 AND NOT actor.is_bot AND actor.role<>600
             LEFT JOIN zulip.zerver_userprofile owner ON owner.id=bot.bot_owner_id
             LEFT JOIN zulip.zerver_stream sending ON sending.id=bot.default_sending_stream_id
             LEFT JOIN zulip.zerver_stream registering ON registering.id=bot.default_events_register_stream_id
             WHERE bot.id=$1 AND bot.realm_id=$2 AND bot.is_bot AND ($4 OR bot.bot_owner_id=$3)
                AND (NOT bot.can_create_users OR $5)
             FOR NO KEY UPDATE OF bot",
            &[&id, &realm, &actor, &write.is_administrator(), &write.is_owner()],
        ).await? else { return Ok(None); };
        if manifest.is_cross_realm_bot(row.try_get("email")?) {
            return Ok(None);
        }
        let avatar = AvatarInput {
            id,
            realm,
            source: row.try_get("avatar_source")?,
            version: row.try_get("avatar_version")?,
            delivery_email: row.try_get("delivery_email")?,
            may_use_client_gravatar: false,
        };
        let Some(AvatarResult::ServerUrl(avatar_url)) = resolve_runtime_avatar(avatar, avatars)
        else {
            return Ok(None);
        };
        let mut sending = None;
        if let Some(id) = row.try_get("sending_id")? {
            sending = Some(Channel {
                id,
                name: row.try_get("sending_name")?,
                private: row.try_get("sending_private")?,
            });
        }
        let mut registering = None;
        if let Some(id) = row.try_get("registering_id")? {
            registering = Some(Channel {
                id,
                name: row.try_get("registering_name")?,
                private: row.try_get("registering_private")?,
            });
        }
        let admins = tx.query(
            "SELECT id FROM zulip.zerver_userprofile WHERE realm_id=$1 AND is_active AND NOT is_bot AND role IN (100,200) ORDER BY id",
            &[&realm],
        ).await?.iter().map(|row| row.try_get(0)).collect::<Result<Vec<i32>, _>>()?;
        let owner: Option<i32> = row.try_get("bot_owner_id")?;
        let mut events = Vec::new();
        for (name, field, audit_type) in [
            (&self.sending, "default_sending_stream", 129i16),
            (&self.registering, "default_events_register_stream", 130i16),
        ] {
            let Some(name) = name else {
                continue;
            };
            let channel = if name.is_empty() {
                None
            } else {
                let Some(found) = tx
                    .query_opt(
                        "SELECT s.id,s.name,s.invite_only FROM zulip.zerver_stream s
                     WHERE s.realm_id=$1 AND NOT s.deactivated AND upper(s.name)=upper($2)
                     AND (NOT s.invite_only OR EXISTS (
                         SELECT 1 FROM zulip.zerver_subscription t
                         WHERE t.user_profile_id=$3 AND t.recipient_id=s.recipient_id AND t.active))
                     FOR SHARE OF s",
                        &[&realm, &name, &actor],
                    )
                    .await?
                else {
                    return Ok(None);
                };
                Some(Channel {
                    id: found.try_get(0)?,
                    name: found.try_get(1)?,
                    private: found.try_get(2)?,
                })
            };
            let is_sending = field == "default_sending_stream";
            let slot = if is_sending {
                &mut sending
            } else {
                &mut registering
            };
            let previous = slot.as_ref().map(|c| c.id);
            let next = channel.as_ref().map(|c| c.id);
            let display = channel.as_ref().map(|c| c.name.clone());
            tx.execute(
                &format!("UPDATE zulip.zerver_userprofile SET {field}_id=$2 WHERE id=$1"),
                &[&id, &next],
            )
            .await?;
            *slot = channel;
            audit(
                tx,
                realm,
                actor,
                id,
                audit_type,
                json!({"1":previous,"2":next}),
            )
            .await?;
            events.push((
                audience(&admins, owner, sending.as_ref(), registering.as_ref()),
                json!({"type":"realm_bot","op":"update","bot":{"user_id":id,field:display}}),
            ));
        }
        let mut all_public: bool = row.try_get("default_all_public_streams")?;
        if let Some(value) = self.all_public {
            tx.execute(
                "UPDATE zulip.zerver_userprofile SET default_all_public_streams=$2 WHERE id=$1",
                &[&id, &value],
            )
            .await?;
            audit(tx, realm, actor, id, 131, json!({"1":all_public,"2":value})).await?;
            all_public = value;
            events.push((
                audience(&admins, owner, sending.as_ref(), registering.as_ref()),
                json!({"type":"realm_bot","op":"update","bot":{"user_id":id,"default_all_public_streams":value}}),
            ));
        }
        let mut response = json!({
            "result":"success",
            "msg":"",
            "full_name":row.try_get::<_, &str>("full_name")?,
            "avatar_url":avatar_url,
            "service_interface":1,
            "service_payload_url":null,
            "config_data":null,
            "default_sending_stream":sending.map(|c| c.name),
            "default_events_register_stream":registering.map(|c| c.name),
            "default_all_public_streams":all_public,
        });
        if let Some(email) = row.try_get::<_, Option<&str>>("owner_email")? {
            response["bot_owner"] = json!(email);
        }
        let mut keys = UserCache::profile_keys(
            id,
            realm,
            row.try_get("email")?,
            row.try_get("delivery_email")?,
            row.try_get("api_key")?,
        );
        if self.all_public.is_some() {
            keys.push(format!("bot_dicts_in_realm:{realm}"));
        }
        Ok(Some(Prepared {
            transaction: write.transaction,
            cache: UserCache::from_keys(keys),
            events,
            response,
        }))
    }
}

fn audience(
    admins: &[i32],
    owner: Option<i32>,
    sending: Option<&Channel>,
    registering: Option<&Channel>,
) -> Vec<i32> {
    if [sending, registering]
        .into_iter()
        .flatten()
        .any(|channel| channel.private)
    {
        return owner.into_iter().collect();
    }
    let mut recipients = admins.to_vec();
    if let Some(owner) = owner {
        recipients.push(owner);
    }
    recipients.sort_unstable();
    recipients.dedup();
    recipients
}

async fn audit(
    tx: &Transaction<'_>,
    realm: i32,
    actor: i32,
    bot: i32,
    kind: i16,
    changes: Value,
) -> Result<(), Error> {
    tx.execute(
        "INSERT INTO zulip.zerver_realmauditlog
            (realm_id,acting_user_id,event_type,event_time,extra_data,backfilled,modified_user_id)
         VALUES ($1,$2,$3,clock_timestamp(),CAST($4 AS text)::jsonb,false,$5)",
        &[&realm, &actor, &kind, &changes.to_string(), &bot],
    )
    .await?;
    Ok(())
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_bot_settings_write_web"
    } else {
        "@zulip_django_bot_settings_write_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}
