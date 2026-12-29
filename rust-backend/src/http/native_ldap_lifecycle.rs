//! Apply configured directory account status to linked native profiles.

use std::{collections::HashSet, error::Error, path::Path};

use crate::postgres_connection;

use super::{
    ActivityConfig, SessionConfig, activity::ActivityPublisher, api_key_write::CacheManifest,
    browser_ldap::Directory, session::Sessions, user_deactivate, user_reactivate,
};

type WorkerError = Box<dyn Error + Send + Sync>;

pub async fn synchronize(
    dsn: &str,
    realm: &str,
    policy: &Path,
    cache_manifest: &Path,
    broker: ActivityConfig<'_>,
    session: SessionConfig<'_>,
) -> Result<usize, WorkerError> {
    let directory = Directory::load(policy, realm).map_err(|error| error.to_string())?;
    if !directory.maps_linked_account_status() {
        return Err("Configure account_status and identity_attribute before synchronizing LDAP account status".into());
    }
    let cache_manifest = CacheManifest::load(cache_manifest)?;
    let sessions = Sessions::new(session).map_err(|error| error.to_string())?;
    let database = postgres_connection::local_config(dsn, "native LDAP account lifecycle")
        .map_err(|error| error.to_string())?;
    let activity =
        ActivityPublisher::connect(broker, true, false, false, None, None, (false, false))
            .await
            .map_err(|error| error.to_string())?;
    let mut connection = postgres_connection::open(&database, false).await?;
    let realm: i32 = connection
        .query_opt(
            "SELECT id FROM zulip.zerver_realm WHERE string_id=$1 AND NOT deactivated",
            &[&realm],
        )
        .await?
        .ok_or("LDAP account status synchronization requires an active organization")?
        .try_get(0)?;

    let mut last_id = 0i32;
    let mut updated = 0usize;
    loop {
        let rows = connection
            .query(
                "SELECT account.id, account.delivery_email, account.is_active, external.external_auth_id
                 FROM zulip.zerver_userprofile account
                 JOIN zulip.zerver_externalauthid external ON account.id=external.user_id
                   AND account.realm_id=external.realm_id AND external.external_auth_method_name='ldap'
                 WHERE account.realm_id=$1 AND account.id>$2
                   AND NOT account.is_bot AND NOT account.is_deleted AND NOT account.is_mirror_dummy
                 ORDER BY account.id LIMIT 100",
                &[&realm, &last_id],
            )
            .await?;
        if rows.is_empty() {
            return Ok(updated);
        }
        for row in rows {
            let id: i32 = row.try_get("id")?;
            last_id = id;
            let email: &str = row.try_get("delivery_email")?;
            let active: bool = row.try_get("is_active")?;
            let linked: &str = row.try_get("external_auth_id")?;
            let Some(desired) = directory
                .account_status(email, linked)
                .await
                .map_err(|_| "LDAP directory account status lookup failed")?
                .filter(|desired| *desired != active)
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
                       AND account.is_active=$4 AND external.external_auth_id=$5 AND NOT realm.deactivated
                       AND NOT account.is_bot AND NOT account.is_deleted AND NOT account.is_mirror_dummy
                     FOR NO KEY UPDATE OF account",
                    &[&id, &realm, &email, &active, &linked],
                )
                .await?;
            if current.is_none() {
                continue;
            }
            let update = if desired {
                user_reactivate::apply(&transaction, realm, None, id, &cache_manifest)
                    .await?
                    .map(|update| (update.cache, update.events))
            } else {
                user_deactivate::apply_managed(&transaction, realm, id, &cache_manifest)
                    .await?
                    .map(|update| (update.cache, update.events))
            };
            let Some((cache, events)) = update else {
                continue;
            };
            if !desired {
                user_deactivate::delete_sessions(
                    &transaction,
                    &sessions,
                    &cache_manifest,
                    &HashSet::from([id]),
                    None,
                )
                .await?;
            }
            cache_manifest.invalidate(&cache).await?;
            transaction.commit().await?;
            cache_manifest.invalidate(&cache).await?;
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
