use serde_json::{Value, json};
use tokio_postgres::{Error, Transaction, error::SqlState};

use super::group_write::active_recipients;
use crate::http::{
    api_key_write::CacheManifest, password_api_key::standard_email,
    user_name_write::display_recipient_keys, user_settings_write::UserCache,
};

pub(super) fn supported_address(address: &str) -> bool {
    let Some((local, domain)) = address.split_once('@') else {
        return false;
    };
    address.len() <= 254
        && standard_email(address)
        && local
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._+-".contains(&byte))
        && domain.rsplit_once('.').is_some_and(|(_, suffix)| {
            suffix.len() >= 2 && suffix.bytes().all(|byte| byte.is_ascii_alphabetic())
        })
}

pub(super) enum EmailUpdate {
    Unchanged,
    Changed {
        keys: UserCache,
        recipients: Vec<i32>,
        events: [Value; 2],
    },
}

pub(super) async fn prepare(
    tx: &Transaction<'_>,
    realm: i32,
    user: i32,
    address: &str,
    cache: &CacheManifest,
) -> Result<Option<EmailUpdate>, Error> {
    let Some(profile) = tx
        .query_opt(
            "SELECT u.delivery_email, u.api_key
             FROM zulip.zerver_userprofile u
             JOIN zulip.zerver_realm r ON r.id = u.realm_id
             JOIN zulip.zerver_namedusergroup p
               ON p.usergroup_ptr_id = r.can_access_all_users_group_id
              AND p.realm_id = r.id AND p.is_system_group AND p.name = 'role:everyone'
             WHERE u.id = $1 AND r.id = $2 AND NOT u.is_bot AND NOT u.is_deleted
               AND NOT u.is_mirror_dummy AND u.email_address_visibility = 1
               AND u.email = u.delivery_email AND u.avatar_source IN ('J', 'U')
               AND NOT r.emails_restricted_to_domains AND NOT r.disallow_disposable_email_addresses",
            &[&user, &realm],
        )
        .await?
    else {
        return Ok(None);
    };
    let old_email: &str = profile.try_get("delivery_email")?;
    if cache.is_cross_realm_bot(address) || cache.is_cross_realm_bot(old_email) {
        return Ok(None);
    }
    if old_email == address {
        return Ok(Some(EmailUpdate::Unchanged));
    }
    match tx
        .execute(
            "UPDATE zulip.zerver_userprofile SET email = $3, delivery_email = $3
             WHERE id = $1 AND realm_id = $2
               AND NOT EXISTS (
                   SELECT 1 FROM zulip.zerver_userprofile other
                   WHERE other.realm_id = $2 AND
                         (upper(other.email) = upper($3) OR upper(other.delivery_email) = upper($3))
               )",
            &[&user, &realm, &address],
        )
        .await
    {
        Ok(0) => return Ok(None),
        Ok(_) => (),
        Err(error) if error.code() == Some(&SqlState::UNIQUE_VIOLATION) => return Ok(None),
        Err(error) => return Err(error),
    }
    tx.execute(
        "INSERT INTO zulip.zerver_realmauditlog
             (realm_id, modified_user_id, event_type, event_time, extra_data, backfilled)
         VALUES ($1, $2, 125, clock_timestamp(), $3::text::jsonb, false)",
        &[
            &realm,
            &user,
            &json!({"1": old_email, "2": address}).to_string(),
        ],
    )
    .await?;
    let api_key: &str = profile.try_get("api_key")?;
    let mut keys = UserCache::profile_keys(user, realm, old_email, old_email, api_key);
    keys.extend(UserCache::profile_keys(
        user, realm, address, address, api_key,
    ));
    keys.push(format!("realm_user_dicts:{realm}"));
    keys.push(format!("single_user_display_recipient:{user}"));
    keys.extend(display_recipient_keys(tx, user).await?);
    let recipients = active_recipients(tx, realm).await?;
    Ok(Some(EmailUpdate::Changed {
        keys: UserCache::from_keys(keys),
        recipients,
        events: [
            json!({"type": "realm_user", "op": "update", "person": {"user_id": user, "delivery_email": address}}),
            json!({"type": "realm_user", "op": "update", "person": {"user_id": user, "new_email": address}}),
        ],
    }))
}
