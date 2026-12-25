use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio_postgres::{Error, Row, Transaction};

use crate::{draft_text::is_python_whitespace, message_topic::validate_topic};

use super::{
    api_key_write::CacheManifest, form::Form, realm_write::RealmWrite,
    user_settings_write::UserCache, visible_target,
};

pub(super) const PATH: &str = "/api/v1/users/{id}";
pub(super) const SESSION_PATH: &str = "/json/users/{id}";
pub(super) const FIELDS: &[&str] = &["client", "full_name"];

pub(super) enum Target {
    Id(i32),
    Email(String),
}

impl Target {
    pub fn from_path(target: String) -> Option<Self> {
        if target.bytes().all(|byte| byte.is_ascii_digit()) {
            return target.parse().ok().map(Self::Id);
        }
        let (local, domain) = target.split_once('@')?;
        if local.is_empty()
            || domain.is_empty()
            || target.len() > 254
            || !target.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'@' | b'_' | b'-' | b'.' | b'+')
            })
            || local.starts_with("user") && local[4..].bytes().all(|byte| byte.is_ascii_digit())
        {
            return None;
        }
        Some(Self::Email(target))
    }

    pub fn activity_name(&self) -> &'static str {
        match self {
            Self::Id(_) => "update_user_by_id_api",
            Self::Email(_) => "update_user_by_email_api",
        }
    }
}

pub(super) struct Change {
    target: Target,
    name: String,
}

pub(super) struct Prepared<'a> {
    pub transaction: Transaction<'a>,
    pub update: Option<(UserCache, Vec<i32>, Value)>,
}

impl Change {
    pub fn from_form(form: &Form, target: Target) -> Option<Self> {
        if ["method", "new_email", "profile_data", "role"]
            .iter()
            .any(|field| form.value(field).is_some())
        {
            return None;
        }
        let name = supported_name(form.value("full_name")?)?;
        Some(Self {
            target,
            name: name.to_owned(),
        })
    }

    pub fn activity_name(&self) -> &'static str {
        self.target.activity_name()
    }

    pub async fn prepare<'tx>(
        &self,
        transaction: Transaction<'tx>,
        actor: i32,
        realm: i32,
        cache: &CacheManifest,
    ) -> Result<Option<Prepared<'tx>>, Error> {
        let write = RealmWrite::lock(transaction, actor, realm).await?;
        if !write.has_actor() {
            return Ok(None);
        }
        let tx = &write.transaction;
        let (id, email) = match &self.target {
            Target::Id(id) => (Some(*id), None),
            Target::Email(email) => (None, Some(email.as_str())),
        };
        let Some(row) = tx.query_opt(
            "SELECT u.id,u.full_name,u.email,u.delivery_email,u.api_key,u.is_bot,u.is_active,
                    r.require_unique_names,
                    EXISTS(SELECT 1 FROM zulip.zerver_namedusergroup p
                     WHERE p.usergroup_ptr_id=r.can_access_all_users_group_id
                     AND p.realm_id=r.id AND p.is_system_group AND p.name='role:everyone') AS public_profiles
             FROM zulip.zerver_userprofile u JOIN zulip.zerver_realm r ON r.id=u.realm_id
              WHERE r.id=$1 AND ($2 OR u.bot_owner_id=$5)
                AND (u.id=$3 OR (u.email_address_visibility=1 AND upper(u.delivery_email::text)=upper($4::text)))
              FOR NO KEY UPDATE OF u",
            &[&realm, &write.is_administrator(), &id, &email, &actor],
        ).await? else { return Ok(None); };
        let id: i32 = row.try_get("id")?;
        let old: &str = row.try_get("full_name")?;
        if row.try_get::<_, bool>("require_unique_names")? {
            return Ok(None);
        }
        if self.name.is_empty() || self.name == old {
            return Ok(Some(Prepared {
                transaction: write.transaction,
                update: None,
            }));
        }
        let bot: bool = row.try_get("is_bot")?;
        let active: bool = row.try_get("is_active")?;
        let email: &str = row.try_get("email")?;
        if (active && !bot && id != actor) || (bot && cache.is_cross_realm_bot(email)) {
            return Ok(None);
        }
        let update = write_name(tx, &row, realm, Some(actor), &self.name).await?;
        Ok(Some(Prepared {
            transaction: write.transaction,
            update: Some(update),
        }))
    }
}

pub(super) fn supported_name(raw_name: &str) -> Option<&str> {
    let name = raw_name.trim_matches(is_python_whitespace);
    if name.chars().count() > 100
        || validate_topic(name).is_err()
        || name.contains(['*', '`', '\\', '>', '"', '@'])
        || name
            .rsplit_once('|')
            .is_some_and(|(_, suffix)| !suffix.is_empty() && suffix.chars().all(char::is_numeric))
    {
        return None;
    }
    Some(name)
}

pub(super) async fn write_name(
    tx: &Transaction<'_>,
    profile: &Row,
    realm: i32,
    actor: Option<i32>,
    name: &str,
) -> Result<(UserCache, Vec<i32>, Value), Error> {
    let id: i32 = profile.try_get("id")?;
    let old: &str = profile.try_get("full_name")?;
    let bot: bool = profile.try_get("is_bot")?;
    let active: bool = profile.try_get("is_active")?;
    let mut keys = UserCache::profile_keys(
        id,
        realm,
        profile.try_get("email")?,
        profile.try_get("delivery_email")?,
        profile.try_get("api_key")?,
    );
    keys.push(format!("realm_user_dicts:{realm}"));
    keys.push(format!("single_user_display_recipient:{id}"));
    if bot {
        keys.push(format!("bot_dicts_in_realm:{realm}"));
    }
    keys.extend(display_recipient_keys(tx, id).await?);
    let public = bot || profile.try_get("public_profiles")?;
    let mut recipients = visible_target::event_viewers(tx, realm, id, public).await?;
    if !public && !active && !recipients.contains(&id) {
        recipients.push(id);
        recipients.sort_unstable();
    }
    tx.execute(
        "UPDATE zulip.zerver_userprofile SET full_name=$1 WHERE id=$2",
        &[&name, &id],
    )
    .await?;
    let audit = json!({"1":old, "2":name});
    tx.execute(
        "INSERT INTO zulip.zerver_realmauditlog
            (realm_id,acting_user_id,event_type,event_time,extra_data,backfilled,modified_user_id)
         VALUES ($1,$2,124,clock_timestamp(),CAST($3 AS text)::jsonb,false,$4)",
        &[&realm, &actor, &audit.to_string(), &id],
    )
    .await?;
    let event =
        json!({"type":"realm_user", "op":"update", "person":{"user_id":id,"full_name":name}});
    Ok((UserCache::from_keys(keys), recipients, event))
}

pub(super) async fn display_recipient_keys(
    tx: &Transaction<'_>,
    user: i32,
) -> Result<Vec<String>, Error> {
    tx.query(
        "SELECT recipient_id FROM zulip.zerver_subscription WHERE user_profile_id=$1",
        &[&user],
    )
    .await?
    .iter()
    .map(|row| {
        Ok(format!(
            "display_recipient_dict:{}",
            row.try_get::<_, i32>(0)?
        ))
    })
    .collect()
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let target = if browser {
        "@zulip_django_user_name_write_web"
    } else {
        "@zulip_django_user_name_write_api"
    };
    (StatusCode::NOT_IMPLEMENTED, [("x-accel-redirect", target)]).into_response()
}
