use std::{
    io::{self, Read},
    sync::Arc,
};

use axum::{
    body::Bytes,
    extract::Request,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio_postgres::{Error, Transaction};

use super::{
    form::Form, local_images, local_storage::LocalStorage, own_profile::ProfileReadRehearsal,
    own_profile_presentation::AvatarUploadUrls, realm_write::RealmWrite,
    user_settings_write::UserCache, visible_target,
};

pub(super) const PATH: &str = "/api/v1/users/me/avatar";
pub(super) const SESSION_PATH: &str = "/json/users/me/avatar";

pub(super) struct Input {
    data: Bytes,
}

pub(super) struct Rendered {
    data: Bytes,
    small: Vec<u8>,
    medium: Vec<u8>,
}

pub(super) struct Prepared<'a> {
    pub transaction: Transaction<'a>,
    pub cache: UserCache,
    pub relative: String,
    pub url: String,
    pub recipients: Vec<i32>,
    pub event: Value,
    pub images: Rendered,
}

impl Input {
    pub(super) async fn from_multipart(
        request: Request,
        config: &local_images::Config,
    ) -> Option<(Self, Form)> {
        let (data, form) =
            local_images::read_image(request, config.max_file_bytes, &[], config.allow_jpeg)
                .await?;
        Some((Self { data }, form))
    }

    pub(super) async fn prepare<'tx>(
        &self,
        transaction: Transaction<'tx>,
        actor: i32,
        realm: i32,
        avatar: &ProfileReadRehearsal,
        disabled: bool,
        storage: Arc<LocalStorage>,
    ) -> Result<Option<Prepared<'tx>>, Error> {
        let write = RealmWrite::lock(transaction, actor, realm).await?;
        if !write.has_actor() || disabled && !write.is_administrator() {
            return Ok(None);
        }
        let tx = &write.transaction;
        let Some(row) = tx
            .query_opt(
                "SELECT u.email,u.delivery_email,u.api_key,u.avatar_version,
                    EXISTS(SELECT 1 FROM zulip.zerver_namedusergroup g
                       WHERE g.usergroup_ptr_id=r.can_access_all_users_group_id AND g.realm_id=r.id
                         AND g.is_system_group AND g.name='role:everyone') AS public_profiles
             FROM zulip.zerver_userprofile u JOIN zulip.zerver_realm r ON r.id=u.realm_id
             WHERE u.id=$1 AND r.id=$2 AND NOT u.is_bot AND (NOT r.avatar_changes_disabled OR $3)",
                &[&actor, &realm, &write.is_administrator()],
            )
            .await?
        else {
            return Ok(None);
        };
        let old: i16 = row.try_get("avatar_version")?;
        let Some(version) = old.checked_add(1) else {
            return Ok(None);
        };
        let Some(url) = AvatarUploadUrls::Local.stored(actor, realm, version, &avatar.storage_salt)
        else {
            return Ok(None);
        };
        let path = url
            .strip_prefix("/user_avatars/")
            .and_then(|s| s.strip_suffix(".png"))
            .expect("local avatar URL");
        let relative = path.to_owned();
        let next = relative.clone();
        if !matches!(
            tokio::task::spawn_blocking(move || {
                ["original", "small", "medium"].iter().all(|kind| {
                    storage
                        .plan_delete(&image_path(&next, kind))
                        .is_ok_and(|entry| entry.is_missing())
                })
            })
            .await,
            Ok(true)
        ) {
            return Ok(None);
        }
        let Some(images) = Rendered::render(self.data.clone()).await else {
            return Ok(None);
        };
        let mut keys = UserCache::profile_keys(
            actor,
            realm,
            row.try_get("email")?,
            row.try_get("delivery_email")?,
            row.try_get("api_key")?,
        );
        keys.push(format!("realm_user_dicts:{realm}"));
        let recipients =
            visible_target::event_viewers(tx, realm, actor, row.try_get("public_profiles")?)
                .await?;
        tx.execute(
            "UPDATE zulip.zerver_userprofile SET avatar_source='U',avatar_version=$2 WHERE id=$1",
            &[&actor, &version],
        )
        .await?;
        tx.execute(
            "INSERT INTO zulip.zerver_realmauditlog
                (realm_id,acting_user_id,event_type,event_time,extra_data,backfilled,modified_user_id)
             VALUES ($1,$2,123,clock_timestamp(),'{\"avatar_source\":\"U\"}'::jsonb,false,$2)",
            &[&realm,&actor],
        ).await?;
        let event = json!({"type":"realm_user","op":"update","person":{
            "user_id":actor,"avatar_version":version,"avatar_source":"U","avatar_url":url,
            "avatar_url_medium":format!("/user_avatars/{relative}-medium.png"),
        }});
        Ok(Some(Prepared {
            transaction: write.transaction,
            cache: UserCache::from_keys(keys),
            relative,
            url,
            recipients,
            event,
            images,
        }))
    }
}

impl Rendered {
    pub(super) async fn render(data: Bytes) -> Option<Self> {
        tokio::task::spawn_blocking(move || {
            let [small, medium] = local_images::render_upload(
                &data,
                [
                    local_images::Shape::Square(100),
                    local_images::Shape::Square(500),
                ],
            )?;
            Some(Self {
                data,
                small,
                medium,
            })
        })
        .await
        .ok()
        .flatten()
    }

    pub(super) async fn save(self, storage: Arc<LocalStorage>, relative: &str) -> io::Result<()> {
        self.save_with_reuse(storage, relative, false).await
    }

    pub(super) async fn save_with_reuse(
        self,
        storage: Arc<LocalStorage>,
        relative: &str,
        reuse_identical: bool,
    ) -> io::Result<()> {
        save_images(
            storage,
            relative.to_owned(),
            [
                ("original", self.data),
                ("small", self.small.into()),
                ("medium", self.medium.into()),
            ],
            reuse_identical,
        )
        .await
    }
}

pub(super) async fn save_images<const N: usize>(
    storage: Arc<LocalStorage>,
    relative: String,
    images: [(&'static str, Bytes); N],
    reuse_identical: bool,
) -> io::Result<()> {
    tokio::task::spawn_blocking(move || {
        let mut created: Vec<String> = Vec::new();
        for (kind, data) in images {
            let path = image_path(&relative, kind);
            if let Err(error) = storage.create_file(&path, &data) {
                if reuse_identical && error.kind() == io::ErrorKind::AlreadyExists {
                    let mut existing = Vec::new();
                    if storage
                        .open_file(&path)
                        .and_then(|file| {
                            file.take(data.len() as u64 + 1).read_to_end(&mut existing)
                        })
                        .is_ok()
                        && existing.as_slice() == data.as_ref()
                    {
                        continue;
                    }
                }
                for written in created {
                    if let Err(error) = storage
                        .plan_delete(&written)
                        .and_then(|entry| entry.remove())
                    {
                        eprintln!("Could not remove an incomplete avatar upload: {error}");
                    }
                }
                return Err(error);
            }
            created.push(path);
        }
        Ok(())
    })
    .await?
}

fn image_path(relative: &str, kind: &str) -> String {
    let suffix = match kind {
        "small" => ".png",
        "medium" => "-medium.png",
        _ => ".original",
    };
    format!("{relative}{suffix}")
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_avatar_upload_web"
    } else {
        "@zulip_django_avatar_upload_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}
