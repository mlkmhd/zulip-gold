use std::{collections::HashSet, fs::File, io, io::Read, path::Path};

use serde::Deserialize;
use serde_json::{Value, json};
use tokio_postgres::{Error, Transaction, error::SqlState};

use super::group_write::active_recipients;
use crate::http::{
    api_key_write::CacheManifest, password_api_key::standard_email,
    user_name_write::display_recipient_keys, user_settings_write::UserCache,
    visible_target::event_viewers,
};

const MAX_DISPOSABLE_DOMAINS_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DisposableDomains {
    domains: HashSet<String>,
}

pub(super) struct EmailWrites {
    pub cache: CacheManifest,
    disposable_domains: Option<DisposableDomains>,
}

impl EmailWrites {
    pub(super) fn load(cache: &Path, disposable_domains: Option<&Path>) -> io::Result<Self> {
        Ok(Self {
            cache: CacheManifest::load(cache)?,
            disposable_domains: disposable_domains
                .map(DisposableDomains::load)
                .transpose()?,
        })
    }
}

impl DisposableDomains {
    fn load(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::other(
                "SCIM requires a disposable email domain file",
            ));
        }
        let mut bytes = Vec::new();
        file.take(MAX_DISPOSABLE_DOMAINS_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_DISPOSABLE_DOMAINS_BYTES {
            return Err(io::Error::other(
                "SCIM disposable email domain file is too large",
            ));
        }
        let blocklist: Self = serde_json::from_slice(&bytes)?;
        if blocklist.domains.is_empty() {
            return Err(io::Error::other(
                "SCIM disposable email domain list is empty",
            ));
        }
        Ok(blocklist)
    }
}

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
        events: Vec<(Vec<i32>, Value)>,
    },
}

pub(super) async fn prepare(
    tx: &Transaction<'_>,
    realm: i32,
    user: i32,
    address: &str,
    writes: &EmailWrites,
) -> Result<Option<EmailUpdate>, Error> {
    let Some(profile) = tx
        .query_opt(
            "SELECT u.email, u.delivery_email, u.api_key, u.email_address_visibility,
                    r.emails_restricted_to_domains, r.disallow_disposable_email_addresses,
                    p.name = 'role:everyone' AS public_profiles
             FROM zulip.zerver_userprofile u
             JOIN zulip.zerver_realm r ON r.id = u.realm_id
             JOIN zulip.zerver_namedusergroup p
               ON p.usergroup_ptr_id = r.can_access_all_users_group_id
              AND p.realm_id = r.id AND p.is_system_group
              AND p.name IN ('role:everyone', 'role:members')
             WHERE u.id = $1 AND r.id = $2 AND NOT u.is_bot AND NOT u.is_deleted
               AND NOT u.is_mirror_dummy AND u.avatar_source IN ('J', 'U')",
            &[&user, &realm],
        )
        .await?
    else {
        return Ok(None);
    };
    let visibility: i16 = profile.try_get("email_address_visibility")?;
    // Keep in sync with UserProfile.ROLE_TO_ACCESSIBLE_EMAIL_ADDRESS_VISIBILITY_IDS.
    let eligible_roles: &[i16] = match visibility {
        1 => &[],
        2 => &[100, 200, 300, 400],
        3 => &[100, 200],
        4 => &[],
        5 => &[100, 200, 300],
        _ => return Ok(None),
    };
    let public = visibility == 1;
    let profile_email: &str = profile.try_get("email")?;
    let old_email: &str = profile.try_get("delivery_email")?;
    if public != (profile_email == old_email)
        || writes.cache.is_cross_realm_bot(address)
        || writes.cache.is_cross_realm_bot(old_email)
        || writes.cache.is_cross_realm_bot(profile_email)
    {
        return Ok(None);
    }
    if old_email == address {
        return Ok(Some(EmailUpdate::Unchanged));
    }
    let (local, domain) = address
        .split_once('@')
        .expect("validated SCIM email address");
    let domain = domain.to_ascii_lowercase();
    if profile.try_get("emails_restricted_to_domains")? {
        if local.contains('+')
            || tx
                .query_opt(
                    "SELECT 1 FROM zulip.zerver_realmdomain d
                 WHERE d.realm_id = $1 AND (d.domain = $2 OR
                     (d.allow_subdomains AND right($2, length(d.domain) + 1) = '.' || d.domain))
                 LIMIT 1",
                    &[&realm, &domain],
                )
                .await?
                .is_none()
        {
            return Ok(None);
        }
    } else if profile.try_get("disallow_disposable_email_addresses")?
        && writes
            .disposable_domains
            .as_ref()
            .is_none_or(|blocklist| blocklist.domains.contains(&domain))
    {
        return Ok(None);
    }
    let public_profiles: bool = profile.try_get("public_profiles")?;
    let (recipients, public_email_recipients) = if public && public_profiles {
        let recipients = active_recipients(tx, realm).await?;
        (recipients.clone(), Some(recipients))
    } else if public {
        let mut viewers = event_viewers(tx, realm, user, false).await?;
        // Django includes the target in the public update even when inactive.
        if let Err(position) = viewers.binary_search(&user) {
            viewers.insert(position, user);
        }
        let profiles = tx
            .query(
                "SELECT id, realm_id, is_active
                 FROM zulip.zerver_userprofile WHERE id = ANY($1) ORDER BY id",
                &[&viewers],
            )
            .await?;
        let mut recipients = Vec::new();
        for profile in profiles {
            if profile.try_get::<_, i32>("realm_id")? != realm {
                return Ok(None);
            }
            if profile.try_get("is_active")? {
                recipients.push(profile.try_get("id")?);
            }
        }
        (recipients, Some(viewers))
    } else {
        // For private email, only non-guests and the account holder can qualify.
        let recipients = tx
            .query(
                "SELECT id FROM zulip.zerver_userprofile
             WHERE realm_id = $1 AND is_active AND (id = $2 OR role = ANY($3))
             ORDER BY id",
                &[&realm, &user, &eligible_roles],
            )
            .await?
            .iter()
            .map(|row| row.try_get(0))
            .collect::<Result<Vec<i32>, _>>()?;
        (recipients, None)
    };
    // Django can publish even when there are no eligible users on a single shard.
    if recipients.is_empty() {
        return Ok(None);
    }
    match tx
        .execute(
            "UPDATE zulip.zerver_userprofile
             SET email = CASE WHEN $4 THEN $3 ELSE email END, delivery_email = $3
             WHERE id = $1 AND realm_id = $2
               AND NOT EXISTS (
                   SELECT 1 FROM zulip.zerver_userprofile other
                   WHERE other.realm_id = $2 AND
                         (upper(other.email) = upper($3) OR upper(other.delivery_email) = upper($3))
               )",
            &[&user, &realm, &address, &public],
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
    let mut keys = UserCache::profile_keys(user, realm, profile_email, old_email, api_key);
    let new_profile_email = if public { address } else { profile_email };
    keys.extend(UserCache::profile_keys(
        user,
        realm,
        new_profile_email,
        address,
        api_key,
    ));
    keys.push(format!("realm_user_dicts:{realm}"));
    keys.push(format!("single_user_display_recipient:{user}"));
    keys.extend(display_recipient_keys(tx, user).await?);
    let delivery_email_event = json!({
        "type": "realm_user", "op": "update", "person": {"user_id": user, "delivery_email": address}
    });
    let mut events = vec![(recipients, delivery_email_event)];
    if let Some(viewers) = public_email_recipients {
        let public_email_event = json!({
            "type": "realm_user", "op": "update", "person": {"user_id": user, "new_email": address}
        });
        events.push((viewers, public_email_event));
    }
    Ok(Some(EmailUpdate::Changed {
        keys: UserCache::from_keys(keys),
        events,
    }))
}
