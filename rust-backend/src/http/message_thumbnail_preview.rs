use std::{
    error::Error,
    sync::LazyLock,
    time::{SystemTime, UNIX_EPOCH},
};

use serde_json::{Value, json};

use super::{
    activity::ActivityPublisher, database::Database, message_access::message_viewers,
    message_send::MessageSendCache,
};

use regex::{Captures, Regex};

static LINKED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r#"(<div class="message_inline_image"><a href="/user_uploads/([^"]+)"[^>]*>)"#,
        r#"<img class="image-loading-placeholder"([^>]*)"#,
        r#" src="/static/images/loading/loader-black\.svg"></a></div>"#,
    ))
    .expect("valid linked image placeholder pattern")
});

static INLINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r#"(<img alt="[^"]*") class="inline-image image-loading-placeholder""#,
        r#"([^>]* data-original-src="/user_uploads/([^"]+)")"#,
        r#" src="/static/images/loading/loader-black\.svg">"#,
    ))
    .expect("valid inline image placeholder pattern")
});

pub(super) struct Preview<'a> {
    pub url: &'a str,
    pub animated: bool,
    pub transcoded: Option<&'a str>,
}

fn replace(html: &str, path: &str, preview: &Preview<'_>) -> Option<String> {
    let Preview {
        url,
        animated,
        transcoded,
    } = *preview;
    let motion = if animated {
        r#" data-animated="true""#
    } else {
        ""
    };
    let transcode = transcoded.map_or_else(String::new, |name| {
        format!(r#" data-transcoded-image="{name}""#)
    });
    let mut changed = false;
    let linked = LINKED.replace_all(html, |entry: &Captures<'_>| {
        let original = &entry[0];
        if &entry[2] != path {
            return original.to_owned();
        }
        changed = true;
        format!(
            r#"{}<img{motion}{}{transcode} src="{url}"></a></div>"#,
            &entry[1], &entry[3]
        )
    });
    let updated = INLINE.replace_all(&linked, |entry: &Captures<'_>| {
        if &entry[3] != path {
            return entry[0].to_owned();
        }
        changed = true;
        format!(
            r#"{} class="inline-image"{motion}{}{transcode} src="{url}">"#,
            &entry[1], &entry[2]
        )
    });
    changed.then(|| updated.into_owned())
}

pub(super) async fn refresh(
    database: &Database,
    activity: &ActivityPublisher,
    cache: &MessageSendCache,
    realm: i32,
    path: &str,
    preview: &Preview<'_>,
) -> Result<(), Box<dyn Error>> {
    let mut client = database.writer().await?;
    let tx = client.transaction().await?;
    let rows = tx
        .query(
            "SELECT m.id, m.content, m.rendered_content, m.recipient_id, m.is_channel_message
             FROM zulip.zerver_attachment a
             JOIN zulip.zerver_attachment_messages link ON link.attachment_id=a.id
             JOIN zulip.zerver_message m ON m.id=link.message_id
             WHERE a.path_id=$1 AND a.realm_id=$2 AND m.realm_id=$2
               AND position('image-loading-placeholder' in m.rendered_content)>0
             ORDER BY m.id FOR NO KEY UPDATE OF m",
            &[&path, &realm],
        )
        .await?;
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs_f64();
    let mut notices: Vec<(i32, Vec<i32>, Value)> = Vec::new();
    for row in rows {
        let Some(rendered) = replace(row.try_get("rendered_content")?, path, preview) else {
            continue;
        };
        let id = row.try_get("id")?;
        let viewers = message_viewers(
            &tx,
            &[id],
            row.try_get("recipient_id")?,
            row.try_get("is_channel_message")?,
        )
        .await?;
        let recipients = tx
            .query(
                "SELECT user_profile_id FROM zulip.zerver_usermessage
                 WHERE message_id=$1 AND user_profile_id=ANY($2) ORDER BY user_profile_id",
                &[&id, &viewers],
            )
            .await?
            .iter()
            .map(|recipient| recipient.try_get(0))
            .collect::<Result<Vec<i32>, _>>()?;
        tx.execute(
            "UPDATE zulip.zerver_message SET rendered_content=$2 WHERE id=$1",
            &[&id, &rendered],
        )
        .await?;
        let content: &str = row.try_get("content")?;
        notices.push((
            id,
            recipients,
            json!({
                "type": "update_message", "user_id": null, "edit_timestamp": stamp,
                "message_id": id, "message_ids": [id], "content": content,
                "rendered_content": rendered, "rendering_only": true,
            }),
        ));
    }
    let archived = tx
        .query(
            "SELECT m.id, m.rendered_content
             FROM zulip.zerver_archivedattachment a
             JOIN zulip.zerver_archivedattachment_messages link ON link.archivedattachment_id=a.id
             JOIN zulip.zerver_archivedmessage m ON m.id=link.archivedmessage_id
             WHERE a.path_id=$1 AND a.realm_id=$2 AND m.realm_id=$2
               AND position('image-loading-placeholder' in m.rendered_content)>0
             ORDER BY m.id FOR NO KEY UPDATE OF m",
            &[&path, &realm],
        )
        .await?;
    for row in archived {
        if let Some(rendered) = replace(row.try_get("rendered_content")?, path, preview) {
            let id: i32 = row.try_get("id")?;
            tx.execute(
                "UPDATE zulip.zerver_archivedmessage SET rendered_content=$2 WHERE id=$1",
                &[&id, &rendered],
            )
            .await?;
        }
    }
    tx.commit().await?;
    drop(client);
    for (id, recipients, event) in notices {
        cache.invalidate(id).await?;
        activity
            .notify_event(realm, &recipients, event)
            .await
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}
