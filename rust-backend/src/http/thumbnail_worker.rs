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
    still: bool,
    animated: bool,
    transcode: Option<FormatKey>,
}

enum ImageUpdate {
    Ready(ReadyImage),
    Unrenderable { realm: i32, path: Selection },
}

struct WrittenVariant {
    format: FormatKey,
    metadata: Value,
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
            if let Some(update) = process(&database, Arc::clone(config), job).await?
                && let Some(cache) = cache
            {
                notify(&database, &publisher, cache, update).await?;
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
    update: ImageUpdate,
) -> Result<(), Box<dyn Error>> {
    let (realm, path, filename, animated, transcoded) = match update {
        ImageUpdate::Ready(ready) => (
            ready.realm,
            ready.path,
            Some(variant(ready.animated).filename()),
            ready.animated,
            ready.transcode.as_ref().map(FormatKey::filename),
        ),
        ImageUpdate::Unrenderable { realm, path } => (realm, path, None, false, None),
    };
    let path = path.path_id();
    let url = filename.map(|filename| format!("/user_uploads/thumbnail/{path}/{filename}"));
    let preview = url
        .as_deref()
        .map(|url| message_thumbnail_preview::Preview {
            url,
            animated,
            transcoded: transcoded.as_deref(),
        });
    message_thumbnail_preview::refresh(database, publisher, cache, realm, path, preview.as_ref())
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
        requested: &FormatKey,
    ) -> Result<bool, Box<dyn Error>> {
        let permit = self.slots.acquire().await?;
        let update = process(database, Arc::clone(&self.config), Job { id }).await?;
        drop(permit);
        let Some(update) = update else {
            return Ok(false);
        };
        let available = match &update {
            ImageUpdate::Ready(ready) if requested.animated => ready.animated,
            ImageUpdate::Ready(ready) => ready.still,
            ImageUpdate::Unrenderable { .. } => false,
        };
        if let Some(cache) = &self.cache
            && let Err(error) = notify(database, &self.publisher, cache, update).await
        {
            eprintln!("Could not publish the on-demand thumbnail update: {error}");
        }
        Ok(available)
    }
}

async fn process(
    database: &Database,
    config: Arc<Config>,
    job: Job,
) -> Result<Option<ImageUpdate>, Box<dyn Error>> {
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
    let Some(mut stored) = stored_formats(&formats) else {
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
    let realm = row.try_get("realm_id")?;
    if !missing.is_empty() {
        let needed = missing.len();
        let path_id = path.path_id().to_owned();
        let Some(generated) =
            tokio::task::spawn_blocking(move || write(&config, &path_id, kind, missing)).await??
        else {
            eprintln!(
                "Thumbnail source unavailable for image attachment {}",
                job.id
            );
            return Ok(None);
        };
        if generated.len() < needed {
            eprintln!(
                "Could not render all variants of image attachment {}",
                job.id
            );
        }
        if generated.is_empty() && stored.is_empty() {
            tx.execute(
                "DELETE FROM zulip.zerver_imageattachment WHERE id=$1",
                &[&job.id],
            )
            .await?;
            tx.commit().await?;
            return Ok(Some(ImageUpdate::Unrenderable { realm, path }));
        }
        let metadata: Vec<_> = generated
            .into_iter()
            .map(|variant| {
                stored.insert(variant.format);
                variant.metadata
            })
            .collect();
        if !metadata.is_empty() {
            tx.execute(
                "UPDATE zulip.zerver_imageattachment
                 SET thumbnail_metadata = thumbnail_metadata || $2::text::jsonb WHERE id=$1",
                &[&job.id, &serde_json::to_string(&metadata)?],
            )
            .await?;
        }
    }
    tx.commit().await?;
    let still = stored.contains(&variant(false));
    let animated = animated && stored.contains(&variant(true));
    Ok(
        (still || animated).then_some(ImageUpdate::Ready(ReadyImage {
            realm,
            path,
            still,
            animated,
            transcode: transcode.filter(|variant| stored.contains(variant)),
        })),
    )
}

fn write(
    config: &Config,
    path: &str,
    kind: AttachmentImage,
    missing: Vec<FormatKey>,
) -> io::Result<Option<Vec<WrittenVariant>>> {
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
            break;
        };
        let filename = target.filename();
        storage.replace_file(&format!("files/thumbnail/{path}/{filename}"), &thumbnail)?;
        metadata.push(WrittenVariant {
            metadata: json!({
                "extension": "webp", "content_type": "image/webp", "max_width": target.width,
                "max_height": target.height, "animated": target.animated, "width": width, "height": height,
                "byte_size": thumbnail.len(),
            }),
            format: target,
        });
    }
    Ok(Some(metadata))
}
