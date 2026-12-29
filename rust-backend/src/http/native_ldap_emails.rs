//! Synchronize delivery addresses for accounts linked to the LDAP directory.

use std::{error::Error, path::Path};

use crate::postgres_connection;

use super::{
    ActivityConfig,
    activity::ActivityPublisher,
    api_key_write::CacheManifest,
    browser_ldap::{Directory, Identity},
    database::Database,
    own_profile::ProfileReadRehearsal,
    own_profile_presentation::{BotAsset, BotAssetCheck},
    password_api_key::Account,
    scim_reads::user_email::{self, AddressAuthority, AvatarPolicy, EmailUpdate},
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
    let cache = CacheManifest::load(cache_manifest)?;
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
    let avatar = avatar_policy(&profile, realm);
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
            let change = DeliveryAddress {
                user: id,
                realm,
                previous: old_email,
                directory_id: linked,
                email: &email,
                require_ldap_sign_in: false,
            };
            if apply(
                connection.transaction().await?,
                change,
                &cache,
                avatar.as_ref(),
                &activity,
            )
            .await?
            {
                updated += 1;
            }
        }
    }
}

pub(super) async fn synchronize_login(
    database: &Database,
    realm: i32,
    account: &mut Account,
    identity: &Identity,
    cache: &CacheManifest,
    profile: &ProfileReadRehearsal,
    activity: &ActivityPublisher,
) -> Result<(), WorkerError> {
    let Some(directory_id) = identity.directory_id.as_deref() else {
        return Ok(());
    };
    if identity.email == account.email || !user_email::supported_address(&identity.email) {
        return Ok(());
    }
    let avatar = avatar_policy(profile, realm);
    let mut writer = database.writer().await?;
    let change = DeliveryAddress {
        user: account.id,
        realm,
        previous: &account.email,
        directory_id,
        email: &identity.email,
        require_ldap_sign_in: true,
    };
    if apply(
        writer.transaction().await?,
        change,
        cache,
        avatar.as_ref(),
        activity,
    )
    .await?
    {
        account.email.clone_from(&identity.email);
    }
    Ok(())
}

struct DeliveryAddress<'a> {
    user: i32,
    realm: i32,
    previous: &'a str,
    directory_id: &'a str,
    email: &'a str,
    require_ldap_sign_in: bool,
}

fn avatar_policy(profile: &ProfileReadRehearsal, realm: i32) -> Option<AvatarPolicy> {
    if profile
        .gravatar_overrides
        .get(&realm)
        .copied()
        .unwrap_or(profile.gravatar_enabled)
    {
        Some(AvatarPolicy::Gravatar { medium_size: 500 })
    } else {
        profile
            .default_avatar_uri
            .clone()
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
    }
}

async fn apply(
    transaction: tokio_postgres::Transaction<'_>,
    change: DeliveryAddress<'_>,
    cache: &CacheManifest,
    avatar: Option<&AvatarPolicy>,
    activity: &ActivityPublisher,
) -> Result<bool, WorkerError> {
    let current = transaction
        .query_opt(
            "SELECT account.delivery_email FROM zulip.zerver_userprofile account
             JOIN zulip.zerver_realm realm ON realm.id=account.realm_id
             JOIN zulip.zerver_externalauthid external ON account.id=external.user_id
               AND account.realm_id=external.realm_id AND external.external_auth_method_name='ldap'
             WHERE account.id=$1 AND realm.id=$2
               AND (account.delivery_email=$3 OR ($6 AND account.delivery_email=$5))
               AND account.is_active AND external.external_auth_id=$4 AND NOT realm.deactivated
               AND NOT account.is_bot AND NOT account.is_deleted AND NOT account.is_mirror_dummy
               AND (NOT $6 OR EXISTS (
                   SELECT FROM zulip.zerver_realmauthenticationmethod method
                   WHERE method.realm_id=realm.id AND method.name='LDAP'
               ))
             FOR NO KEY UPDATE OF realm, account",
            &[
                &change.user,
                &change.realm,
                &change.previous,
                &change.directory_id,
                &change.email,
                &change.require_ldap_sign_in,
            ],
        )
        .await?;
    let Some(current) = current else {
        return Ok(false);
    };
    if current.try_get::<_, &str>("delivery_email")? == change.email {
        // Another verified sign-in already synchronized this address.
        return Ok(true);
    }
    let Some(EmailUpdate::Changed { keys, events }) = user_email::prepare(
        &transaction,
        change.realm,
        change.user,
        change.email,
        avatar,
        AddressAuthority::Directory(cache),
    )
    .await?
    else {
        return Ok(false);
    };
    cache.invalidate(&keys).await?;
    transaction.commit().await?;
    cache.invalidate(&keys).await?;
    for (recipients, event) in events {
        activity
            .notify_event(change.realm, &recipients, event)
            .await
            .map_err(|error| error.to_string())?;
    }
    Ok(true)
}
