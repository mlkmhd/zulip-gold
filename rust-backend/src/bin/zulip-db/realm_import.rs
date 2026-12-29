use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufWriter, Seek, Write};
use std::path::Path;
use std::{env, ffi::OsStr};

use _zulip_backend::{
    ArchiveMentions, ArchiveMessageOptions, ArchiveRenderedText, ArchiveWebLinks,
};
use serde_json::{Map, Value};

use super::{
    Result, check_status, first_realm, import_conversations,
    import_directory::ImportDirectory,
    import_media::{Media, allocate_users},
    import_s3, import_system_groups,
    import_uploads::Uploads,
    realm, run_sql_file,
    table_export::read_query,
    write_copy_line,
};

const IMPORT_SQL: &[u8] = include_bytes!("../../../sql/import_public_realm.sql");
const PRIVATE_TABLES: &[&str] = &[
    "zerver_alertword",
    "zerver_botconfigdata",
    "zerver_botstoragedata",
    "zerver_externalauthid",
    "zerver_muteduser",
    "zerver_navigationview",
    "zerver_onboardingstep",
    "zerver_savedsnippet",
    "zerver_scheduledmessage",
    "zerver_service",
    "zerver_useractivity",
    "zerver_useractivityinterval",
    "zerver_userstatus",
    "zerver_usertopic",
];

pub(super) fn import(
    database: &str,
    subdomain: &str,
    directory: &Path,
    allow_private: bool,
    destination: Location<'_>,
) -> Result<()> {
    if subdomain.len() < 3
        || subdomain.len() > 40
        || subdomain.starts_with('-')
        || subdomain.ends_with('-')
        || !subdomain
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
    {
        return Err(
            "Expected a lowercase destination organization subdomain of 3 to 40 characters".into(),
        );
    }
    let report = realm::validate_import(directory, realm::local_status(database)?)?;
    if report.import_source != "zulip" {
        return Err("Expected a Zulip organization archive".into());
    }
    let mut data = read_realm_tables(directory, allow_private)?;
    prepare_realm_settings(&mut data, report.realm_id)?;
    import_conversations::restore_recipient_links(&mut data)?;
    let created_system_groups = import_system_groups::prepare(&mut data, report.realm_id)?;
    let render_without_linkifiers = data
        .get("zerver_realmfilter")
        .is_none_or(|filters| filters.as_array().is_some_and(Vec::is_empty));
    restore_channel_descriptions(&mut data, render_without_linkifiers);
    let has_direct_groups = match data.get("zerver_huddle") {
        Some(Value::Array(rows)) => !rows.is_empty(),
        None => false,
        _ => return Err("Expected direct conversation records".into()),
    };
    if !allow_private && has_direct_groups {
        return Err("Public archives cannot import direct conversations".into());
    }
    let target;
    let (files, avatar_destination, s3) = match destination {
        Location::Local { files, avatars } => (files, avatars, None),
        Location::S3 {
            uploads,
            avatars,
            salt,
        } => {
            target = import_s3::Target::new(uploads, avatars)?;
            (
                Some(target.uploads_root.as_path()),
                Some((target.avatars_root.as_path(), salt)),
                Some((&target, salt)),
            )
        }
    };
    let mut realm_id = None;
    let uploads = Uploads::stage(
        database,
        directory,
        report.realm_id,
        files,
        &mut realm_id,
        allow_private,
    )?;
    let upload_rows = uploads.iter().flat_map(|uploads| &uploads.rows);
    let local_uploads: BTreeSet<&str> = upload_rows
        .clone()
        .filter_map(|row| row["source_path_id"].as_str())
        .collect();
    let local_text_uploads: BTreeSet<&str> = upload_rows
        .filter(|row| {
            matches!(
                row["content_type"].as_str(),
                Some("text/plain" | "text/markdown" | "text/csv")
            )
        })
        .filter_map(|row| row["source_path_id"].as_str())
        .collect();
    let archived_realm = &data["zerver_realm"][0];
    let code_language = archived_realm["default_code_block_language"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let senders = if render_without_linkifiers {
        archive_senders(&data)
    } else {
        BTreeMap::new()
    };
    let mentions = render_without_linkifiers.then(|| archive_mentions(&data));
    let render_options = render_without_linkifiers.then_some(ArchiveMessageOptions {
        local_uploads: Some(&local_uploads),
        local_text_uploads: Some(&local_text_uploads),
        code_language: &code_language,
        emoticon_translation: None,
        mentions: mentions.as_ref(),
        web_links: match (
            archived_realm["inline_url_embed_preview"].as_bool(),
            archived_realm["inline_image_preview"].as_bool(),
        ) {
            (Some(false), Some(false)) => ArchiveWebLinks::NoPreviews,
            (Some(false), _) => ArchiveWebLinks::ImagePreviews,
            _ => ArchiveWebLinks::CardPreviews,
        },
        allow_builtin_emoji: data
            .get("zerver_realmemoji")
            .is_none_or(|emoji| emoji.as_array().is_some_and(Vec::is_empty)),
    });
    if let Some(options) = render_options
        && let Some(scheduled) = data
            .get_mut("zerver_scheduledmessage")
            .and_then(Value::as_array_mut)
    {
        for row in scheduled.iter_mut().filter_map(Value::as_object_mut) {
            let options = message_render_options(row, options, &senders);
            render_message_if_missing(row, options, false);
        }
    }
    let media = Media::stage(
        database,
        directory,
        &data,
        report.realm_id,
        &mut realm_id,
        avatar_destination,
    )?;
    let system_realm =
        env::var("ZULIP_SYSTEM_BOT_REALM").unwrap_or_else(|_| "zulipinternal".into());
    let mut profile_ids = media
        .as_ref()
        .map(|media| media.user_ids.clone())
        .unwrap_or_default();
    if has_direct_groups || (s3.is_some() && realm_id.is_some()) {
        let mut missing = BTreeSet::new();
        let users = data["zerver_userprofile"]
            .as_array()
            .ok_or("Missing exported profiles")?;
        for user in users {
            let id = profile_id(&user["id"])?;
            if !profile_ids.contains_key(&id) {
                missing.insert(id);
            }
        }
        profile_ids.extend(allocate_users(database, &missing)?);
    }
    if has_direct_groups {
        let system_ids = system_profile_ids(database, &system_realm, &data, &profile_ids)?;
        import_conversations::rekey(&mut data, &profile_ids, &system_ids)?;
    }

    let mut sql = tempfile::tempfile()?;
    {
        let mut writer = BufWriter::new(&mut sql);
        writer.write_all(
            b"\\set VERBOSITY terse
CREATE TEMP TABLE zulip_import_settings (name text PRIMARY KEY, value text NOT NULL) ON COMMIT DROP;
COPY pg_temp.zulip_import_settings FROM STDIN;
",
        )?;
        write_copy_line(&mut writer, "subdomain", subdomain)?;
        write_copy_line(&mut writer, "system_realm", &system_realm)?;
        write_copy_line(&mut writer, "import_source", &report.import_source)?;
        write_copy_line(
            &mut writer,
            "created_system_groups",
            if created_system_groups {
                "true"
            } else {
                "false"
            },
        )?;
        write_copy_line(
            &mut writer,
            "backfill_account_audit",
            if data.contains_key("zerver_realmauditlog") {
                "false"
            } else {
                "true"
            },
        )?;
        write_copy_line(
            &mut writer,
            "allow_private",
            if allow_private { "true" } else { "false" },
        )?;
        if let Some(realm_id) = realm_id {
            write_copy_line(&mut writer, "reserved_realm_id", &realm_id.to_string())?;
        }
        writer.write_all(
            b"\\.
CREATE TEMP TABLE zulip_import_avatar_ids (old_id bigint PRIMARY KEY, new_id bigint NOT NULL) ON COMMIT DROP;
COPY pg_temp.zulip_import_avatar_ids FROM STDIN;
",
        )?;
        for (old, new) in &profile_ids {
            writeln!(writer, "{old}\t{new}")?;
        }
        writer.write_all(
            b"\\.
CREATE TEMP TABLE zulip_import_images (path_id text PRIMARY KEY, metadata jsonb NOT NULL) ON COMMIT DROP;
COPY pg_temp.zulip_import_images FROM STDIN;
",
        )?;
        if let Some(uploads) = &uploads {
            for (path, metadata) in &uploads.images {
                write_copy_line(&mut writer, path, &serde_json::to_string(metadata)?)?;
            }
        }
        writer.write_all(
            b"\\.
CREATE TEMP TABLE zulip_import_rows (name text NOT NULL, data jsonb NOT NULL) ON COMMIT DROP;
COPY pg_temp.zulip_import_rows FROM STDIN;
",
        )?;
        for (table, rows) in &data {
            let Value::Array(rows) = rows else {
                return Err(format!("Expected {table} records").into());
            };
            for row in rows {
                write_copy_line(&mut writer, table, &serde_json::to_string(row)?)?;
            }
        }
        let analytics = directory.join("analytics.json");
        match analytics.symlink_metadata() {
            Ok(_) => copy_tables(&mut writer, &analytics, None)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        if let Some(uploads) = &uploads {
            for row in &uploads.rows {
                write_copy_line(
                    &mut writer,
                    "zerver_attachment",
                    &serde_json::to_string(row)?,
                )?;
            }
        }
        for number in 1..=report.message_batches {
            copy_tables(
                &mut writer,
                &directory.join(format!("messages-{number:06}.json")),
                render_options.map(|options| (options, &senders)),
            )?;
        }
        writer.write_all(b"\\.\n")?;
        writer.write_all(IMPORT_SQL)?;
        writer.flush()?;
    }
    sql.rewind()?;
    if let Some((target, salt)) = s3
        && let Some(realm_id) = realm_id
    {
        let context =
            import_s3::Context::new(database, &system_realm, realm_id, &data, &profile_ids)?;
        let publication = target.publish(&context, uploads.as_ref(), media.as_ref(), salt)?;
        let status = run_sql_file(database, sql);
        match &status {
            Ok(status) if status.success() => (),
            Ok(status) if status.code() == Some(3) => publication.remove()?,
            _ => {
                return Err(format!(
                    "Import outcome could not be verified. Files are held in {}",
                    target.descriptions(realm_id),
                )
                .into());
            }
        }
        return check_status(OsStr::new("psql"), status?);
    }
    let mut published = Vec::new();
    for storage in uploads
        .iter()
        .map(|uploads| &uploads.storage)
        .chain(media.iter().map(|media| &media.storage))
    {
        if let Err(error) = storage.publish() {
            remove_published(&published)?;
            return Err(error);
        }
        published.push(storage);
    }
    // psql returns 3 for a script error with ON_ERROR_STOP. The transaction
    // is rolled back in that case. Preserve files if a connection failure
    // leaves the commit result unknown.
    let status = run_sql_file(database, sql);
    if !published.is_empty() {
        match &status {
            Ok(status) if status.success() => {}
            Ok(status) if status.code() == Some(3) => remove_published(&published)?,
            _ => {
                return Err(format!(
                    "Import outcome could not be verified. Files are held in {}",
                    published
                        .iter()
                        .map(|storage| storage.destination().display().to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
                .into());
            }
        }
    }
    check_status(OsStr::new("psql"), status?)
}

pub(super) enum Location<'a> {
    Local {
        files: Option<&'a Path>,
        avatars: Option<(&'a Path, &'a Path)>,
    },
    S3 {
        uploads: &'a str,
        avatars: &'a str,
        salt: &'a Path,
    },
}

fn remove_published(directories: &[&ImportDirectory]) -> Result<()> {
    let errors: Vec<_> = directories
        .iter()
        .filter_map(|directory| {
            directory
                .remove()
                .err()
                .map(|error| format!("{}: {error}", directory.destination().display()))
        })
        .collect();
    if !errors.is_empty() {
        return Err(format!(
            "Could not remove rejected import files: {}",
            errors.join(", ")
        )
        .into());
    }
    Ok(())
}

fn read_realm_tables(directory: &Path, allow_private: bool) -> Result<Map<String, Value>> {
    let mut data: Map<String, Value> = realm::read_json(&directory.join("realm.json"))?;
    data.remove("import_source");
    if !allow_private {
        for table in PRIVATE_TABLES {
            if let Some(value) = data.remove(*table)
                && value.as_array().is_none_or(|rows| !rows.is_empty())
            {
                return Err(format!("Public archives cannot import nonempty {table}").into());
            }
        }
    }
    let Some(Value::Array(dummies)) = data.remove("zerver_userprofile_mirrordummy") else {
        return Err("Expected mirror dummy profile records".into());
    };
    data.get_mut("zerver_userprofile")
        .and_then(Value::as_array_mut)
        .ok_or("Expected user profile records")?
        .extend(dummies);
    Ok(data)
}

fn prepare_realm_settings(data: &mut Map<String, Value>, realm_id: i64) -> Result<()> {
    const DEFAULTS: &str = "zerver_realmuserdefault";
    if data
        .get(DEFAULTS)
        .is_none_or(|rows| rows.as_array().is_some_and(Vec::is_empty))
    {
        data.insert(
            DEFAULTS.into(),
            Value::Array(vec![first_realm::imported_user_defaults(realm_id)?]),
        );
    }

    let archived_channels: BTreeSet<i64> = data
        .get("zerver_stream")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|channel| channel["deactivated"].as_bool() == Some(true))
        .filter_map(|channel| channel["id"].as_i64())
        .collect();
    let realm = data
        .get_mut("zerver_realm")
        .and_then(Value::as_array_mut)
        .and_then(|rows| rows.first_mut())
        .and_then(Value::as_object_mut)
        .ok_or("Expected an organization record")?;
    for setting in [
        "moderation_request_channel",
        "new_stream_announcements_stream",
        "signup_announcements_stream",
        "zulip_update_announcements_stream",
    ] {
        let database_field = format!("{setting}_id");
        let channel = realm.get(&database_field).or_else(|| realm.get(setting));
        if channel
            .and_then(Value::as_i64)
            .is_some_and(|id| archived_channels.contains(&id))
        {
            realm.insert(database_field, Value::Null);
        }
    }
    Ok(())
}

fn archive_mentions(data: &Map<String, Value>) -> ArchiveMentions {
    let mut mentions = ArchiveMentions::default();
    for user in data["zerver_userprofile"].as_array().into_iter().flatten() {
        if let (Ok(id), Some(name), Some(active)) = (
            profile_id(&user["id"]),
            user["full_name"].as_str(),
            user["is_active"].as_bool(),
        ) {
            mentions.add_user(id, name, active);
        }
    }
    mentions
}

struct ArchiveSender {
    emoticon_translation: Option<bool>,
    is_bot: bool,
}

fn archive_senders(data: &Map<String, Value>) -> BTreeMap<i32, ArchiveSender> {
    data["zerver_userprofile"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|user| {
            Some((
                profile_id(&user["id"]).ok()?,
                ArchiveSender {
                    emoticon_translation: user["translate_emoticons"].as_bool(),
                    is_bot: user["is_bot"].as_bool() == Some(true),
                },
            ))
        })
        .collect()
}

fn message_render_options<'a>(
    row: &Map<String, Value>,
    mut options: ArchiveMessageOptions<'a>,
    senders: &BTreeMap<i32, ArchiveSender>,
) -> ArchiveMessageOptions<'a> {
    if let Some(sender) = row
        .get("sender_id")
        .or_else(|| row.get("sender"))
        .and_then(|sender| profile_id(sender).ok())
        .and_then(|sender| senders.get(&sender))
    {
        options.emoticon_translation = sender.emoticon_translation;
        if sender.is_bot && matches!(options.web_links, ArchiveWebLinks::CardPreviews) {
            // Bot messages skip website cards. Inline media still receives a preview.
            options.web_links = ArchiveWebLinks::ImagePreviews;
        }
    }
    options
}

fn copy_tables(
    writer: &mut impl Write,
    path: &Path,
    render_options: Option<(ArchiveMessageOptions<'_>, &BTreeMap<i32, ArchiveSender>)>,
) -> Result<()> {
    let tables: BTreeMap<String, Vec<Map<String, Value>>> = realm::read_json(path)?;
    for (table, rows) in tables {
        for mut row in rows {
            if let Some((options, senders)) = render_options
                && table == "zerver_message"
            {
                let options = message_render_options(&row, options, senders);
                render_message_if_missing(&mut row, options, true);
            }
            write_copy_line(writer, &table, &serde_json::to_string(&row)?)?;
        }
    }
    Ok(())
}

fn render_message_if_missing(
    row: &mut Map<String, Value>,
    options: ArchiveMessageOptions<'_>,
    keep_version: bool,
) {
    if row
        .get("rendered_content")
        .is_some_and(|value| !value.is_null())
    {
        return;
    }
    let Some(content) = row.get("content").and_then(Value::as_str) else {
        return;
    };
    let Some(rendered) = plain_html(content)
        .map(|html| ArchiveRenderedText {
            html,
            has_link: false,
        })
        .or_else(|| _zulip_backend::render_archive_text(content, options))
    else {
        return;
    };
    row.insert("rendered_content".into(), rendered.html.into());
    row.insert("has_image".into(), false.into());
    row.insert("has_link".into(), rendered.has_link.into());
    if keep_version {
        // Match zerver.lib.markdown.version.
        row.insert("rendered_content_version".into(), 1.into());
    }
}

fn plain_html(content: &str) -> Option<String> {
    // Exclude markup, line breaks, domain names, and prefixes that could start a Markdown block.
    let text = content.strip_suffix('.').unwrap_or(content);
    if !text.starts_with(char::is_alphabetic)
        || text.ends_with(' ')
        || !text
            .chars()
            .all(|ch| ch.is_alphanumeric() || matches!(ch, ' ' | ',' | '!' | '?' | ';' | '،' | '؟'))
    {
        return None;
    }
    Some(format!("<p>{content}</p>"))
}

fn restore_channel_descriptions(data: &mut Map<String, Value>, render_plain: bool) {
    let Some(channels) = data.get_mut("zerver_stream").and_then(Value::as_array_mut) else {
        return;
    };
    for channel in channels.iter_mut().filter_map(Value::as_object_mut) {
        if channel
            .get("rendered_description")
            .and_then(Value::as_str)
            .is_some_and(|html| !html.is_empty())
        {
            continue;
        }
        let Some(description) = channel.get("description").and_then(Value::as_str) else {
            continue;
        };
        let html = if description.is_empty() {
            Some(String::new())
        } else if render_plain {
            plain_html(description)
        } else {
            None
        };
        if let Some(html) = html {
            channel.insert("rendered_description".into(), html.into());
        }
    }
}

pub(super) fn profile_id(value: &Value) -> Result<i32> {
    let id = value
        .as_i64()
        .filter(|id| *id >= 0)
        .ok_or("Expected a nonnegative profile ID")?;
    Ok(i32::try_from(id)?)
}

pub(super) fn system_profile_ids(
    database: &str,
    system_realm: &str,
    data: &Map<String, Value>,
    local_profiles: &BTreeMap<i32, i32>,
) -> Result<BTreeMap<i32, i32>> {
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
    for row in data
        .get("zerver_userprofile_crossrealm")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let email = row["email"].as_str().ok_or("Missing system bot email")?;
        let old = profile_id(&row["id"])?;
        let new = *system_users
            .get(&email.to_lowercase())
            .ok_or("Missing destination system bot")?;
        if system_profiles.insert(old, new).is_some() || local_profiles.contains_key(&old) {
            return Err("Duplicate archived system bot ID".into());
        }
    }
    Ok(system_profiles)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn restores_context_free_markdown_without_replacing_existing_html() {
        let mut message = json!({
            "content": "An **important** note.\n\nSecond paragraph.",
            "rendered_content": null,
        });
        let row = message.as_object_mut().unwrap();
        render_message_if_missing(row, ArchiveMessageOptions::default(), true);
        assert_eq!(
            row["rendered_content"],
            "<p>An <strong>important</strong> note.</p>\n<p>Second paragraph.</p>"
        );
        assert_eq!(row["rendered_content_version"], 1);
        assert_eq!(row["has_image"], false);
        assert_eq!(row["has_link"], false);

        let html = row["rendered_content"].clone();
        row.insert("content".into(), "Changed content".into());
        render_message_if_missing(row, ArchiveMessageOptions::default(), true);
        assert_eq!(row["rendered_content"], html);
    }

    #[test]
    fn uses_the_builtin_emoji_catalog_when_the_archive_has_no_custom_emoji() {
        let mut message = json!({"content": "Sent 👍 and :thumbs_up:."});
        let row = message.as_object_mut().unwrap();
        render_message_if_missing(row, ArchiveMessageOptions::default(), true);
        assert!(!row.contains_key("rendered_content"));

        render_message_if_missing(
            row,
            ArchiveMessageOptions {
                allow_builtin_emoji: true,
                ..ArchiveMessageOptions::default()
            },
            true,
        );
        let html = row["rendered_content"].as_str().unwrap();
        assert!(html.contains(
            r#"class="emoji emoji-1f44d" role="img" title="thumbs up">:thumbs_up:</span>"#
        ));
        assert!(html.contains(r#"class="emoji emoji-1f44d" role="img" title="+1">:+1:</span>"#));
        assert_eq!(row["has_image"], false);
    }

    #[test]
    fn restores_mentions_for_exact_archived_names_with_source_ids() {
        let mut mentions = ArchiveMentions::default();
        mentions.add_user(0, "Archive User", false);
        let options = ArchiveMessageOptions {
            mentions: Some(&mentions),
            ..ArchiveMessageOptions::default()
        };
        let mut message = json!({"content": "Ask @**Archive User**."});
        let row = message.as_object_mut().unwrap();
        render_message_if_missing(row, options, true);
        assert_eq!(
            row["rendered_content"],
            r#"<p>Ask <span class="user-mention silent" data-user-id="0">Archive User</span>.</p>"#
        );

        let mut wrong_name = json!({"content": "Ask @**Archive USER**."});
        let row = wrong_name.as_object_mut().unwrap();
        render_message_if_missing(row, options, true);
        assert!(!row.contains_key("rendered_content"));
    }

    #[test]
    fn restores_links_with_no_preview_requirements() {
        let mut message = json!({"content": "Email test@example.com.", "has_link": false});
        let row = message.as_object_mut().unwrap();
        render_message_if_missing(row, ArchiveMessageOptions::default(), true);
        assert_eq!(
            row["rendered_content"],
            r#"<p>Email <a href="mailto:test@example.com">test@example.com</a>.</p>"#
        );
        assert_eq!(row["has_link"], true);
        assert_eq!(row["has_image"], false);

        let mut message = json!({"content": "[The guide](https://example.com/guide)"});
        let row = message.as_object_mut().unwrap();
        render_message_if_missing(row, ArchiveMessageOptions::default(), true);
        assert!(!row.contains_key("rendered_content"));
        render_message_if_missing(
            row,
            ArchiveMessageOptions {
                web_links: ArchiveWebLinks::NoPreviews,
                ..ArchiveMessageOptions::default()
            },
            true,
        );
        assert_eq!(
            row["rendered_content"],
            r#"<p><a href="https://example.com/guide">The guide</a></p>"#
        );
        assert_eq!(row["has_link"], true);
    }

    #[test]
    fn restores_ordinary_links_in_organizations_with_image_previews() {
        let options = ArchiveMessageOptions {
            web_links: ArchiveWebLinks::ImagePreviews,
            ..ArchiveMessageOptions::default()
        };
        let mut message = json!({"content": "[Guide](https://example.com/docs/guide.pdf)"});
        let row = message.as_object_mut().unwrap();
        render_message_if_missing(row, options, true);
        assert_eq!(
            row["rendered_content"],
            r#"<p><a href="https://example.com/docs/guide.pdf">Guide</a></p>"#
        );
        assert_eq!(row["has_link"], true);
        for content in [
            "[Picture](https://example.com/image.png)",
            "[Clip](https://youtu.be/short-id)",
            "[Video](https://example.com/video.mp4)",
            "[Shared folder](https://www.dropbox.com/scl/fo/example)",
        ] {
            let mut message = json!({"content": content});
            let row = message.as_object_mut().unwrap();
            render_message_if_missing(row, options, true);
            assert!(!row.contains_key("rendered_content"), "{content}");
        }
    }

    #[test]
    fn renders_unlinked_archive_uris_as_escaped_text() {
        for (content, expected) in [
            ("custom:document", "<p>custom:document</p>"),
            (
                "<custom://archive.test>",
                "<p>&lt;custom://archive.test&gt;</p>",
            ),
        ] {
            let mut message = json!({"content": content});
            let row = message.as_object_mut().unwrap();
            render_message_if_missing(row, ArchiveMessageOptions::default(), true);
            assert_eq!(row["rendered_content"], expected);
            assert_eq!(row["has_link"], false);
        }

        for content in ["file:///tmp/document", "https://example.com/"] {
            let mut message = json!({"content": content});
            let row = message.as_object_mut().unwrap();
            render_message_if_missing(row, ArchiveMessageOptions::default(), true);
            assert!(!row.contains_key("rendered_content"));
        }
    }

    #[test]
    fn restores_unlinked_prose_with_abbreviations_and_prices() {
        for content in ["For example, e.g. when it fits.", "The plan costs $15."] {
            let mut message = json!({"content": content});
            let row = message.as_object_mut().unwrap();
            render_message_if_missing(row, ArchiveMessageOptions::default(), true);
            assert_eq!(row["rendered_content"], format!("<p>{content}</p>"));
            assert_eq!(row["has_link"], false);
            assert_eq!(row["has_image"], false);
        }
        for content in [
            "Visit example.com today.",
            "Calculate $$15$$ today.",
            "Visit example.com for $15.",
        ] {
            let mut message = json!({"content": content});
            let row = message.as_object_mut().unwrap();
            render_message_if_missing(row, ArchiveMessageOptions::default(), true);
            assert!(!row.contains_key("rendered_content"));
        }
    }

    #[test]
    fn restores_links_to_verified_local_uploads_without_previews() {
        let local_uploads = BTreeSet::from(["42/ab/example.pdf"]);
        let mut message = json!({
            "content": "[Report](/user_uploads/42/ab/example.pdf)",
            "has_attachment": true,
        });
        let row = message.as_object_mut().unwrap();
        render_message_if_missing(
            row,
            ArchiveMessageOptions {
                web_links: ArchiveWebLinks::NoPreviews,
                ..ArchiveMessageOptions::default()
            },
            true,
        );
        assert!(!row.contains_key("rendered_content"));

        render_message_if_missing(
            row,
            ArchiveMessageOptions {
                web_links: ArchiveWebLinks::NoPreviews,
                local_uploads: Some(&local_uploads),
                ..ArchiveMessageOptions::default()
            },
            true,
        );
        assert_eq!(
            row["rendered_content"],
            r#"<p><a href="/user_uploads/42/ab/example.pdf">Report</a></p>"#
        );
        assert_eq!(row["has_link"], true);
        assert_eq!(row["has_attachment"], true);
        assert_eq!(row["has_image"], false);
    }

    #[test]
    fn uses_the_archived_senders_emoticon_setting() {
        let archive = json!({"zerver_userprofile": [
            {"id": 0, "translate_emoticons": false},
            {"id": 1, "translate_emoticons": true},
        ]});
        let preferences = archive_senders(archive.as_object().unwrap());
        let options = ArchiveMessageOptions {
            allow_builtin_emoji: true,
            ..ArchiveMessageOptions::default()
        };
        let mut first = json!({"sender": 0, "content": "Hi :)"});
        let row = first.as_object_mut().unwrap();
        let selected = message_render_options(row, options, &preferences);
        render_message_if_missing(row, selected, true);
        assert_eq!(row["rendered_content"], "<p>Hi :)</p>");

        let mut second = json!({"sender_id": 1, "content": "Hi :)"});
        let row = second.as_object_mut().unwrap();
        let selected = message_render_options(row, options, &preferences);
        render_message_if_missing(row, selected, true);
        assert_eq!(
            row["rendered_content"],
            concat!(
                "<p>Hi ",
                r#"<span aria-label="slight smile" class="emoji emoji-1f642" role="img" title="slight smile">:slight_smile:</span>"#,
                "</p>",
            )
        );

        let mut third = json!({"sender_id": 2, "content": "Hi :)"});
        let row = third.as_object_mut().unwrap();
        let selected = message_render_options(row, options, &preferences);
        render_message_if_missing(row, selected, true);
        assert!(!row.contains_key("rendered_content"));
    }

    #[test]
    fn skips_website_cards_for_archive_bots() {
        let archive = json!({"zerver_userprofile": [
            {"id": 0, "is_bot": true},
            {"id": 1, "is_bot": false},
        ]});
        let senders = archive_senders(archive.as_object().unwrap());
        let options = ArchiveMessageOptions::default();
        let mut bot = json!({"sender": 0, "content": "See https://example.com/story"});
        let row = bot.as_object_mut().unwrap();
        let selected = message_render_options(row, options, &senders);
        render_message_if_missing(row, selected, true);
        assert_eq!(
            row["rendered_content"],
            r#"<p>See <a href="https://example.com/story">https://example.com/story</a></p>"#
        );
        assert_eq!(row["has_link"], true);
        assert_eq!(row["has_image"], false);

        for message in [
            json!({"sender": 0, "content": "See https://example.com/story.png"}),
            json!({"sender": 1, "content": "See https://example.com/story"}),
        ] {
            let mut message = message;
            let row = message.as_object_mut().unwrap();
            let selected = message_render_options(row, options, &senders);
            render_message_if_missing(row, selected, true);
            assert!(!row.contains_key("rendered_content"));
        }
    }

    #[test]
    fn restores_local_text_links_with_previews_enabled() {
        let local_uploads =
            BTreeSet::from(["42/ab/notes.md", "42/ab/photo.png", "42/ab/video.mov"]);
        let local_text_uploads = BTreeSet::from(["42/ab/notes.md", "42/ab/video.mov"]);
        for web_links in [
            ArchiveWebLinks::ImagePreviews,
            ArchiveWebLinks::CardPreviews,
        ] {
            let options = ArchiveMessageOptions {
                local_uploads: Some(&local_uploads),
                local_text_uploads: Some(&local_text_uploads),
                web_links,
                ..ArchiveMessageOptions::default()
            };
            let mut message =
                json!({"content": "[Notes](/user_uploads/42/ab/notes.md)", "has_attachment": true});
            let row = message.as_object_mut().unwrap();
            render_message_if_missing(row, options, true);
            assert_eq!(
                row["rendered_content"],
                r#"<p><a href="/user_uploads/42/ab/notes.md">Notes</a></p>"#
            );
            assert_eq!(row["has_link"], true);
            assert_eq!(row["has_attachment"], true);
            assert_eq!(row["has_image"], false);

            for path in ["photo.png", "video.mov", "unknown.md"] {
                let mut message = json!({"content": format!("[File](/user_uploads/42/ab/{path})")});
                let row = message.as_object_mut().unwrap();
                render_message_if_missing(row, options, true);
                assert!(!row.contains_key("rendered_content"));
            }
        }
    }

    #[test]
    fn restores_scheduled_markup_without_changing_existing_link_or_mention_flags() {
        let mut scheduled = json!({"content": "Compare `a < b`", "has_attachment": true});
        let row = scheduled.as_object_mut().unwrap();
        render_message_if_missing(row, ArchiveMessageOptions::default(), false);
        assert_eq!(
            row["rendered_content"],
            "<p>Compare <code>a &lt; b</code></p>"
        );
        assert_eq!(row["has_attachment"], true);
        assert!(!row.contains_key("rendered_content_version"));

        for content in [
            "@**everyone**",
            "#**general**",
            "Visit https://example.com/",
        ] {
            let mut message = json!({
                "content": content,
                "rendered_content": null,
                "has_link": true,
            });
            let row = message.as_object_mut().unwrap();
            render_message_if_missing(row, ArchiveMessageOptions::default(), true);
            assert_eq!(row["rendered_content"], Value::Null, "{content}");
            assert_eq!(row["has_link"], true, "{content}");
        }
    }
}
