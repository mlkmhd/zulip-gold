//! Queue and deliver website cards for a user's latest unsaved message.

use serde_json::json;
use tokio_postgres::{Client, Error};

use super::{
    activity::ActivityPublisher,
    native_website_previews::{Config, WorkerError},
};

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
            "INSERT INTO zulip.native_website_draft AS draft (user_id,content,html,urls)
         VALUES ($1,$2,$3,$4)
         ON CONFLICT (user_id) DO UPDATE SET content=EXCLUDED.content, html=EXCLUDED.html,
           urls=EXCLUDED.urls, cards=NULL, sent=false, generation=EXCLUDED.generation,
           ready_at=EXCLUDED.ready_at, expires_at=EXCLUDED.expires_at
         WHERE draft.content<>EXCLUDED.content OR draft.urls<>EXCLUDED.urls
            OR draft.expires_at<=statement_timestamp()",
            &[&user, &content, &html, &urls],
        )
        .await?;
    if replaced != 0 {
        return Ok(None);
    }
    database
        .query_opt(
            "SELECT cards FROM zulip.native_website_draft
         WHERE user_id=$1 AND content=$2 AND urls=$3 AND expires_at>statement_timestamp()",
            &[&user, &content, &urls],
        )
        .await?
        .map(|row| row.try_get(0))
        .transpose()
        .map(Option::flatten)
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
            realm.id AS realm_id, account.is_active AND NOT account.is_bot AND NOT account.is_deleted
               AND NOT realm.deactivated AND realm.inline_url_embed_preview AS eligible",
        &[],
    ).await? else {
        return Ok(false);
    };
    let user: i32 = row.try_get("user_id")?;
    let generation: i64 = row.try_get("generation")?;
    let version: i64 = row.try_get("version")?;
    let realm: i32 = row.try_get("realm_id")?;
    let cards = if !row.try_get::<_, bool>("eligible")? {
        String::new()
    } else if let Some(cards) = row.try_get("cards")? {
        cards
    } else {
        config.cards(realm, row.try_get("urls")?).await?
    };
    let needs_event = !cards.is_empty();
    let current = connection.execute(
        "UPDATE zulip.native_website_draft SET cards=$4, sent=$5, ready_at=statement_timestamp()+interval '10 seconds'
         WHERE user_id=$1 AND generation=$2 AND version=$3 AND expires_at>statement_timestamp()",
        &[&user, &generation, &version, &cards, &!needs_event],
    ).await?;
    if current == 1 && needs_event {
        let content: &str = row.try_get("content")?;
        let html: &str = row.try_get("html")?;
        activity.notify_event(realm, &[user], json!({
            "type":"url_embed_data", "content":content, "rendered_content":format!("{html}{cards}"),
        })).await.map_err(|error| error.to_string())?;
        connection.execute(
            "UPDATE zulip.native_website_draft SET sent=true WHERE user_id=$1 AND generation=$2 AND version=$3",
            &[&user, &generation, &version],
        ).await?;
    }
    Ok(true)
}
