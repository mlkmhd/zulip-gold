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

fn replace(html: &str, path: &str, preview: Option<&Preview<'_>>) -> Option<String> {
    let motion = if preview.is_some_and(|preview| preview.animated) {
        r#" data-animated="true""#
    } else {
        ""
    };
    let transcode = preview
        .and_then(|preview| preview.transcoded)
        .map_or_else(String::new, |name| {
            format!(r#" data-transcoded-image="{name}""#)
        });
    let mut changed = false;
    let linked = LINKED.replace_all(html, |entry: &Captures<'_>| {
        if &entry[2] != path {
            return entry[0].to_owned();
        }
        changed = true;
        preview.map_or_else(String::new, |preview| {
            format!(
                r#"{}<img{motion}{}{transcode} src="{}"></a></div>"#,
                &entry[1], &entry[3], preview.url
            )
        })
    });
    let updated = INLINE.replace_all(&linked, |entry: &Captures<'_>| {
        if &entry[3] != path {
            return entry[0].to_owned();
        }
        changed = true;
        preview.map_or_else(String::new, |preview| {
            format!(
                r#"{} class="inline-image"{motion}{}{transcode} src="{}">"#,
                &entry[1], &entry[2], preview.url
            )
        })
    });
    changed.then(|| updated.into_owned())
}

pub(super) async fn refresh(
    database: &Database,
    activity: &ActivityPublisher,
    cache: &MessageSendCache,
    realm: i32,
    path: &str,
    preview: Option<&Preview<'_>>,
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
        let recipients = rendering_recipients(
            &tx,
            id,
            row.try_get("recipient_id")?,
            row.try_get("is_channel_message")?,
        )
        .await?;
        tx.execute(
            "UPDATE zulip.zerver_message SET rendered_content=$2 WHERE id=$1",
            &[&id, &rendered],
        )
        .await?;
        let content: &str = row.try_get("content")?;
        notices.push((
            id,
            recipients,
            rendering_event(id, content, &rendered, stamp),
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

pub(super) async fn rendering_recipients(
    transaction: &tokio_postgres::Transaction<'_>,
    id: i32,
    recipient_id: i32,
    is_channel: bool,
) -> Result<Vec<i32>, tokio_postgres::Error> {
    let viewers = message_viewers(transaction, &[id], recipient_id, is_channel).await?;
    transaction
        .query(
            "SELECT user_profile_id FROM zulip.zerver_usermessage
         WHERE message_id=$1 AND user_profile_id=ANY($2) ORDER BY user_profile_id",
            &[&id, &viewers],
        )
        .await?
        .iter()
        .map(|recipient| recipient.try_get(0))
        .collect()
}

pub(super) fn rendering_event(id: i32, content: &str, rendered: &str, stamp: f64) -> Value {
    json!({
        "type": "update_message", "user_id": null, "edit_timestamp": stamp,
        "message_id": id, "message_ids": [id], "content": content,
        "rendered_content": rendered, "rendering_only": true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_only_the_failed_image_placeholders() {
        let path = "1/xy/token/corrupt.png";
        let link = format!(r#"<p><a href="/user_uploads/{path}">attachment</a></p>"#);
        let linked = format!(
            r#"<div class="message_inline_image"><a href="/user_uploads/{path}"><img class="image-loading-placeholder" data-original-dimensions="12x10" src="/static/images/loading/loader-black.svg"></a></div>"#,
        );
        let explicit = format!(
            r#"<img alt="example" class="inline-image image-loading-placeholder" data-original-src="/user_uploads/{path}" src="/static/images/loading/loader-black.svg">"#,
        );
        let unrelated = r#"<img alt="" class="inline-image image-loading-placeholder" data-original-src="/user_uploads/1/xy/token/other.png" src="/static/images/loading/loader-black.svg">"#;
        let html = format!("{link}{linked}<p>{explicit}{unrelated}</p>");
        let expected = format!("{link}<p>{unrelated}</p>");
        assert_eq!(replace(&html, path, None), Some(expected.clone()));
        assert_eq!(replace(&expected, path, None), None);
    }
}
