//! Queue and deliver website cards for a user's latest unsaved message.

use serde_json::json;
use tokio_postgres::{Client, Error};

use super::{
    activity::ActivityPublisher,
    native_website_previews::{Config, WorkerError},
};

// Previously cached rows contain only the website card suffix. New rows
// retain the complete preview so a fetched title can change an inline link.
fn cached_rendering(html: &str, stored: &str) -> Option<String> {
    if let Some(rendered) = stored.strip_prefix("rendered:") {
        return Some(rendered.to_owned());
    }
    (!stored.is_empty()).then(|| format!("{html}{stored}"))
}

pub(super) async fn request(
    database: &Client,
    user: i32,
    content: &str,
    html: &str,
    urls: &[String],
) -> Result<Option<String>, Error> {
    if urls.is_empty() {
        database
            .execute(
                "DELETE FROM zulip.native_website_draft WHERE user_id=$1",
                &[&user],
            )
            .await?;
        return Ok(None);
    }
    let replaced = database
        .execute(
            "INSERT INTO zulip.native_website_draft AS draft (user_id,content,html,urls,images_enabled)
         SELECT $1,$2,$3,$4,realm.inline_image_preview
         FROM zulip.zerver_userprofile account JOIN zulip.zerver_realm realm ON account.realm_id=realm.id
         WHERE account.id=$1
         ON CONFLICT (user_id) DO UPDATE SET content=EXCLUDED.content, html=EXCLUDED.html,
           urls=EXCLUDED.urls, images_enabled=EXCLUDED.images_enabled,
           cards=NULL, sent=false, generation=EXCLUDED.generation,
           ready_at=EXCLUDED.ready_at, expires_at=EXCLUDED.expires_at
         WHERE draft.content<>EXCLUDED.content OR draft.urls<>EXCLUDED.urls
            OR draft.html<>EXCLUDED.html OR draft.images_enabled<>EXCLUDED.images_enabled
            OR draft.expires_at<=statement_timestamp()",
            &[&user, &content, &html, &urls],
        )
        .await?;
    if replaced != 0 {
        return Ok(None);
    }
    let stored: Option<String> = database
        .query_opt(
            "SELECT draft.cards FROM zulip.native_website_draft draft
         JOIN zulip.zerver_userprofile account ON account.id=draft.user_id
         JOIN zulip.zerver_realm realm ON realm.id=account.realm_id
         WHERE draft.user_id=$1 AND draft.content=$2 AND draft.urls=$3 AND draft.expires_at>statement_timestamp()
           AND draft.images_enabled=realm.inline_image_preview",
            &[&user, &content, &urls],
        )
        .await?
        .map(|row| row.try_get(0))
        .transpose()?
        .flatten();
    Ok(stored
        .as_deref()
        .and_then(|stored| cached_rendering(html, stored)))
}

pub(super) async fn process(
    connection: &Client,
    activity: &ActivityPublisher,
    config: &Config,
) -> Result<bool, WorkerError> {
    connection
        .execute(
            "DELETE FROM zulip.native_website_draft WHERE user_id IN (
            SELECT user_id FROM zulip.native_website_draft WHERE expires_at<=statement_timestamp()
            ORDER BY expires_at LIMIT 32 FOR UPDATE SKIP LOCKED
         )",
            &[],
        )
        .await?;
    let Some(row) = connection.query_opt(
        "WITH pending AS (
            SELECT draft.user_id FROM zulip.native_website_draft draft
            WHERE NOT draft.sent AND draft.ready_at<=statement_timestamp() AND draft.expires_at>statement_timestamp()
            ORDER BY draft.ready_at,draft.user_id LIMIT 1 FOR UPDATE SKIP LOCKED
         )
         UPDATE zulip.native_website_draft draft
         SET ready_at=statement_timestamp()+interval '4 minutes', version=draft.version+1
         FROM pending, zulip.zerver_userprofile account JOIN zulip.zerver_realm realm ON account.realm_id=realm.id
         WHERE draft.user_id=pending.user_id AND account.id=draft.user_id
         RETURNING draft.user_id,draft.generation,draft.version,draft.content,draft.html,draft.urls,draft.cards,
            realm.id AS realm_id, realm.inline_image_preview, realm.inline_url_embed_preview,
            account.is_active AND NOT account.is_bot AND NOT account.is_deleted
               AND NOT realm.deactivated AND (realm.inline_url_embed_preview OR realm.inline_image_preview)
               AND draft.images_enabled=realm.inline_image_preview AS eligible",
        &[],
    ).await? else {
        return Ok(false);
    };
    let user: i32 = row.try_get("user_id")?;
    let generation: i64 = row.try_get("generation")?;
    let version: i64 = row.try_get("version")?;
    let realm: i32 = row.try_get("realm_id")?;
    let html: &str = row.try_get("html")?;
    let rendered = if !row.try_get::<_, bool>("eligible")? {
        None
    } else if let Some(stored) = row.try_get::<_, Option<&str>>("cards")? {
        cached_rendering(html, stored)
    } else {
        config
            .previews(
                realm,
                row.try_get("urls")?,
                html,
                super::native_website_previews::PreviewSettings {
                    cards: row.try_get("inline_url_embed_preview")?,
                    images: row.try_get("inline_image_preview")?,
                },
            )
            .await?
            .apply(html)
    };
    let stored = rendered
        .as_ref()
        .map_or_else(String::new, |html| format!("rendered:{html}"));
    let current = connection.execute(
        "UPDATE zulip.native_website_draft SET cards=$4, sent=$5, ready_at=statement_timestamp()+interval '10 seconds'
         WHERE user_id=$1 AND generation=$2 AND version=$3 AND expires_at>statement_timestamp()",
        &[&user, &generation, &version, &stored, &rendered.is_none()],
    ).await?;
    if current == 1
        && let Some(rendered) = rendered
    {
        let content: &str = row.try_get("content")?;
        activity
            .notify_event(
                realm,
                &[user],
                json!({
                    "type":"url_embed_data", "content":content, "rendered_content":rendered,
                }),
            )
            .await
            .map_err(|error| error.to_string())?;
        connection.execute(
            "UPDATE zulip.native_website_draft SET sent=true WHERE user_id=$1 AND generation=$2 AND version=$3",
            &[&user, &generation, &version],
        ).await?;
    }
    Ok(true)
}
