use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio_postgres::Transaction;

use super::{
    generated_avatar::GeneratedAvatars,
    own_profile::{AvatarSnapshot, ProfileReadRehearsal},
    own_profile_presentation::AvatarKind,
    realm_write::RealmWrite,
    user_settings_write::UserCache,
    visible_target,
};

pub(super) const PATH: &str = "/api/v1/users/me/avatar";
pub(super) const SESSION_PATH: &str = "/json/users/me/avatar";

pub(super) struct AvatarUpdate {
    pub cache: UserCache,
    pub recipients: Vec<i32>,
    pub event: Value,
}

pub(super) struct Prepared<'a> {
    pub transaction: Transaction<'a>,
    pub url: String,
    pub update: Option<AvatarUpdate>,
}

pub(super) async fn prepare<'tx>(
    transaction: Transaction<'tx>,
    actor: i32,
    realm: i32,
    policy: &ProfileReadRehearsal,
    disabled: bool,
    generated: Option<&GeneratedAvatars>,
) -> Result<Option<Prepared<'tx>>, Box<dyn std::error::Error + Send + Sync>> {
    let write = RealmWrite::lock(transaction, actor, realm).await?;
    if !write.has_actor() || disabled && !write.is_administrator() {
        return Ok(None);
    }
    let tx = &write.transaction;
    let Some(row) = tx.query_opt(
        "SELECT u.email,u.delivery_email,u.api_key,u.avatar_source,u.avatar_version,r.default_avatar_source,r.uuid::text AS realm_uuid,
                EXISTS(SELECT 1 FROM zulip.zerver_namedusergroup p WHERE p.usergroup_ptr_id=r.can_access_all_users_group_id
                      AND p.realm_id=r.id AND p.is_system_group AND p.name='role:everyone') AS public_profiles
           FROM zulip.zerver_userprofile u JOIN zulip.zerver_realm r ON r.id=u.realm_id
          WHERE r.id=$1 AND u.id=$2 AND NOT u.is_bot AND (NOT r.avatar_changes_disabled OR $3)",
        &[&realm, &actor, &write.is_administrator()],
    ).await? else { return Ok(None); };
    let email: &str = row.try_get("email")?;
    let delivery: &str = row.try_get("delivery_email")?;
    if policy.system_bot_emails.contains(&delivery.to_lowercase()) {
        return Ok(None);
    }
    let old: i16 = row.try_get("avatar_version")?;
    let source: &str = row.try_get("avatar_source")?;
    let target: &str = if source == "U" || generated.is_some() {
        row.try_get("default_avatar_source")?
    } else {
        source
    };
    let changed = source != target;
    let Some(version) = old.checked_add(i16::from(changed)) else {
        return Ok(None);
    };
    let kind = match target {
        "G" => AvatarKind::Default,
        "J" if !changed || generated.is_some() => AvatarKind::Stored,
        _ => return Ok(None),
    };
    let avatars = policy.avatars();
    let Some(avatar) = avatars.resolve(
        AvatarSnapshot {
            user_id: actor,
            realm_id: realm,
            version,
            source: target,
            delivery_email: delivery,
            kind,
        },
        |asset, check| policy.assets.lookup(asset, check),
    ) else {
        return Ok(None);
    };
    let url = avatar.url.into_owned();
    let update = if changed {
        let mut keys =
            UserCache::profile_keys(actor, realm, email, delivery, row.try_get("api_key")?);
        keys.push(format!("realm_user_dicts:{realm}"));
        tx.execute(
            "UPDATE zulip.zerver_userprofile SET avatar_source=$3,avatar_version=$2 WHERE id=$1",
            &[&actor, &version, &target],
        )
        .await?;
        tx.execute(
            "INSERT INTO zulip.zerver_realmauditlog
                (realm_id,acting_user_id,event_type,event_time,extra_data,backfilled,modified_user_id)
             VALUES ($1,$2,123,clock_timestamp(),jsonb_build_object('avatar_source',$3::text),false,$2)",
            &[&realm, &actor, &target],
        ).await?;
        let use_gravatar = avatars
            .default
            .gravatar_realm_overrides
            .get(&realm)
            .copied()
            .unwrap_or(avatars.default.gravatar_enabled);
        let medium = if target == "J" {
            format!(
                "{}-medium.png",
                url.strip_suffix(".png").expect("stored avatar PNG URL")
            )
        } else if use_gravatar {
            url.replacen("&version=", "&s=500&version=", 1)
        } else {
            url.clone()
        };
        let recipients =
            visible_target::event_viewers(tx, realm, actor, row.try_get("public_profiles")?)
                .await?;
        if target == "J" {
            generated
                .expect("generated storage was checked")
                .save(actor, realm, row.try_get("realm_uuid")?, version)
                .await?;
        }
        let event = json!({"type":"realm_user", "op":"update", "person":{
            "user_id":actor, "avatar_source":target, "avatar_version":version, "avatar_url":url, "avatar_url_medium":medium
        }});
        Some(AvatarUpdate {
            cache: UserCache::from_keys(keys),
            recipients,
            event,
        })
    } else {
        None
    };
    Ok(Some(Prepared {
        transaction: write.transaction,
        url,
        update,
    }))
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let target = if browser {
        "@zulip_django_avatar_reset_web"
    } else {
        "@zulip_django_avatar_reset_api"
    };
    (StatusCode::NOT_IMPLEMENTED, [("x-accel-redirect", target)]).into_response()
}
