use std::io::{BufRead, Write};
use std::path::Path;

use _zulip_backend::local_image_resize::{self, EmojiStill};
use serde::Deserialize;

use super::{Result, local_files, table_export, write_copy_line};

#[derive(Deserialize)]
struct LegacyEmoji {
    id: i64,
    realm_id: i32,
    file_name: String,
    is_animated: bool,
}

pub(super) fn prepare(database: &str, avatars: Option<&Path>) -> Result<Vec<u8>> {
    let mut sql = Vec::new();
    writeln!(
        sql,
        "CREATE TEMP TABLE zulip_repaired_emoji (id bigint PRIMARY KEY, file_name text) ON COMMIT DROP;
         COPY pg_temp.zulip_repaired_emoji FROM STDIN;"
    )?;
    table_export::read_query(
        database.into(),
        br"SELECT EXISTS (
               SELECT FROM zulip.django_migrations
               WHERE app = 'zerver' AND name IN (
                   '0788_realmfilter_alternative_url_templates',
                   '0789_add_external_auth_fields_to_preregistrationuser',
                   '0790_backfill_update_recipient_type_of_personal_messages_to_dm_group',
                   '0791_alter_archivedusermessage_user_profile_and_more'
               )
           ) AND NOT EXISTS (
               SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name IN (
                   '0792_fix_animated_emoji_still_images',
                   '0793_alter_directmessagegroup_huddle_hash_and_more',
                   '0797_userprofile_is_deleted',
                   '0798_remove_userprofile_recipient_and_personal_recipients',
                   '0800_cleanup_case_mismatched_legacy_apns_tokens',
                   '0803_delete_orphan_recipients_and_huddles',
                   '0812_delete_inaccessible_user_topics'
               )
           ) AS repair_emoji \gset
           \if :repair_emoji
           SELECT row_to_json(emoji)
           FROM (SELECT id, realm_id, file_name, is_animated FROM zulip.zerver_realmemoji
                 WHERE file_name IS NOT NULL ORDER BY id) AS emoji;
           \endif",
        &[],
        |reader| {
            let mut rows = reader.lines().peekable();
            if rows.peek().is_none() {
                return Ok(());
            }
            let path =
                avatars.ok_or("Pass LOCAL_AVATARS_DIR to upgrade legacy organization emoji")?;
            let root = local_files::open_root(path)?;
            for row in rows {
                let emoji: LegacyEmoji = serde_json::from_str(&row?)?;
                local_files::check_component(&emoji.file_name)?;
                let images = format!("{}/emoji/images", emoji.realm_id);
                let source = format!("{images}/{}", emoji.file_name);
                let original = local_files::read_optional(&root, &format!("{source}.original"))?;
                let has_original = original.is_some();
                let data = match original {
                    Some(data) => data,
                    None => {
                        let Some(data) = local_files::read_optional(&root, &source)? else {
                            continue;
                        };
                        data
                    }
                };
                if !local_image_resize::available() {
                    return Err("The legacy emoji upgrade requires libvips 42".into());
                }
                match local_image_resize::emoji_still(&data, has_original, emoji.is_animated) {
                    Some(EmojiStill::Rendered(image)) => {
                        let stem = Path::new(&emoji.file_name)
                            .file_stem()
                            .and_then(|stem| stem.to_str())
                            .ok_or("Expected an emoji file stem")?;
                        local_files::replace_still(&root, &images, &format!("{stem}.png"), &image)?;
                        if !emoji.is_animated {
                            write_copy_line(&mut sql, &emoji.id.to_string(), &emoji.file_name)?;
                        }
                    }
                    Some(EmojiStill::Unchanged) => {}
                    None => eprintln!("Could not regenerate organization emoji {}", emoji.id),
                }
            }
            Ok(())
        },
    )?;
    writeln!(sql, "\\.")?;
    Ok(sql)
}
