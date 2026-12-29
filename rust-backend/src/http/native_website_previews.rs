//! Durable rendering updates for external website cards on native messages.

use std::{
    collections::{HashMap, HashSet},
    error::Error,
    future::Future,
    sync::{Arc, LazyLock},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use scraper::{ElementRef, Html, Selector};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_postgres::{Client, Error as DatabaseError, Transaction};
use url::Url;

use crate::{
    markdown_media::VideoPreviewProxy,
    markdown_preview_urls::{corrected_image_source, vimeo_id},
    postgres_connection,
};

use super::{
    ActivityConfig,
    activity::ActivityPublisher,
    message_send::MessageSendCache,
    message_thumbnail_preview::{rendering_event, rendering_recipients},
    native_website_drafts,
    scheduled_body::{Body, attribute},
    scheduled_previews::{DropboxMedia, dropbox_media},
    website_preview_metadata::{card, escaped_text, vimeo_preview, web_url, youtube_title},
};

pub(super) type WorkerError = Box<dyn Error + Send + Sync>;

const MAX_LINKS: usize = 24;
const MAX_URL_LENGTH: usize = 2 * 1024;
static ANCHORS: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("a[href]").expect("link selector"));
static YOUTUBE_THUMBNAILS: LazyLock<Selector> = LazyLock::new(|| {
    Selector::parse("div.youtube-video > a[href][data-id]").expect("YouTube preview selector")
});

static INLINE_MEDIA: LazyLock<Selector> = LazyLock::new(|| {
    Selector::parse("div.message_inline_image:not(.youtube-video):not(.vimeo-video) > a[href]")
        .expect("inline media selector")
});

#[derive(Clone, Copy)]
pub(super) struct PreviewSettings {
    pub cards: bool,
    pub images: bool,
}

impl PreviewSettings {
    fn allows(self, href: &str) -> bool {
        self.cards
            || (self.images && matches!(dropbox_media(href), Some(DropboxMedia::Deferred { .. })))
    }
}

pub(super) fn candidates(html: &str, origin: &str, settings: PreviewSettings) -> Vec<String> {
    let Ok(origin) = Url::parse(origin) else {
        return Vec::new();
    };
    let document = Html::parse_fragment(html);
    let inline_media: HashSet<_> = document
        .select(&INLINE_MEDIA)
        .filter_map(|anchor| anchor.attr("href"))
        .collect();
    let mut unquoted = HashSet::new();
    let mut candidates = Vec::new();
    for anchor in document.select(&ANCHORS) {
        if anchor
            .ancestors()
            .filter_map(ElementRef::wrap)
            .any(|element| element.value().name() == "blockquote")
        {
            continue;
        }
        let href = anchor.attr("href").expect("selector requires href");
        if inline_media.contains(href)
            || matches!(dropbox_media(href), Some(DropboxMedia::Inline { raw_url, .. })
                if inline_media.contains(raw_url.as_str()))
            || corrected_image_source(href)
                .is_ok_and(|image| image.is_some_and(|image| inline_media.contains(image.as_str())))
            || !unquoted.insert(href)
        {
            continue;
        }
        if unquoted.len() > MAX_LINKS {
            return Vec::new();
        }
        if href.len() <= MAX_URL_LENGTH
            && settings.allows(href)
            && let Ok(url) = Url::parse(href)
            && web_url(&url)
            && (url.host(), url.port()) != (origin.host(), origin.port())
        {
            candidates.push(href.to_owned());
        }
    }
    candidates
}

pub(super) async fn enqueue(
    transaction: &Transaction<'_>,
    message: i32,
    body: &Body,
) -> Result<Option<i64>, DatabaseError> {
    let Some(urls) = body.website_previews.as_deref() else {
        return Ok(None);
    };
    transaction
        .query_one(
            "INSERT INTO zulip.native_website_preview (message_id, content, urls)
         VALUES ($1, $2, $3)
         ON CONFLICT (message_id) DO UPDATE SET content=EXCLUDED.content,
           urls=EXCLUDED.urls, notice=NULL, expires_at=EXCLUDED.expires_at,
           fallback_at=EXCLUDED.fallback_at, generation=EXCLUDED.generation,
           version=native_website_preview.version+1
         RETURNING generation",
            &[&message, &body.content, &urls],
        )
        .await?
        .try_get(0)
        .map(Some)
}

#[derive(Deserialize, Serialize)]
struct Notice {
    recipients: Vec<i32>,
    event: Value,
}

pub struct Config {
    pub origins: Arc<HashMap<i32, String>>,
    pub cache: MessageSendCache,
    pub media: Arc<VideoPreviewProxy>,
    pub proxy: String,
}

#[derive(Default)]
pub(super) struct Rendering {
    cards: String,
    titles: Vec<(String, String)>,
    has_video: bool,
}

impl Rendering {
    fn is_empty(&self) -> bool {
        self.cards.is_empty() && self.titles.is_empty()
    }

    pub(super) fn apply(&self, html: &str) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        let mut updated = html.to_owned();
        for (href, title) in &self.titles {
            let anchor = attribute("href", href);
            let original = format!("<a {anchor}>{}</a>", escaped_text(href));
            if let Some(start) = updated.find(&original) {
                let replacement = format!("<a {anchor}>{}</a>", escaped_text(title));
                updated.replace_range(start..start + original.len(), &replacement);
            }
        }
        updated.push_str(&self.cards);
        (updated != html).then_some(updated)
    }
}

impl Config {
    pub(super) async fn previews(
        &self,
        realm: i32,
        urls: Vec<String>,
        html: &str,
        settings: PreviewSettings,
    ) -> Result<Rendering, WorkerError> {
        let Some(origin) = self.origins.get(&realm).cloned() else {
            return Ok(Rendering::default());
        };
        let youtube: HashSet<_> = Html::parse_fragment(html)
            .select(&YOUTUBE_THUMBNAILS)
            .filter_map(|anchor| anchor.attr("href").map(str::to_owned))
            .collect();
        let proxy = self.proxy.clone();
        let media = self.media.clone();
        Ok(tokio::task::spawn_blocking(move || {
            let agent = format!("Mozilla/5.0 (compatible; ZulipURLPreview; +{origin})");
            let mut rendering = Rendering::default();
            for href in urls {
                let Ok(url) = Url::parse(&href) else {
                    continue;
                };
                if settings.images
                    && let Some(DropboxMedia::Deferred { folder }) = dropbox_media(&href)
                {
                    let labels = if folder {
                        ("Dropbox folder", "Click to open folder.")
                    } else {
                        ("Dropbox file", "Click to open file.")
                    };
                    if let Some(card) = card(url, &proxy, &origin, &agent, &media, Some(labels)) {
                        rendering.cards.push_str(&card);
                    }
                } else if !settings.cards {
                    continue;
                } else if youtube.contains(&href) {
                    if let Some(title) = youtube_title(url, &proxy, &agent) {
                        rendering.titles.push((href, title));
                    }
                } else if settings.images
                    && matches!(url.host_str(), Some("vimeo.com" | "www.vimeo.com"))
                    && let Ok(Some(id)) = vimeo_id(&href)
                {
                    if let Some(preview) = vimeo_preview(url, &id, &proxy, &origin, &agent, &media)
                    {
                        if let Some(title) = preview.title {
                            rendering.titles.push((href, title));
                        }
                        if let Some(thumbnail) = preview.thumbnail {
                            rendering.cards.push_str(&thumbnail);
                            rendering.has_video = true;
                        }
                    }
                } else if let Some(card) = card(url, &proxy, &origin, &agent, &media, None) {
                    rendering.cards.push_str(&card);
                }
            }
            rendering
        })
        .await?)
    }
}

pub async fn watch(
    dsn: &str,
    broker: ActivityConfig<'_>,
    config: Config,
    shutdown: impl Future<Output = ()>,
) -> Result<(), WorkerError> {
    let proxy = Url::parse(&config.proxy)?;
    if !web_url(&proxy)
        || proxy.scheme() != "http"
        || proxy.path() != "/"
        || proxy.query().is_some()
        || proxy.fragment().is_some()
    {
        return Err("Configure a plain HTTP Smokescreen origin for website previews".into());
    }
    let database = postgres_connection::local_config(dsn, "native website preview")
        .map_err(|error| error.to_string())?;
    let activity =
        ActivityPublisher::connect(broker, true, false, false, None, None, (false, false))
            .await
            .map_err(|error| error.to_string())?;
    let mut connection = postgres_connection::open(&database, false).await?;
    tokio::pin!(shutdown);
    loop {
        let sent = process(&mut connection, &activity, &config).await;
        let draft = native_website_drafts::process(&connection, &activity, &config).await;
        let delay = match (sent, draft) {
            (Ok(true), Ok(_)) | (Ok(false), Ok(true)) => Duration::ZERO,
            (Ok(false), Ok(false)) => Duration::from_secs(1),
            (Err(error), _) | (_, Err(error)) => {
                eprintln!("Native website previews will retry: {error}");
                Duration::from_secs(10)
            }
        };
        tokio::select! {
            biased;
            _ = &mut shutdown => return Ok(()),
            () = tokio::time::sleep(delay) => {}
        }
    }
}

async fn process(
    connection: &mut Client,
    activity: &ActivityPublisher,
    config: &Config,
) -> Result<bool, WorkerError> {
    let Some(job) = connection.query_opt(
        "WITH pending AS (
            SELECT q.message_id FROM zulip.native_website_preview q
            WHERE q.expires_at<=statement_timestamp()
            ORDER BY q.expires_at, q.message_id LIMIT 1 FOR UPDATE SKIP LOCKED
         )
         UPDATE zulip.native_website_preview q
            SET version=q.version+1, expires_at=statement_timestamp()+interval '4 minutes'
         FROM pending, zulip.zerver_message m
         JOIN zulip.zerver_realm realm ON realm.id=m.realm_id
         JOIN zulip.zerver_userprofile sender ON sender.id=m.sender_id
         WHERE q.message_id=pending.message_id AND q.message_id=m.id
         RETURNING q.message_id, q.version, m.realm_id, q.content, q.urls, q.notice, q.generation,
                   q.fallback_at<=statement_timestamp() AS recovery_due,
                   m.rendered_content AS html, realm.inline_image_preview,
                   realm.inline_url_embed_preview AND NOT sender.is_bot AS cards_enabled,
                   m.content=q.content AND NOT realm.deactivated
                     AND (realm.inline_url_embed_preview OR realm.inline_image_preview) AS eligible",
        &[],
    ).await? else {
        return Ok(false);
    };
    let id: i32 = job.try_get("message_id")?;
    let version: i64 = job.try_get("version")?;
    let generation: i64 = job.try_get("generation")?;
    let realm: i32 = job.try_get("realm_id")?;
    let content: &str = job.try_get("content")?;
    let notice = match (
        job.try_get::<_, bool>("eligible")?,
        job.try_get::<_, Option<&str>>("notice")?,
    ) {
        (false, _) => None,
        (true, Some(saved)) => Some(serde_json::from_str::<Notice>(saved)?),
        (true, None) => {
            // Publish the original message or edit before emitting its rendering update.
            // The durable job can recover if the sender exits before marking it ready.
            if !job.try_get::<_, bool>("recovery_due")?
                && !config.cache.website_preview_ready(id, generation).await
            {
                connection.execute(
                    "UPDATE zulip.native_website_preview SET expires_at=statement_timestamp()+interval '1 second'
                     WHERE message_id=$1 AND generation=$2 AND version=$3",
                    &[&id, &generation, &version],
                ).await?;
                return Ok(true);
            }
            let html: Option<&str> = job.try_get("html")?;
            let settings = PreviewSettings {
                cards: job.try_get("cards_enabled")?,
                images: job.try_get("inline_image_preview")?,
            };
            let previews = config
                .previews(
                    realm,
                    job.try_get("urls")?,
                    html.unwrap_or_default(),
                    settings,
                )
                .await?;
            stage_update(
                connection,
                id,
                (generation, version),
                realm,
                content,
                settings,
                &previews,
            )
            .await?
        }
    };
    if let Some(notice) = notice {
        let current: bool = connection
            .query_one(
                "SELECT EXISTS(SELECT FROM zulip.zerver_message m
                  JOIN zulip.native_website_preview q ON q.message_id=m.id
                 WHERE m.id=$1 AND m.content=$2 AND m.rendered_content=$3
                   AND q.generation=$4 AND q.version=$5)",
                &[
                    &id,
                    &content,
                    &notice.event["rendered_content"].as_str(),
                    &generation,
                    &version,
                ],
            )
            .await?
            .try_get(0)?;
        if current {
            let sent = async {
                config.cache.invalidate(id).await?;
                activity
                    .notify_event(realm, &notice.recipients, notice.event)
                    .await
                    .map_err(|error| error.to_string())?;
                Ok::<_, WorkerError>(())
            }
            .await;
            if let Err(error) = sent {
                connection.execute(
                    "UPDATE zulip.native_website_preview SET expires_at=statement_timestamp()+interval '10 seconds'
                     WHERE message_id=$1 AND generation=$2 AND version=$3",
                    &[&id, &generation, &version],
                ).await?;
                return Err(error);
            }
        }
    }
    connection
        .execute(
            "DELETE FROM zulip.native_website_preview WHERE message_id=$1 AND generation=$2 AND version=$3",
            &[&id, &generation, &version],
        )
        .await?;
    Ok(true)
}

async fn stage_update(
    connection: &mut Client,
    id: i32,
    (generation, version): (i64, i64),
    realm: i32,
    content: &str,
    settings: PreviewSettings,
    previews: &Rendering,
) -> Result<Option<Notice>, WorkerError> {
    if previews.is_empty() {
        return Ok(None);
    }
    let transaction = connection.transaction().await?;
    // The writer acquires the message lock before changing the queued content.
    let msg = transaction
        .query_opt(
            "SELECT m.rendered_content, m.recipient_id, m.is_channel_message
         FROM zulip.zerver_message m JOIN zulip.zerver_realm r ON r.id=m.realm_id
         JOIN zulip.zerver_userprofile sender ON sender.id=m.sender_id
         WHERE m.id=$1 AND m.realm_id=$2 AND m.content=$3 AND NOT r.deactivated
           AND (r.inline_url_embed_preview AND NOT sender.is_bot)=$4 AND r.inline_image_preview=$5
         FOR NO KEY UPDATE OF m",
            &[&id, &realm, &content, &settings.cards, &settings.images],
        )
        .await?;
    let Some(message) = msg else {
        return Ok(None);
    };
    if transaction
        .query_opt(
            "SELECT 1 FROM zulip.native_website_preview
         WHERE message_id=$1 AND generation=$2 AND version=$3 FOR UPDATE",
            &[&id, &generation, &version],
        )
        .await?
        .is_none()
    {
        return Ok(None);
    }
    let Some(rendered) = message.try_get::<_, Option<&str>>("rendered_content")? else {
        return Ok(None);
    };
    let Some(rendered) = previews.apply(rendered) else {
        return Ok(None);
    };
    let recipients = rendering_recipients(
        &transaction,
        id,
        message.try_get("recipient_id")?,
        message.try_get("is_channel_message")?,
    )
    .await?;
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs_f64();
    let notice = Notice {
        recipients,
        event: rendering_event(id, content, &rendered, stamp),
    };
    transaction
        .execute(
            "UPDATE zulip.zerver_message SET rendered_content=$2, has_image=has_image OR $3 WHERE id=$1",
            &[&id, &rendered, &previews.has_video],
        )
        .await?;
    transaction
        .execute(
            "UPDATE zulip.native_website_preview SET notice=$4 WHERE message_id=$1 AND generation=$2 AND version=$3",
            &[&id, &generation, &version, &serde_json::to_string(&notice)?],
        )
        .await?;
    transaction.commit().await?;
    Ok(Some(notice))
}
