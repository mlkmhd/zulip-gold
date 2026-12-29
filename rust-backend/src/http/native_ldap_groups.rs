//! Reconcile directory-managed named groups for existing accounts.

use std::{collections::BTreeSet, error::Error, path::Path};

use serde_json::Value;
use tokio_postgres::Transaction;

use crate::postgres_connection;

use super::{
    ActivityConfig,
    activity::ActivityPublisher,
    browser_ldap::Directory,
    group_create_write::{ManagedGroup, create_managed_group},
    group_membership_write::{change_direct_members, has_billing_or_metadata_effects},
};

type WorkerError = Box<dyn Error + Send + Sync>;

pub async fn synchronize(
    dsn: &str,
    subdomain: &str,
    policy: &Path,
    broker: ActivityConfig<'_>,
) -> Result<usize, WorkerError> {
    let directory = Directory::load(policy, subdomain).map_err(|error| error.to_string())?;
    let names: Vec<_> = directory
        .synchronized_group_names()
        .ok_or("Configure groups in the LDAP policy before synchronizing memberships")?
        .iter()
        .map(String::as_str)
        .collect();
    let config = postgres_connection::local_config(dsn, "native LDAP group synchronization")
        .map_err(|error| error.to_string())?;
    let mut database = postgres_connection::open(&config, false).await?;
    let realm: i32 = database
        .query_opt(
            "SELECT id FROM zulip.zerver_realm WHERE string_id=$1 AND NOT deactivated",
            &[&subdomain],
        )
        .await?
        .ok_or("LDAP group synchronization requires an active organization")?
        .try_get(0)?;
    let activity =
        ActivityPublisher::connect(broker, true, false, false, None, None, (false, false))
            .await
            .map_err(|error| error.to_string())?;
    let mut updated = 0;
    let mut cursor = 0i32;
    loop {
        let profiles = database
            .query(
                "SELECT u.id, u.delivery_email, external.external_auth_id
                 FROM zulip.zerver_userprofile u
                 LEFT JOIN zulip.zerver_externalauthid external ON u.id=external.user_id
                     AND u.realm_id=external.realm_id AND external.external_auth_method_name='ldap'
                 WHERE u.realm_id=$1 AND u.id>$2
                   AND u.is_active AND NOT u.is_bot AND NOT u.is_mirror_dummy AND NOT u.is_deleted
                 ORDER BY u.id LIMIT 100",
                &[&realm, &cursor],
            )
            .await?;
        if profiles.is_empty() {
            return Ok(updated);
        }
        for profile in profiles {
            let user: i32 = profile.try_get("id")?;
            cursor = user;
            let email: &str = profile.try_get("delivery_email")?;
            let linked: Option<&str> = profile.try_get("external_auth_id")?;
            let Some(intended) = directory.profile_groups(email, linked).await? else {
                continue;
            };
            let transaction = database.transaction().await?;
            let Some(organization) = transaction
                .query_opt(
                    "SELECT workplace_users_group_id FROM zulip.zerver_realm
                     WHERE id=$1 AND string_id=$2 AND NOT deactivated
                     FOR NO KEY UPDATE",
                    &[&realm, &subdomain],
                )
                .await?
            else {
                return Err("Organization changed during LDAP group synchronization".into());
            };
            let workplace: i64 = organization.try_get(0)?;
            let account = transaction
                .query_opt(
                    "SELECT u.id FROM zulip.zerver_userprofile u
                     LEFT JOIN zulip.zerver_externalauthid external ON u.id=external.user_id
                         AND u.realm_id=external.realm_id AND external.external_auth_method_name='ldap'
                     WHERE u.id=$1 AND u.realm_id=$2 AND u.delivery_email=$3
                       AND u.is_active AND NOT u.is_bot AND NOT u.is_mirror_dummy AND NOT u.is_deleted
                       AND external.external_auth_id IS NOT DISTINCT FROM $4::text
                     FOR NO KEY UPDATE OF u",
                    &[&user, &realm, &email, &linked],
                )
                .await?;
            if account.is_none() {
                continue;
            }
            let (count, events) =
                synchronize_profile(&transaction, realm, workplace, user, &names, intended).await?;
            if events.is_empty() {
                continue;
            }
            let recipients: Vec<i32> = transaction
                .query(
                    "SELECT id FROM zulip.zerver_userprofile WHERE realm_id=$1 AND is_active ORDER BY id",
                    &[&realm],
                )
                .await?
                .iter()
                .map(|row| row.try_get(0))
                .collect::<Result<_, _>>()?;
            let queues = activity
                .notification_queues(realm, &recipients)
                .await
                .ok_or("Could not find recipients for the LDAP group change")?;
            transaction.commit().await?;
            for event in events {
                activity.notify_queues(queues.clone(), event).await?;
            }
            updated += count;
        }
    }
}

async fn synchronize_profile(
    transaction: &Transaction<'_>,
    realm: i32,
    workplace: i64,
    user: i32,
    names: &[&str],
    mut intended: BTreeSet<String>,
) -> Result<(usize, Vec<Value>), WorkerError> {
    let groups = transaction
        .query(
            "SELECT named.usergroup_ptr_id, named.name, named.is_system_group, named.deactivated
             FROM zulip.zerver_namedusergroup named
             JOIN zulip.zerver_usergroup base ON base.id=named.usergroup_ptr_id AND base.realm_id=named.realm_id
             WHERE named.realm_id=$1 AND named.name=ANY($2)
             ORDER BY named.usergroup_ptr_id FOR UPDATE OF named, base",
            &[&realm, &names],
        )
        .await?;
    let mut count = 0;
    let mut events = Vec::new();
    for group in groups {
        let wanted = intended.remove(group.try_get::<_, &str>("name")?);
        if group.try_get::<_, bool>("is_system_group")?
            || group.try_get::<_, bool>("deactivated")?
        {
            continue;
        }
        let id: i64 = group.try_get("usergroup_ptr_id")?;
        let member = transaction
            .query_opt(
                "SELECT 1 FROM zulip.zerver_usergroupmembership WHERE user_group_id=$1 AND user_profile_id=$2",
                &[&id, &user],
            )
            .await?
            .is_some();
        if wanted == member {
            continue;
        }
        if has_billing_or_metadata_effects(transaction, id, workplace, realm).await? {
            eprintln!(
                "LDAP group {id} in organization {realm} requires billing or channel metadata updates"
            );
            continue;
        }
        events.push(change_direct_members(transaction, realm, id, None, &[user], wanted).await?);
        count += 1;
    }
    if !intended.is_empty() {
        let permissions = transaction
            .query_one(
                "SELECT nobody.usergroup_ptr_id, everyone.usergroup_ptr_id, owners.usergroup_ptr_id
                 FROM zulip.zerver_namedusergroup nobody
                 JOIN zulip.zerver_namedusergroup everyone USING (realm_id)
                 JOIN zulip.zerver_namedusergroup owners USING (realm_id)
                 WHERE nobody.realm_id=$1 AND nobody.name='role:nobody'
                   AND everyone.name='role:everyone' AND owners.name='role:owners'
                   AND nobody.is_system_group AND everyone.is_system_group AND owners.is_system_group
                   AND NOT nobody.deactivated AND NOT everyone.deactivated AND NOT owners.deactivated",
                &[&realm],
            )
            .await?;
        for name in intended {
            let group = ManagedGroup {
                name: &name,
                description: "",
                members: &[],
                nobody: permissions.try_get(0)?,
                everyone: permissions.try_get(1)?,
                managers: permissions.try_get(2)?,
            };
            let Some((id, event)) = create_managed_group(transaction, realm, group).await? else {
                return Err("A group was created concurrently during LDAP synchronization".into());
            };
            events.push(event);
            events.push(change_direct_members(transaction, realm, id, None, &[user], true).await?);
            count += 1;
        }
    }
    Ok((count, events))
}
