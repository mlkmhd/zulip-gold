//! Synchronize configured directory profile data for existing native accounts.

use std::{error::Error, path::Path};

use tokio_postgres::{Row, Transaction};

use crate::postgres_connection;

use super::{
    ActivityConfig, ScheduledWriteConfig,
    activity::ActivityPublisher,
    browser_ldap::Directory,
    locale::Locales,
    scim_reads::{
        user_custom_write::{Replacement, display_changes},
        user_notice::{Notification, ProfileNotice, localized_changes},
    },
    user_name_write::{supported_name, write_name},
    user_settings_write::UserCache,
    visible_target,
};

type WorkerError = Box<dyn Error + Send + Sync>;

pub struct CustomFields<'a> {
    pub settings: &'a ScheduledWriteConfig,
    pub locales: &'a Path,
    pub notification_bot: &'a str,
}

enum DirectoryUpdate<'a> {
    Name(String),
    Fields(Vec<(&'a str, String)>),
}

pub async fn synchronize(
    dsn: &str,
    realm: &str,
    policy: &Path,
    cache_manifest: &Path,
    broker: ActivityConfig<'_>,
    custom: Option<CustomFields<'_>>,
) -> Result<usize, WorkerError> {
    let directory = Directory::load(policy, realm).map_err(|error| error.to_string())?;
    if custom.is_none() && !directory.maps_full_name() {
        return Err(
            "Configure full_name_attribute in the LDAP policy before synchronizing profile names"
                .into(),
        );
    }
    if custom.is_some() && !directory.maps_custom_profile_fields() {
        return Err("Configure custom_profile_fields in the LDAP policy before synchronizing profile fields".into());
    }
    let locales = custom
        .as_ref()
        .map(|settings| Locales::load(settings.locales))
        .transpose()
        .map_err(|error| error.to_string())?;
    let database = postgres_connection::local_config(dsn, "native LDAP profile synchronization")
        .map_err(|error| error.to_string())?;
    let activity =
        ActivityPublisher::connect(broker, true, false, false, None, None, (false, false))
            .await
            .map_err(|error| error.to_string())?;
    let mut connection = postgres_connection::open(&database, false).await?;
    let Some(row) = connection
        .query_opt(
            "SELECT id FROM zulip.zerver_realm WHERE string_id=$1 AND NOT deactivated
         AND ($2 OR NOT require_unique_names)",
            &[&realm, &custom.is_some()],
        )
        .await?
    else {
        let error = if custom.is_some() {
            "LDAP profile field synchronization requires an active organization"
        } else {
            "LDAP profile synchronization requires an active organization without unique name enforcement"
        };
        return Err(error.into());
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
            let update = if custom.is_some() {
                let values = directory
                    .custom_profile_fields(email, linked)
                    .await
                    .map_err(|_| "LDAP directory profile lookup failed")?;
                if values.is_empty() {
                    continue;
                }
                DirectoryUpdate::Fields(values)
            } else {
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
                DirectoryUpdate::Name(name.to_owned())
            };
            let transaction = connection.transaction().await?;
            let Some(profile) = transaction.query_opt(
                "SELECT u.id,u.full_name,u.email,u.delivery_email,u.api_key,u.is_bot,u.is_active,u.default_language,
                    EXISTS(SELECT 1 FROM zulip.zerver_namedusergroup group_policy
                     WHERE group_policy.usergroup_ptr_id=r.can_access_all_users_group_id
                     AND group_policy.realm_id=r.id AND group_policy.is_system_group
                     AND group_policy.name='role:everyone') AS public_profiles
                 FROM zulip.zerver_userprofile u JOIN zulip.zerver_realm r ON r.id=u.realm_id
                 LEFT JOIN zulip.zerver_externalauthid external ON u.id=external.user_id
                     AND r.id=external.realm_id AND external.external_auth_method_name='ldap'
                 WHERE u.id=$1 AND r.id=$2 AND u.delivery_email=$3 AND u.full_name=$4
                   AND u.is_active AND NOT u.is_bot AND NOT u.is_mirror_dummy AND NOT u.is_deleted
                   AND NOT r.deactivated AND ($6 OR NOT r.require_unique_names)
                   AND external.external_auth_id IS NOT DISTINCT FROM $5::text
                 FOR NO KEY UPDATE OF u",
                &[&id, &realm_id, &email, &old_name, &linked, &custom.is_some()],
            ).await? else {
                continue;
            };
            let (transaction, cache, mut notices) = match update {
                DirectoryUpdate::Name(name) => {
                    let (cache, recipients, event) =
                        write_name(&transaction, &profile, realm_id, None, &name).await?;
                    (
                        transaction,
                        cache,
                        vec![Notification::Event(recipients, event)],
                    )
                }
                DirectoryUpdate::Fields(values) => {
                    let settings = custom.as_ref().expect("configured field synchronization");
                    let locales = locales.as_ref().expect("loaded profile locales");
                    let Some(update) =
                        prepare_fields(transaction, &profile, realm_id, values, settings, locales)
                            .await?
                    else {
                        continue;
                    };
                    update
                }
            };
            let mut queues = Vec::with_capacity(notices.len());
            for notice in &mut notices {
                let recipients = activity
                    .notification_queues(realm_id, notice.recipients())
                    .await
                    .ok_or("Could not find recipients for the directory profile change")?;
                queues.push(recipients);
                notice.warm().await;
            }
            cache.invalidate(cache_manifest).await?;
            transaction.commit().await?;
            cache.invalidate(cache_manifest).await?;
            for (notice, recipients) in notices.into_iter().zip(queues) {
                notice.publish(&activity, recipients).await?;
            }
            updated += 1;
        }
    }
}

type PreparedFields<'tx, 'settings> = (Transaction<'tx>, UserCache, Vec<Notification<'settings>>);

async fn prepare_fields<'tx, 'settings>(
    transaction: Transaction<'tx>,
    profile: &Row,
    realm: i32,
    values: Vec<(&str, String)>,
    settings: &CustomFields<'settings>,
    locales: &Locales,
) -> Result<Option<PreparedFields<'tx, 'settings>>, WorkerError> {
    let id: i32 = profile.try_get("id")?;
    let mut updates = Vec::with_capacity(values.len());
    for (field, value) in values {
        let Some(update) =
            Replacement::prepare_mapped(&transaction, realm, Some(id), field, &value).await?
        else {
            eprintln!("Invalid mapped directory profile field for user {id}");
            return Ok(None);
        };
        if update.changed() {
            updates.push(update);
        }
    }
    if updates.is_empty() {
        return Ok(None);
    }
    let recipients =
        visible_target::event_viewers(&transaction, realm, id, profile.try_get("public_profiles")?)
            .await?;
    let origin = settings
        .settings
        .realm_urls
        .get(&realm)
        .ok_or("Missing organization URL for profile notices")?;
    let content = localized_changes(
        locales,
        profile.try_get("default_language")?,
        display_changes(&updates),
    )
    .ok_or("Could not localize the directory profile change")?;
    let notice = ProfileNotice::prepare_for_realm(
        &transaction,
        (realm, origin),
        settings.settings,
        Some(settings.notification_bot),
        id,
        content,
    )
    .await?
    .ok_or("Could not prepare the directory profile notification")?;
    let mut notifications = Vec::with_capacity(updates.len() + 1);
    for update in updates {
        let event = update
            .store(&transaction, id)
            .await?
            .ok_or("Directory profile field changed during synchronization")?;
        notifications.push(Notification::Event(recipients.clone(), event));
    }
    let (transaction, notification) = notice
        .stage(transaction, realm, settings.settings)
        .await?
        .ok_or("Could not save the directory profile notification")?;
    notifications.push(notification);
    let cache = UserCache::from_keys(UserCache::profile_keys(
        id,
        realm,
        profile.try_get("email")?,
        profile.try_get("delivery_email")?,
        profile.try_get("api_key")?,
    ));
    Ok(Some((transaction, cache, notifications)))
}
