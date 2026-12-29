//! Synchronize delivery addresses for accounts linked to the LDAP directory.

use std::{error::Error, path::Path};

use crate::postgres_connection;

use super::{
    ActivityConfig,
    activity::ActivityPublisher,
    browser_ldap::Directory,
    own_profile::ProfileReadRehearsal,
    own_profile_presentation::{BotAsset, BotAssetCheck},
    scim_reads::user_email::{self, AddressAuthority, AvatarPolicy, EmailUpdate, EmailWrites},
};

type WorkerError = Box<dyn Error + Send + Sync>;

pub async fn synchronize(
    dsn: &str,
    realm: &str,
    policy: &Path,
    cache_manifest: &Path,
    profile_directory: &Path,
    broker: ActivityConfig<'_>,
) -> Result<usize, WorkerError> {
    let directory = Directory::load(policy, realm).map_err(|error| error.to_string())?;
    if !directory.maps_linked_identity() {
        return Err(
            "Configure identity_attribute before synchronizing LDAP email addresses".into(),
        );
    }
    let writes = EmailWrites::load(cache_manifest, None)?;
    let profile = ProfileReadRehearsal::from_pilot_directory(profile_directory)?;
    let database = postgres_connection::local_config(dsn, "native LDAP email synchronization")
        .map_err(|error| error.to_string())?;
    let mut connection = postgres_connection::open(&database, false).await?;
    let realm: i32 = connection
        .query_opt(
            "SELECT id FROM zulip.zerver_realm WHERE string_id=$1 AND NOT deactivated",
            &[&realm],
        )
        .await?
        .ok_or("LDAP email synchronization requires an active organization")?
        .try_get(0)?;
    let avatar = if profile
        .gravatar_overrides
        .get(&realm)
        .copied()
        .unwrap_or(profile.gravatar_enabled)
    {
        Some(AvatarPolicy::Gravatar { medium_size: 500 })
    } else {
        profile
            .default_avatar_uri
            .or_else(|| {
                match profile
                    .assets
                    .lookup("images/default-avatar.png", BotAssetCheck::Unchecked)?
                {
                    BotAsset::Url(url) => Some(url),
                    BotAsset::Missing => None,
                }
            })
            .map(|url| AvatarPolicy::Default { url })
    };
    let activity =
        ActivityPublisher::connect(broker, true, false, false, None, None, (false, false))
            .await
            .map_err(|error| error.to_string())?;

    let mut last_id = 0i32;
    let mut updated = 0usize;
    loop {
        let profiles = connection
            .query(
                "SELECT account.id, account.delivery_email, external.external_auth_id
                 FROM zulip.zerver_userprofile account
                 JOIN zulip.zerver_externalauthid external ON account.id=external.user_id
                   AND account.realm_id=external.realm_id AND external.external_auth_method_name='ldap'
                 WHERE account.realm_id=$1 AND account.id>$2 AND account.is_active
                   AND NOT account.is_bot AND NOT account.is_deleted AND NOT account.is_mirror_dummy
                 ORDER BY account.id LIMIT 100",
                &[&realm, &last_id],
            )
            .await?;
        if profiles.is_empty() {
            return Ok(updated);
        }
        for profile in profiles {
            let id: i32 = profile.try_get("id")?;
            last_id = id;
            let old_email: &str = profile.try_get("delivery_email")?;
            let linked: &str = profile.try_get("external_auth_id")?;
            let Some(email) = directory
                .linked_delivery_email(linked)
                .await
                .map_err(|_| "LDAP directory email lookup failed")?
                .filter(|email| email != old_email && user_email::supported_address(email))
            else {
                continue;
            };
            let transaction = connection.transaction().await?;
            let current = transaction
                .query_opt(
                    "SELECT account.id FROM zulip.zerver_userprofile account
                     JOIN zulip.zerver_realm realm ON realm.id=account.realm_id
                     JOIN zulip.zerver_externalauthid external ON account.id=external.user_id
                       AND account.realm_id=external.realm_id AND external.external_auth_method_name='ldap'
                     WHERE account.id=$1 AND realm.id=$2 AND account.delivery_email=$3
                       AND account.is_active AND external.external_auth_id=$4 AND NOT realm.deactivated
                       AND NOT account.is_bot AND NOT account.is_deleted AND NOT account.is_mirror_dummy
                     FOR NO KEY UPDATE OF realm, account",
                    &[&id, &realm, &old_email, &linked],
                )
                .await?;
            if current.is_none() {
                continue;
            }
            let Some(EmailUpdate::Changed { keys, events }) = user_email::prepare(
                &transaction,
                realm,
                id,
                &email,
                &writes,
                avatar.as_ref(),
                AddressAuthority::Directory,
            )
            .await?
            else {
                continue;
            };
            writes.cache.invalidate(&keys).await?;
            transaction.commit().await?;
            writes.cache.invalidate(&keys).await?;
            for (recipients, event) in events {
                activity
                    .notify_event(realm, &recipients, event)
                    .await
                    .map_err(|error| error.to_string())?;
            }
            updated += 1;
        }
    }
}
