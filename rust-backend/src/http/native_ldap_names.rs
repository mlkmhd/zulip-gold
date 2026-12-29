//! Synchronize the configured directory name of an existing native account.

use std::{error::Error, path::Path};

use crate::postgres_connection;

use super::{
    ActivityConfig,
    activity::ActivityPublisher,
    browser_ldap::Directory,
    user_name_write::{supported_name, write_name},
};

type WorkerError = Box<dyn Error + Send + Sync>;

pub async fn synchronize(
    dsn: &str,
    realm: &str,
    policy: &Path,
    cache_manifest: &Path,
    broker: ActivityConfig<'_>,
) -> Result<usize, WorkerError> {
    let directory = Directory::load(policy, realm).map_err(|error| error.to_string())?;
    if !directory.maps_full_name() {
        return Err(
            "Configure full_name_attribute in the LDAP policy before synchronizing profile names"
                .into(),
        );
    }
    let database = postgres_connection::local_config(dsn, "native LDAP profile names")
        .map_err(|error| error.to_string())?;
    let activity =
        ActivityPublisher::connect(broker, true, false, false, None, None, (false, false))
            .await
            .map_err(|error| error.to_string())?;
    let mut connection = postgres_connection::open(&database, false).await?;
    let Some(row) = connection
        .query_opt(
            "SELECT id FROM zulip.zerver_realm WHERE string_id=$1 AND NOT deactivated
         AND NOT require_unique_names",
            &[&realm],
        )
        .await?
    else {
        return Err("LDAP profile synchronization requires an active organization without unique name enforcement".into());
    };
    let realm_id: i32 = row.try_get(0)?;
    let mut last_id = 0i32;
    let mut updated = 0usize;
    loop {
        let profiles = connection.query(
            "SELECT account.id, account.delivery_email, account.full_name, external.external_auth_id
             FROM zulip.zerver_userprofile account
             LEFT JOIN zulip.zerver_externalauthid external ON account.id=external.user_id
                 AND account.realm_id=external.realm_id AND external.external_auth_method_name='ldap'
             WHERE account.realm_id=$1 AND account.id>$2
               AND account.is_active AND NOT account.is_bot AND NOT account.is_mirror_dummy AND NOT account.is_deleted
             ORDER BY account.id LIMIT 100",
            &[&realm_id, &last_id],
        ).await?;
        if profiles.is_empty() {
            return Ok(updated);
        }
        for profile in profiles {
            let id: i32 = profile.try_get("id")?;
            last_id = id;
            let email: &str = profile.try_get("delivery_email")?;
            let old_name: &str = profile.try_get("full_name")?;
            let linked: Option<&str> = profile.try_get("external_auth_id")?;
            let Some(name) = directory
                .profile_full_name(email, linked)
                .await
                .map_err(|_| "LDAP directory profile lookup failed")?
            else {
                continue;
            };
            let Some(name) =
                supported_name(&name).filter(|name| !name.is_empty() && *name != old_name)
            else {
                continue;
            };
            let transaction = connection.transaction().await?;
            let Some(profile) = transaction.query_opt(
                "SELECT u.id,u.full_name,u.email,u.delivery_email,u.api_key,u.is_bot,u.is_active,
                    EXISTS(SELECT 1 FROM zulip.zerver_namedusergroup group_policy
                     WHERE group_policy.usergroup_ptr_id=r.can_access_all_users_group_id
                     AND group_policy.realm_id=r.id AND group_policy.is_system_group
                     AND group_policy.name='role:everyone') AS public_profiles
                 FROM zulip.zerver_userprofile u JOIN zulip.zerver_realm r ON r.id=u.realm_id
                 LEFT JOIN zulip.zerver_externalauthid external ON u.id=external.user_id
                     AND r.id=external.realm_id AND external.external_auth_method_name='ldap'
                 WHERE u.id=$1 AND r.id=$2 AND u.delivery_email=$3 AND u.full_name=$4
                   AND u.is_active AND NOT u.is_bot AND NOT u.is_mirror_dummy AND NOT u.is_deleted
                   AND NOT r.deactivated AND NOT r.require_unique_names
                   AND external.external_auth_id IS NOT DISTINCT FROM $5::text
                 FOR NO KEY UPDATE OF u",
                &[&id, &realm_id, &email, &old_name, &linked],
            ).await? else {
                continue;
            };
            let (cache, recipients, event) =
                write_name(&transaction, &profile, realm_id, None, name).await?;
            cache.invalidate(cache_manifest).await?;
            transaction.commit().await?;
            cache.invalidate(cache_manifest).await?;
            activity
                .notify_event(realm_id, &recipients, event)
                .await
                .map_err(|error| error.to_string())?;
            updated += 1;
        }
    }
}
