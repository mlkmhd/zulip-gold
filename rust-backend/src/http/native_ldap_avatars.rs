//! Synchronize directory-managed avatars into the native local upload store.

use std::{error::Error, path::Path, sync::Arc};

use serde_json::json;
use sha2::{Digest, Sha256};

use crate::postgres_connection;

use super::{
    ActivityConfig,
    activity::ActivityPublisher,
    avatar_upload::Rendered,
    browser_ldap::Directory,
    local_images,
    own_profile::ProfileReadRehearsal,
    own_profile_presentation::{AvatarUploadUrls, append_hex},
    user_settings_write::UserCache,
    visible_target,
};

type WorkerError = Box<dyn Error + Send + Sync>;

pub async fn synchronize(
    dsn: &str,
    realm: &str,
    policy: &Path,
    cache_manifest: &Path,
    profile_directory: &Path,
    uploads: &Path,
    broker: ActivityConfig<'_>,
) -> Result<usize, WorkerError> {
    let directory = Directory::load(policy, realm).map_err(|error| error.to_string())?;
    if !directory.maps_avatar() {
        return Err("Configure avatar_attribute before synchronizing LDAP avatars".into());
    }
    let profile = ProfileReadRehearsal::from_pilot_directory(profile_directory)?;
    if profile.public_upload_root.is_some() {
        return Err("LDAP avatar synchronization requires local upload storage".into());
    }
    let images = local_images::Config::from_file(uploads)?;
    let database = postgres_connection::local_config(dsn, "native LDAP avatar synchronization")
        .map_err(|error| error.to_string())?;
    let mut connection = postgres_connection::open(&database, false).await?;
    let realm: i32 = connection
        .query_opt(
            "SELECT id FROM zulip.zerver_realm WHERE string_id=$1 AND NOT deactivated",
            &[&realm],
        )
        .await?
        .ok_or("LDAP avatar synchronization requires an active organization")?
        .try_get(0)?;
    let activity =
        ActivityPublisher::connect(broker, true, false, false, None, None, (false, false))
            .await
            .map_err(|error| error.to_string())?;
    let mut last_id = 0i32;
    let mut updated = 0usize;
    loop {
        let profiles = connection.query(
            "SELECT account.id,account.delivery_email,account.avatar_hash,external.external_auth_id
             FROM zulip.zerver_userprofile account
             LEFT JOIN zulip.zerver_externalauthid external ON external.user_id=account.id
                 AND external.realm_id=account.realm_id AND external.external_auth_method_name='ldap'
             WHERE account.realm_id=$1 AND account.id>$2 AND account.is_active AND NOT account.is_bot
                 AND NOT account.is_mirror_dummy AND NOT account.is_deleted
             ORDER BY account.id LIMIT 100",
            &[&realm, &last_id],
        ).await?;
        if profiles.is_empty() {
            return Ok(updated);
        }
        for candidate in profiles {
            let id: i32 = candidate.try_get("id")?;
            last_id = id;
            let email: &str = candidate.try_get("delivery_email")?;
            let linked: Option<&str> = candidate.try_get("external_auth_id")?;
            let previous_hash: Option<&str> = candidate.try_get("avatar_hash")?;
            let Some(data) = directory
                .profile_avatar(email, linked)
                .await
                .map_err(|_| "LDAP directory avatar lookup failed")?
                .filter(|data| data.len() <= images.max_file_bytes)
            else {
                continue;
            };
            let mut hash = String::with_capacity(64);
            append_hex(&mut hash, &Sha256::digest(&data));
            if previous_hash == Some(hash.as_str()) {
                continue;
            }
            let Some(rendered) = Rendered::render(data.into()).await else {
                eprintln!("Could not render the mapped directory avatar for user {id}");
                continue;
            };

            let tx = connection.transaction().await?;
            let Some(account) = tx.query_opt(
                "SELECT account.email,account.api_key,account.avatar_version,
                    EXISTS (SELECT FROM zulip.zerver_namedusergroup p
                        WHERE p.usergroup_ptr_id=r.can_access_all_users_group_id AND p.realm_id=r.id
                          AND p.is_system_group AND p.name='role:everyone') AS public_profiles
                 FROM zulip.zerver_userprofile account JOIN zulip.zerver_realm r ON r.id=account.realm_id
                 LEFT JOIN zulip.zerver_externalauthid external ON external.user_id=account.id
                     AND external.realm_id=r.id AND external.external_auth_method_name='ldap'
                 WHERE account.id=$1 AND r.id=$2 AND NOT r.deactivated AND account.is_active
                   AND NOT account.is_bot AND NOT account.is_mirror_dummy AND NOT account.is_deleted
                   AND account.delivery_email=$3 AND external.external_auth_id IS NOT DISTINCT FROM $4::text
                   AND account.avatar_hash IS NOT DISTINCT FROM $5::text
                 FOR NO KEY UPDATE OF account",
                &[&id, &realm, &email, &linked, &previous_hash],
            ).await? else {
                continue;
            };
            let previous: i16 = account.try_get("avatar_version")?;
            let version = previous.checked_add(1).ok_or("Avatar version exhausted")?;
            let url = AvatarUploadUrls::Local
                .stored(id, realm, version, &profile.storage_salt)
                .ok_or("Invalid native avatar path")?;
            let relative = url
                .strip_prefix("/user_avatars/")
                .and_then(|value| value.strip_suffix(".png"))
                .ok_or("Invalid native avatar URL")?;
            let recipients =
                visible_target::event_viewers(&tx, realm, id, account.try_get("public_profiles")?)
                    .await?;
            let queues = activity
                .notification_queues(realm, &recipients)
                .await
                .ok_or("Could not find recipients for directory avatar changes")?;
            let mut keys = UserCache::profile_keys(
                id,
                realm,
                account.try_get("email")?,
                email,
                account.try_get("api_key")?,
            );
            keys.push(format!("realm_user_dicts:{realm}"));
            let cache = UserCache::from_keys(keys);

            tx.execute(
                "UPDATE zulip.zerver_userprofile SET avatar_source='U',avatar_version=$2,avatar_hash=$3 WHERE id=$1",
                &[&id, &version, &hash],
            ).await?;
            tx.execute(
                "INSERT INTO zulip.zerver_realmauditlog
                    (realm_id,acting_user_id,event_type,event_time,extra_data,backfilled,modified_user_id)
                 VALUES ($1,NULL,123,clock_timestamp(),'{\"avatar_source\":\"U\"}'::jsonb,false,$2)",
                &[&realm, &id],
            ).await?;
            cache.invalidate(cache_manifest).await?;
            rendered
                .save_with_reuse(Arc::clone(&images.storage), relative, true)
                .await?;
            tx.commit().await?;
            cache.invalidate(cache_manifest).await?;
            activity.notify_queues(queues, json!({
                "type":"realm_user", "op":"update", "person":{
                    "user_id":id, "avatar_version":version, "avatar_source":"U", "avatar_url":url,
                    "avatar_url_medium":format!("/user_avatars/{relative}-medium.png"),
                }
            })).await?;
            updated += 1;
        }
    }
}
