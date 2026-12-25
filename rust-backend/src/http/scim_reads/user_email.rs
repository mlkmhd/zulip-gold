use std::{collections::HashSet, fs::File, io, io::Read, path::Path};

use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_postgres::{Error, Transaction, error::SqlState};

use super::{Resource, group_write::active_recipients, scim_error_response};
use crate::http::{
    api_key_write::CacheManifest,
    own_profile_presentation::{gravatar_url, version_default_url},
    password_api_key::standard_email,
    user_name_write::display_recipient_keys,
    user_settings_write::UserCache,
    visible_target::event_viewers,
};

const MAX_DISPOSABLE_DOMAINS_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DisposableDomains {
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
    pub(super) fn load(path: &Path) -> io::Result<Self> {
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

    fn blocks(&self, domain: &str) -> bool {
        self.domains.contains(domain)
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

async fn domain_allowed(tx: &Transaction<'_>, realm: i32, domain: &str) -> Result<bool, Error> {
    Ok(tx
        .query_opt(
            "SELECT 1 FROM zulip.zerver_realmdomain d
             WHERE d.realm_id = $1 AND (d.domain = $2 OR
                 (d.allow_subdomains AND right($2, length(d.domain) + 1) = '.' || d.domain))
             LIMIT 1",
            &[&realm, &domain],
        )
        .await?
        .is_some())
}

pub(super) enum DomainCheck {
    Allowed,
    Declined,
    Rejected(&'static str),
}

pub(super) async fn check_domain(
    tx: &Transaction<'_>,
    realm: i32,
    address: &str,
    (restricted, disallows_disposable): (bool, bool),
    disposable_domains: Option<&DisposableDomains>,
) -> Result<DomainCheck, Error> {
    let (local, domain) = address
        .split_once('@')
        .expect("validated SCIM email address");
    if restricted {
        if local.contains('+') {
            return Ok(DomainCheck::Rejected(
                "Email address can't contain + characters.",
            ));
        }
        if !domain_allowed(tx, realm, &domain.to_ascii_lowercase()).await? {
            return Ok(DomainCheck::Rejected(
                "This email domain isn't allowed in this organization.",
            ));
        }
    } else if disallows_disposable {
        let Some(blocklist) = disposable_domains else {
            return Ok(DomainCheck::Declined);
        };
        if blocklist.blocks(&domain.to_ascii_lowercase()) {
            return Ok(DomainCheck::Rejected(
                "Disposable email domains are not allowed for this realm.",
            ));
        }
    }
    Ok(DomainCheck::Allowed)
}

pub(super) enum EmailUpdate {
    Unchanged,
    Rejected(&'static str),
    Conflict {
        active: bool,
    },
    Changed {
        keys: UserCache,
        events: Vec<(Vec<i32>, Value)>,
    },
}

pub(super) fn conflict_response(email: &str, active: bool, headers: &HeaderMap) -> Response {
    let message = if active {
        format!("{email} already has an account")
    } else {
        "Account has been deactivated.".to_owned()
    };
    scim_error_response(
        StatusCode::CONFLICT,
        format!("Email address already in use: ['{message}']"),
        Some("uniqueness"),
        headers,
        Resource::User.vary(),
    )
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum AvatarPolicy {
    Gravatar { medium_size: u32 },
    Default { url: String },
}

impl AvatarPolicy {
    fn event(&self, user: i32, version: i16, email: &str) -> Option<Value> {
        let (small, medium) = match self {
            Self::Gravatar { medium_size } => {
                let email = email.to_ascii_lowercase();
                (
                    gravatar_url(&email, version, None),
                    gravatar_url(&email, version, Some(*medium_size)),
                )
            }
            Self::Default { url } => {
                let url = version_default_url(url, version)?;
                (url.clone(), url)
            }
        };
        Some(json!({
            "type": "realm_user", "op": "update", "person": {
                "user_id": user, "avatar_source": "G", "avatar_version": version,
                "avatar_url": small, "avatar_url_medium": medium,
            }
        }))
    }
}

async fn profile_audiences(
    tx: &Transaction<'_>,
    realm: i32,
    user: i32,
    public_profiles: bool,
) -> Result<Option<(Vec<i32>, Vec<i32>)>, Error> {
    if public_profiles {
        let active = active_recipients(tx, realm).await?;
        return Ok(Some((active.clone(), active)));
    }
    let mut viewers = event_viewers(tx, realm, user, false).await?;
    // Django includes the target in profile updates even when inactive.
    if let Err(position) = viewers.binary_search(&user) {
        viewers.insert(position, user);
    }
    let profiles = tx
        .query(
            "SELECT id, realm_id, is_active FROM zulip.zerver_userprofile
             WHERE id = ANY($1) ORDER BY id",
            &[&viewers],
        )
        .await?;
    let mut active = Vec::new();
    for profile in profiles {
        if profile.try_get::<_, i32>("realm_id")? != realm {
            return Ok(None);
        }
        if profile.try_get("is_active")? {
            active.push(profile.try_get("id")?);
        }
    }
    Ok(Some((active, viewers)))
}

pub(super) async fn prepare(
    tx: &Transaction<'_>,
    realm: i32,
    user: i32,
    address: &str,
    writes: &EmailWrites,
    avatar_policy: Option<&AvatarPolicy>,
) -> Result<Option<EmailUpdate>, Error> {
    let Some(profile) = tx
        .query_opt(
            "SELECT u.email, u.delivery_email, u.api_key, u.email_address_visibility,
                    u.avatar_source, u.avatar_version,
                    r.emails_restricted_to_domains, r.disallow_disposable_email_addresses,
                    p.name = 'role:everyone' AS public_profiles,
                    existing.delivery_email AS existing_email, existing.is_active AS existing_active
             FROM zulip.zerver_userprofile u
             JOIN zulip.zerver_realm r ON r.id = u.realm_id
             JOIN zulip.zerver_namedusergroup p
               ON p.usergroup_ptr_id = r.can_access_all_users_group_id
              AND p.realm_id = r.id AND p.is_system_group
              AND p.name IN ('role:everyone', 'role:members')
             LEFT JOIN zulip.zerver_userprofile existing ON existing.realm_id = r.id
               AND upper(existing.delivery_email::text) = upper($3::text)
             WHERE u.id = $1 AND r.id = $2 AND NOT u.is_bot AND NOT u.is_deleted
               AND NOT u.is_mirror_dummy AND u.avatar_source IN ('J', 'U', 'G')",
            &[&user, &realm, &address],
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
    let gravatar = profile.try_get::<_, &str>("avatar_source")? == "G";
    if gravatar && avatar_policy.is_none() {
        return Ok(None);
    }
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
    match check_domain(
        tx,
        realm,
        address,
        (
            profile.try_get("emails_restricted_to_domains")?,
            profile.try_get("disallow_disposable_email_addresses")?,
        ),
        writes.disposable_domains.as_ref(),
    )
    .await?
    {
        DomainCheck::Allowed => (),
        DomainCheck::Declined => return Ok(None),
        DomainCheck::Rejected(detail) => return Ok(Some(EmailUpdate::Rejected(detail))),
    }
    if let Some(existing) = profile.try_get::<_, Option<&str>>("existing_email")? {
        if existing.eq_ignore_ascii_case(address) {
            return Ok(Some(EmailUpdate::Conflict {
                active: profile.try_get("existing_active")?,
            }));
        }
        return Ok(None);
    }
    let avatar_event = if let Some(avatar_policy) = avatar_policy.filter(|_| gravatar) {
        let Some(event) = avatar_policy.event(user, profile.try_get("avatar_version")?, address)
        else {
            return Ok(None);
        };
        Some(event)
    } else {
        None
    };
    let (active_viewers, profile_viewers) = if public || avatar_event.is_some() {
        let Some(audiences) =
            profile_audiences(tx, realm, user, profile.try_get("public_profiles")?).await?
        else {
            return Ok(None);
        };
        audiences
    } else {
        (Vec::new(), Vec::new())
    };
    let recipients = if public {
        active_viewers
    } else {
        // For private email, only non-guests and the account holder can qualify.
        tx.query(
            "SELECT id FROM zulip.zerver_userprofile
             WHERE realm_id = $1 AND is_active AND (id = $2 OR role = ANY($3))
             ORDER BY id",
            &[&realm, &user, &eligible_roles],
        )
        .await?
        .iter()
        .map(|row| row.try_get(0))
        .collect::<Result<Vec<i32>, _>>()?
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
    if let Some(event) = avatar_event {
        events.push((profile_viewers.clone(), event));
    }
    if public {
        let public_email_event = json!({
            "type": "realm_user", "op": "update", "person": {"user_id": user, "new_email": address}
        });
        events.push((profile_viewers, public_email_event));
    }
    Ok(Some(EmailUpdate::Changed {
        keys: UserCache::from_keys(keys),
        events,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn email_avatar_event_preserves_versions_and_formats_both_sizes() {
        let event = AvatarPolicy::Gravatar { medium_size: 500 }
            .event(12, 7, "User@Example.com")
            .unwrap();
        let url = "https://secure.gravatar.com/avatar/b58996c504c5638798eb6b511e6f49af";
        assert_eq!(
            event["person"],
            json!({
                "user_id": 12,
                "avatar_source": "G",
                "avatar_version": 7,
                "avatar_url": format!("{url}?d=identicon&version=7"),
                "avatar_url_medium": format!("{url}?d=identicon&s=500&version=7"),
            })
        );

        let event = AvatarPolicy::Default {
            url: "/static/avatar.png?theme=default#preview".to_owned(),
        }
        .event(12, 7, "User@Example.com")
        .unwrap();
        assert_eq!(
            event["person"]["avatar_url"],
            "/static/avatar.png?theme=default&version=7#preview"
        );
        assert_eq!(
            event["person"]["avatar_url"],
            event["person"]["avatar_url_medium"]
        );
    }
}
