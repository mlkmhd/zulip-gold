use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::Path;

use _zulip_backend::{
    avatar_storage,
    local_image_resize::{Shape, render_first_frame},
};
use serde::{Deserialize, Deserializer, de::DeserializeOwned};
use serde_json::{Map, Value};

use super::{
    Result, import_directory::ImportDirectory, local_files, realm, realm_media::read_salt,
    reserve_realm_id, table_export::read_query,
};

#[derive(Deserialize)]
struct Record {
    realm_id: i32,
    path: String,
    bucket: Option<String>,
}

#[derive(Deserialize)]
struct Avatar {
    #[serde(flatten)]
    file: Record,
    user_profile_id: i32,
    avatar_version: i16,
    #[serde(default, deserialize_with = "avatar_size")]
    size: Option<u64>,
}

fn avatar_size<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<u64>, D::Error> {
    match Value::deserialize(deserializer)? {
        Value::Null => Ok(None),
        Value::String(size) if size.is_empty() => Ok(None),
        size => size.as_u64().map(Some).ok_or_else(|| {
            serde::de::Error::custom("Expected an avatar size in bytes or an empty size")
        }),
    }
}

pub(super) struct Media {
    pub(super) storage: ImportDirectory,
    pub(super) user_ids: BTreeMap<i32, i32>,
}

impl Media {
    pub(super) fn stage(
        database: &str,
        directory: &Path,
        data: &Map<String, Value>,
        source_realm: i64,
        realm_id: &mut Option<i32>,
        destination: Option<(&Path, &Path)>,
    ) -> Result<Option<Self>> {
        let source_realm = i32::try_from(source_realm)?;
        let realm_settings = data["zerver_realm"]
            .get(0)
            .ok_or("Missing organization settings")?;
        let mut users = BTreeMap::new();
        for row in rows(data, "zerver_userprofile")? {
            if row["avatar_source"] == "U" {
                let (Some(id), Some(version)) =
                    (row["id"].as_i64(), row["avatar_version"].as_i64())
                else {
                    return Err("Missing ID or avatar version for uploaded avatar".into());
                };
                if users
                    .insert(i32::try_from(id)?, i16::try_from(version)?)
                    .is_some()
                {
                    return Err("Duplicate avatar owner profile".into());
                }
            }
        }
        let external_bots: BTreeSet<i32> = data
            .get("zerver_userprofile_crossrealm")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|row| row["id"].as_i64().and_then(|id| i32::try_from(id).ok()))
            .collect();
        let mut emojis = BTreeMap::new();
        for row in rows(data, "zerver_realmemoji")? {
            if let Some(name) = row["file_name"].as_str() {
                local_files::check_component(name)?;
                emojis.insert(name, row["is_animated"] == true);
            } else if row["deactivated"] != true {
                return Err("Active custom emoji has no image filename".into());
            }
        }
        let required_icons: Vec<&str> = [
            ("icon_source", "icon.png"),
            ("logo_source", "logo.png"),
            ("night_logo_source", "night_logo.png"),
        ]
        .into_iter()
        .filter_map(|(key, name)| (realm_settings[key] == "U").then_some(name))
        .collect();

        let mut avatars: Vec<Avatar> = read_records(directory, "avatars")?;
        let emoji_files: Vec<Record> = read_records(directory, "emoji")?;
        let icons: Vec<Record> = read_records(directory, "realm_icons")?;
        // Cross-realm bot accounts and their avatars belong to the destination server.
        avatars.retain(|avatar| !external_bots.contains(&avatar.user_profile_id));
        if users.is_empty()
            && avatars.is_empty()
            && emojis.is_empty()
            && emoji_files.is_empty()
            && required_icons.is_empty()
            && icons.is_empty()
        {
            return Ok(None);
        }
        let (root, salt_file) = destination
            .ok_or("Provide LOCAL_AVATARS_DIR and AVATAR_SALT_FILE to import organization media")?;
        let realm_id = reserve_realm_id(database, realm_id)?;
        let storage = ImportDirectory::new(root, realm_id)?;
        let user_ids = allocate_users(database, &users.keys().copied().collect())?;
        if !users.is_empty() || !avatars.is_empty() {
            let salt = read_salt(salt_file)?;
            let source = local_files::open_root(&directory.join("avatars"))?;
            for avatar in avatars {
                let name = relative_file(&avatar.file, source_realm)?;
                local_files::check_component(name)?;
                let suffix = [".original", "-medium.png", ".png"]
                    .into_iter()
                    .find(|suffix| name.ends_with(suffix))
                    .or_else(|| {
                        (avatar.file.bucket.is_some()
                            && name.len() == 40
                            && name.bytes().all(|byte| byte.is_ascii_hexdigit()))
                        .then_some(".png")
                    })
                    .ok_or("Unsupported avatar file")?;
                let version = users
                    .get(&avatar.user_profile_id)
                    .ok_or("Avatar has no imported uploaded-avatar profile")?;
                if avatar.avatar_version != *version {
                    return Err("Avatar version does not match the profile".into());
                }
                let base = avatar_storage::base_path(
                    user_ids[&avatar.user_profile_id],
                    *version,
                    0,
                    &salt,
                );
                let (_, hash) = base
                    .split_once('/')
                    .expect("avatar base contains a realm component");
                let target = storage.path().join(format!("{hash}{suffix}"));
                let length = local_files::copy(&source, &avatar.file.path, &target)?.len();
                if length == 0 || avatar.size.is_some_and(|size| length != size) {
                    return Err("Avatar file size does not match its record".into());
                }
            }
            for (id, version) in users {
                let base = avatar_storage::base_path(user_ids[&id], version, 0, &salt);
                let (_, hash) = base
                    .split_once('/')
                    .expect("avatar base contains a realm component");
                let original = storage.path().join(format!("{hash}.original"));
                let small = storage.path().join(format!("{hash}.png"));
                let medium = storage.path().join(format!("{hash}-medium.png"));
                // Some legacy S3 exports skipped the optimized avatar object.
                if !original.is_file() {
                    return Err(format!("Missing original avatar for user {id}").into());
                }
                if !small.is_file() {
                    render_image(&original, &small, Shape::Square(100))?;
                }
                if !medium.is_file() {
                    render_image(&original, &medium, Shape::Square(500))?;
                }
            }
        }

        if !emoji_files.is_empty() {
            let source = local_files::open_root(&directory.join("emoji"))?;
            for emoji in emoji_files {
                let relative = relative_file(&emoji, source_realm)?;
                let name = relative
                    .strip_prefix("emoji/images/")
                    .ok_or("Invalid emoji path")?;
                local_files::check_component(name)?;
                if !(emojis.contains_key(name)
                    || name
                        .strip_suffix(".original")
                        .is_some_and(|name| emojis.contains_key(name)))
                {
                    return Err("Emoji image has no matching archive record".into());
                }
                local_files::copy(&source, &emoji.path, &storage.path().join(relative))?;
            }
        }
        for (name, animated) in emojis {
            let images = storage.path().join("emoji/images");
            let rendered = images.join(name);
            if !rendered.is_file() {
                return Err(format!("Missing emoji image {name:?}").into());
            }
            let original = images.join(format!("{name}.original"));
            if !original.is_file() {
                // Third-party exports can contain only the image downloaded from the source.
                fs::copy(&rendered, &original)?;
            }
            if animated {
                let stem = Path::new(name)
                    .file_stem()
                    .and_then(|name| name.to_str())
                    .ok_or("Invalid animated emoji filename")?;
                render_image(
                    &rendered,
                    &images.join("still").join(format!("{stem}.png")),
                    Shape::FitDown {
                        width: 64,
                        height: 64,
                    },
                )?;
            }
        }

        if !icons.is_empty() {
            let source = local_files::open_root(&directory.join("realm_icons"))?;
            for icon in icons {
                let name = relative_file(&icon, source_realm)?;
                let name = if icon.bucket.is_some() {
                    name.strip_prefix("realm/").unwrap_or(name)
                } else {
                    name
                };
                local_files::check_component(name)?;
                if !matches!(
                    name,
                    "icon.original"
                        | "icon.png"
                        | "logo.original"
                        | "logo.png"
                        | "night_logo.original"
                        | "night_logo.png"
                ) {
                    return Err(format!("Unsupported organization icon filename {name:?}").into());
                }
                local_files::copy(
                    &source,
                    &icon.path,
                    &storage.path().join("realm").join(name),
                )?;
            }
        }
        for name in required_icons {
            if !storage.path().join("realm").join(name).is_file() {
                return Err(format!("Missing uploaded organization image {name:?}").into());
            }
        }

        Ok(Some(Self { storage, user_ids }))
    }
}

fn rows<'a>(data: &'a Map<String, Value>, name: &str) -> Result<&'a [Value]> {
    match data.get(name) {
        Some(Value::Array(rows)) => Ok(rows),
        None if name == "zerver_realmemoji" => Ok(&[]),
        _ => Err(format!("Expected {name} records").into()),
    }
}

fn read_records<T: DeserializeOwned>(directory: &Path, category: &str) -> Result<Vec<T>> {
    let path = directory.join(category).join("records.json");
    if path.try_exists()? {
        realm::read_json(&path)
    } else {
        Ok(Vec::new())
    }
}

fn relative_file(record: &Record, source_realm: i32) -> Result<&str> {
    let (realm, path) = record
        .path
        .split_once('/')
        .ok_or("Expected a realm-relative media path")?;
    if record.realm_id != source_realm || realm.parse::<i32>()? != source_realm {
        return Err("Media record is outside the exported organization".into());
    }
    Ok(path)
}

pub(super) fn allocate_users(database: &str, users: &BTreeSet<i32>) -> Result<BTreeMap<i32, i32>> {
    if users.is_empty() {
        return Ok(BTreeMap::new());
    }
    let ids: Vec<i32> = read_query(
        database.into(),
        b"SELECT json_agg(nextval(pg_catalog.pg_get_serial_sequence('zulip.zerver_userprofile', 'id')))
          FROM generate_series(1, :'count'::int);",
        &[format!("--set=count={}", users.len())],
        |reader| Ok(serde_json::from_reader(reader)?),
    )?;
    if ids.len() != users.len() {
        return Err("PostgreSQL did not reserve the requested profile IDs".into());
    }
    Ok(users.iter().copied().zip(ids).collect())
}

fn render_image(source: &Path, target: &Path, shape: Shape) -> Result<()> {
    let data = fs::read(source)?;
    let image = render_first_frame(&data, shape).ok_or_else(|| {
        format!(
            "Cannot render archive image {} with libvips 42",
            source.display()
        )
    })?;
    fs::create_dir_all(target.parent().expect("image has a staging parent"))?;
    let mut output = local_files::new_file(target)?;
    output.write_all(&image)?;
    output.sync_all()?;
    Ok(())
}
