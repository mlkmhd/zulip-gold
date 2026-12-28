use std::{
    error::Error,
    io::{self, Read},
    sync::Arc,
    time::Duration,
};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    local_image_resize::{self, AttachmentImage},
    queue_worker,
    thumbnail_status::{FormatKey, stored_formats},
};

use super::{
    ActivityConfig, activity::ActivityPublisher, attachment_upload::Config,
    attachment_url::Selection, database::Database, message_send::MessageSendCache,
    message_thumbnail_preview,
};

pub(super) const QUEUE: &str = "thumbnail";
const MAX_WIDTH: i32 = 840;
const MAX_HEIGHT: i32 = 560;

#[derive(Deserialize)]
struct Job {
    id: i64,
}

struct ReadyImage {
    realm: i32,
    path: Selection,
    animated: bool,
    transcode: Option<FormatKey>,
}

fn variant(animated: bool) -> FormatKey {
    FormatKey {
        extension: "webp".into(),
        width: i64::from(MAX_WIDTH),
        height: i64::from(MAX_HEIGHT),
        animated,
    }
}

fn transcode_variant(landscape: bool) -> FormatKey {
    let (width, height) = if landscape {
        (4032, 3024)
    } else {
        (3024, 4032)
    };
    FormatKey {
        extension: "webp".into(),
        width,
        height,
        animated: false,
    }
}

pub async fn run(
    dsn: &str,
    activity: ActivityConfig<'_>,
    config: Config,
    cache: Option<MessageSendCache>,
) -> Result<(), Box<dyn Error>> {
    if !local_image_resize::available() {
        return Err("The native thumbnail worker requires libvips".into());
    }
    if let Some(cache) = &cache {
        cache.validate()?;
    }
    let config = Arc::new(config);
    loop {
        if let Err(error) = consume(dsn, activity, &config, cache.as_ref()).await {
            eprintln!("Native thumbnail worker disconnected: {error}");
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

async fn consume(
    dsn: &str,
    activity: ActivityConfig<'_>,
    config: &Arc<Config>,
    cache: Option<&MessageSendCache>,
) -> Result<(), Box<dyn Error>> {
    let database = Database::connect(dsn, false).await?;
    let publisher =
        ActivityPublisher::connect(activity, true, false, false, None, None, (false, false))
            .await?;
    queue_worker::consume(
        activity.url,
        QUEUE,
        1,
        std::future::pending(),
        async |batch| {
            let Ok(job) = serde_json::from_slice::<Job>(&batch[0].data) else {
                eprintln!("Ignoring malformed thumbnail job");
                return Ok(());
            };
            if let Some(ready) = process(&database, Arc::clone(config), job).await?
                && let Some(cache) = cache
            {
                notify(&database, &publisher, cache, ready).await?;
            }
            Ok(())
        },
    )
    .await
}

async fn notify(
    database: &Database,
    publisher: &ActivityPublisher,
    cache: &MessageSendCache,
    ready: ReadyImage,
) -> Result<(), Box<dyn Error>> {
    let path = ready.path.path_id();
    let filename = variant(ready.animated).filename();
    let url = format!("/user_uploads/thumbnail/{path}/{filename}");
    let transcoded = ready.transcode.as_ref().map(FormatKey::filename);
    let preview = message_thumbnail_preview::Preview {
        url: &url,
        animated: ready.animated,
        transcoded: transcoded.as_deref(),
    };
    message_thumbnail_preview::refresh(database, publisher, cache, ready.realm, path, &preview)
        .await
}

pub(super) fn configured(format: &FormatKey, frames: i32) -> bool {
    if format.animated && frames <= 1 {
        return false;
    }
    *format == variant(format.animated)
}

pub struct OnDemand {
    config: Arc<Config>,
    publisher: ActivityPublisher,
    cache: Option<MessageSendCache>,
    slots: tokio::sync::Semaphore,
}

impl OnDemand {
    pub async fn connect(
        activity: ActivityConfig<'_>,
        config: Config,
        cache: Option<MessageSendCache>,
    ) -> Result<Self, Box<dyn Error>> {
        if let Some(cache) = &cache {
            cache.validate()?;
        }
        let publisher =
            ActivityPublisher::connect(activity, true, false, false, None, None, (false, false))
                .await?;
        Ok(Self {
            config: Arc::new(config),
            publisher,
            cache,
            slots: tokio::sync::Semaphore::new(2),
        })
    }

    pub(super) async fn render(
        &self,
        database: &Database,
        id: i64,
    ) -> Result<bool, Box<dyn Error>> {
        let permit = self.slots.acquire().await?;
        let ready = process(database, Arc::clone(&self.config), Job { id }).await?;
        drop(permit);
        let Some(ready) = ready else {
            return Ok(false);
        };
        if let Some(cache) = &self.cache
            && let Err(error) = notify(database, &self.publisher, cache, ready).await
        {
            eprintln!("Could not publish the on-demand thumbnail update: {error}");
        }
        Ok(true)
    }
}

async fn process(
    database: &Database,
    config: Arc<Config>,
    job: Job,
) -> Result<Option<ReadyImage>, Box<dyn Error>> {
    let mut client = database.writer().await?;
    let tx = client.transaction().await?;
    // The attachment delete and thumbnail worker serialize through this row.
    // Replayed jobs will skip a deleted image or a previously committed variant.
    let Some(row) = tx
        .query_opt(
            "SELECT path_id, realm_id, content_type, frames, original_width_px, original_height_px,
                    thumbnail_metadata::text AS metadata
             FROM zulip.zerver_imageattachment WHERE id=$1 AND frames>0 FOR UPDATE",
            &[&job.id],
        )
        .await?
    else {
        return Ok(None);
    };
    let Some(path) = Selection::from_path_id(row.try_get("path_id")?) else {
        return Ok(None);
    };
    let Some(kind) = AttachmentImage::from_mime(row.try_get("content_type")?) else {
        return Ok(None);
    };
    let animated = row.try_get::<_, i32>("frames")? > 1;
    let landscape =
        row.try_get::<_, i32>("original_width_px")? >= row.try_get("original_height_px")?;
    let transcode = kind.needs_transcode().then(|| transcode_variant(landscape));
    let formats = serde_json::from_str(row.try_get("metadata")?)?;
    let Some(stored) = stored_formats(&formats) else {
        eprintln!(
            "Unsupported thumbnail metadata for image attachment {}",
            job.id
        );
        return Ok(None);
    };
    let missing: Vec<_> = std::iter::once(variant(false))
        .chain(animated.then(|| variant(true)))
        .chain(transcode.clone())
        .filter(|candidate| !stored.contains(candidate))
        .collect();
    let ready = ReadyImage {
        realm: row.try_get("realm_id")?,
        path,
        animated,
        transcode,
    };
    if missing.is_empty() {
        // A message may have queued this job while an earlier job was generating the image.
        return Ok(Some(ready));
    }
    let path_id = ready.path.path_id().to_owned();
    let metadata =
        tokio::task::spawn_blocking(move || write(&config, &path_id, kind, missing)).await??;
    if let Some(metadata) = metadata {
        tx.execute(
            "UPDATE zulip.zerver_imageattachment
             SET thumbnail_metadata = thumbnail_metadata || $2::text::jsonb WHERE id=$1",
            &[&job.id, &serde_json::to_string(&metadata)?],
        )
        .await?;
    } else {
        eprintln!(
            "Thumbnail source unavailable or invalid for image attachment {}",
            job.id
        );
        return Ok(None);
    }
    tx.commit().await?;
    Ok(Some(ready))
}

fn write(
    config: &Config,
    path: &str,
    kind: AttachmentImage,
    missing: Vec<FormatKey>,
) -> io::Result<Option<Vec<Value>>> {
    let storage = config.storage.root();
    let original = match storage.open_file(&format!("files/{path}")) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    original
        .take(config.max_file_bytes as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > config.max_file_bytes {
        return Ok(None);
    }
    let mut metadata = Vec::new();
    for target in missing {
        let Some((thumbnail, [width, height])) = local_image_resize::attachment_webp(
            &bytes,
            kind,
            target.width as i32,
            target.height as i32,
            target.animated,
        ) else {
            return Ok(None);
        };
        let filename = target.filename();
        storage.replace_file(&format!("files/thumbnail/{path}/{filename}"), &thumbnail)?;
        metadata.push(json!({
            "extension": "webp", "content_type": "image/webp", "max_width": target.width,
            "max_height": target.height, "animated": target.animated, "width": width, "height": height,
            "byte_size": thumbnail.len(),
        }));
    }
    Ok(Some(metadata))
}
