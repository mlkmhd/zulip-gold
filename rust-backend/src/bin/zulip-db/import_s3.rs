use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use _zulip_backend::avatar_storage;
use serde_json::{Map, Value};
use tempfile::TempDir;

use super::{
    Result, import_media::Media, import_uploads::Uploads, local_files, realm_media::read_salt, s3,
    table_export::read_query,
};

pub(super) struct Target {
    uploads: s3::Bucket,
    avatars: s3::Bucket,
    _directory: TempDir,
    pub(super) uploads_root: PathBuf,
    pub(super) avatars_root: PathBuf,
}

struct Object {
    key: String,
    path: PathBuf,
    owner: i32,
    content_type: String,
    avatar_version: Option<i16>,
}

#[derive(Clone, Copy)]
enum Bucket {
    Uploads,
    Avatars,
}

struct Published {
    bucket: Bucket,
    key: String,
    object: s3::Created,
}

pub(super) struct Publication<'a> {
    destination: &'a Target,
    published: Vec<Published>,
}

impl Target {
    pub(super) fn new(uploads: &str, avatars: &str) -> Result<Self> {
        let uploads = s3::Bucket::from_environment(uploads)?;
        let avatars = s3::Bucket::from_environment(avatars)?;
        let directory = tempfile::tempdir()?;
        let uploads_root = directory.path().join("uploads");
        let avatars_root = directory.path().join("avatars");
        fs::create_dir(&uploads_root)?;
        fs::create_dir(&avatars_root)?;
        Ok(Self {
            uploads,
            avatars,
            _directory: directory,
            uploads_root,
            avatars_root,
        })
    }

    pub(super) fn descriptions(&self, realm_id: i32) -> String {
        format!(
            "s3://{}/{realm_id}/, s3://{}/{realm_id}/",
            self.uploads.name, self.avatars.name,
        )
    }

    fn bucket(&self, bucket: Bucket) -> &s3::Bucket {
        match bucket {
            Bucket::Uploads => &self.uploads,
            Bucket::Avatars => &self.avatars,
        }
    }

    pub(super) fn publish(
        &self,
        context: &Context<'_>,
        uploads: Option<&Uploads>,
        media: Option<&Media>,
        salt_file: &Path,
    ) -> Result<Publication<'_>> {
        let mut grouped = Vec::new();
        if let Some(uploads) = uploads {
            grouped.push((Bucket::Uploads, attachment_objects(context, uploads)?));
        }
        if let Some(media) = media {
            grouped.push((
                Bucket::Avatars,
                media_objects(context, media, &read_salt(salt_file)?)?,
            ));
        }
        let mut publication = Publication {
            destination: self,
            published: Vec::new(),
        };
        for (bucket, objects) in grouped {
            for object in objects {
                let mut metadata = vec![
                    format!("Content-Type: {}", object.content_type),
                    format!("x-amz-meta-realm_id: {}", context.realm_id),
                    format!("x-amz-meta-user_profile_id: {}", object.owner),
                ];
                if let Some(version) = object.avatar_version {
                    metadata.push(format!("x-amz-meta-avatar_version: {version}"));
                    metadata.push("Cache-Control: public, max-age=31536000, immutable".into());
                }
                let s3 = self.bucket(bucket);
                match s3.create(&object.key, &object.path, &metadata) {
                    Ok(created) => publication.published.push(Published {
                        bucket,
                        key: object.key,
                        object: created,
                    }),
                    Err(error) => {
                        if let Err(cleanup) = publication.remove() {
                            return Err(format!("{error}; {cleanup}").into());
                        }
                        return Err(error);
                    }
                }
            }
        }
        Ok(publication)
    }
}

impl Publication<'_> {
    pub(super) fn remove(&self) -> Result<()> {
        let errors: Vec<_> = self
            .published
            .iter()
            .rev()
            .filter_map(|record| {
                let bucket = self.destination.bucket(record.bucket);
                bucket
                    .remove(&record.key, &record.object)
                    .err()
                    .map(|error| format!("s3://{}/{}: {error}", bucket.name, record.key))
            })
            .collect();
        if errors.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "Could not remove rejected import files: {}",
                errors.join(", ")
            )
            .into())
        }
    }
}

pub(super) struct Context<'a> {
    pub(super) realm_id: i32,
    data: &'a Map<String, Value>,
    local_profiles: &'a BTreeMap<i32, i32>,
    system_profiles: BTreeMap<i32, i32>,
}

impl<'a> Context<'a> {
    pub(super) fn new(
        database: &str,
        system_realm: &str,
        realm_id: i32,
        data: &'a Map<String, Value>,
        local_profiles: &'a BTreeMap<i32, i32>,
    ) -> Result<Self> {
        let system_users: BTreeMap<String, i32> = read_query(
            database.into(),
            b"SELECT coalesce(json_object_agg(lower(u.email), u.id), '{}'::json)
              FROM zulip.zerver_userprofile u
              JOIN zulip.zerver_realm r ON r.id = u.realm_id
              WHERE r.string_id = :'system_realm' AND u.is_bot
                AND lower(u.email) IN ('notification-bot@zulip.com', 'emailgateway@zulip.com', 'welcome-bot@zulip.com');",
            &[format!("--set=system_realm={system_realm}")],
            |reader| Ok(serde_json::from_reader(reader)?),
        )?;
        let mut system_profiles = BTreeMap::new();
        for row in rows(data, "zerver_userprofile_crossrealm") {
            let email = row["email"].as_str().ok_or("Missing system bot email")?;
            let old = profile_id(&row["id"])?;
            let new = *system_users
                .get(&email.to_lowercase())
                .ok_or("Missing destination system bot")?;
            if system_profiles.insert(old, new).is_some() || local_profiles.contains_key(&old) {
                return Err("Duplicate archived system bot ID".into());
            }
        }
        Ok(Self {
            realm_id,
            data,
            local_profiles,
            system_profiles,
        })
    }

    fn owner(&self, id: &Value) -> Result<i32> {
        let id = profile_id(id)?;
        self.local_profiles
            .get(&id)
            .or_else(|| self.system_profiles.get(&id))
            .copied()
            .ok_or_else(|| format!("No imported upload owner for profile {id}").into())
    }

    fn default_owner(&self) -> Result<i32> {
        let users = rows(self.data, "zerver_userprofile");
        let user = users
            .iter()
            .find(|row| row["role"] == 100)
            .or_else(|| users.first())
            .ok_or("Missing imported organization image owner")?;
        self.owner(&user["id"])
    }
}

fn rows<'a>(data: &'a Map<String, Value>, name: &str) -> &'a [Value] {
    data.get(name)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

pub(super) fn profile_id(value: &Value) -> Result<i32> {
    let id = value
        .as_i64()
        .filter(|id| *id > 0)
        .ok_or("Expected a positive profile ID")?;
    Ok(i32::try_from(id)?)
}

fn attachment_objects(context: &Context<'_>, uploads: &Uploads) -> Result<Vec<Object>> {
    let scope = format!("{}/", context.realm_id);
    uploads
        .rows
        .iter()
        .map(|row| {
            let key = row["path_id"]
                .as_str()
                .ok_or("Missing imported attachment path")?;
            let relative = key
                .strip_prefix(&scope)
                .ok_or("Attachment is outside the destination organization")?;
            Ok(Object {
                key: key.to_owned(),
                path: uploads.storage.path().join(relative),
                owner: context.owner(&row["owner"])?,
                content_type: row["content_type"]
                    .as_str()
                    .filter(|value| !value.is_empty())
                    .unwrap_or("application/octet-stream")
                    .to_owned(),
                avatar_version: None,
            })
        })
        .collect()
}

fn media_objects(context: &Context<'_>, media: &Media, salt: &str) -> Result<Vec<Object>> {
    let mut objects = Vec::new();
    for row in rows(context.data, "zerver_userprofile") {
        if row["avatar_source"] == "U" {
            let owner = context.owner(&row["id"])?;
            let version = row["avatar_version"]
                .as_i64()
                .ok_or("Missing imported avatar version")?;
            let version = i16::try_from(version)?;
            let key = avatar_storage::base_path(owner, version, context.realm_id, salt);
            let (_, base) = key.split_once('/').expect("avatar key has a realm prefix");
            for suffix in [".original", ".png", "-medium.png"] {
                push_media(
                    &mut objects,
                    context,
                    media,
                    format!("{base}{suffix}"),
                    owner,
                    Some(version),
                )?;
            }
        }
    }
    for row in rows(context.data, "zerver_realmemoji") {
        let Some(name) = row["file_name"].as_str() else {
            continue;
        };
        local_files::check_component(name)?;
        let owner = if row["author"].is_null() {
            context.default_owner()?
        } else {
            context.owner(&row["author"])?
        };
        for relative in [
            format!("emoji/images/{name}"),
            format!("emoji/images/{name}.original"),
        ] {
            push_media(&mut objects, context, media, relative, owner, None)?;
        }
        if row["is_animated"] == true {
            let stem = Path::new(name)
                .file_stem()
                .and_then(|name| name.to_str())
                .ok_or("Invalid emoji filename")?;
            push_media(
                &mut objects,
                context,
                media,
                format!("emoji/images/still/{stem}.png"),
                owner,
                None,
            )?;
        }
    }
    let directory = media.storage.path().join("realm");
    if directory.is_dir() {
        let owner = context.default_owner()?;
        for entry in directory.read_dir()? {
            let entry = entry?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| "Expected a UTF-8 organization image name")?;
            local_files::check_component(&name)?;
            push_media(
                &mut objects,
                context,
                media,
                format!("realm/{name}"),
                owner,
                None,
            )?;
        }
    }
    Ok(objects)
}

fn push_media(
    objects: &mut Vec<Object>,
    context: &Context<'_>,
    media: &Media,
    relative: String,
    owner: i32,
    avatar_version: Option<i16>,
) -> Result<()> {
    let path = media.storage.path().join(&relative);
    if !path.is_file() {
        return Err(format!("Missing staged organization media {relative:?}").into());
    }
    let extension = path.extension().and_then(|extension| extension.to_str());
    let content_type = match extension {
        Some("png") => "image/png",
        Some("gif") => "image/gif",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        _ => "application/octet-stream",
    };
    objects.push(Object {
        key: format!("{}/{relative}", context.realm_id),
        path,
        owner,
        content_type: content_type.into(),
        avatar_version,
    });
    Ok(())
}
