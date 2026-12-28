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
};

use super::{attachment_upload::Config, attachment_url::Selection, database::Database};

pub(super) const QUEUE: &str = "thumbnail";
const MAX_WIDTH: i32 = 840;
const MAX_HEIGHT: i32 = 560;

#[derive(Deserialize)]
struct Job {
    id: i64,
}

pub async fn run(dsn: &str, broker: &str, config: Config) -> Result<(), Box<dyn Error>> {
    if !local_image_resize::available() {
        return Err("The native thumbnail worker requires libvips".into());
    }
    let config = Arc::new(config);
    loop {
        if let Err(error) = consume(dsn, broker, &config).await {
            eprintln!("Native thumbnail worker disconnected: {error}");
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

async fn consume(dsn: &str, broker: &str, config: &Arc<Config>) -> Result<(), Box<dyn Error>> {
    let database = Database::connect(dsn, false).await?;
    queue_worker::consume(broker, QUEUE, 1, std::future::pending(), async |batch| {
        let Ok(job) = serde_json::from_slice::<Job>(&batch[0].data) else {
            eprintln!("Ignoring malformed thumbnail job");
            return Ok(());
        };
        process(&database, Arc::clone(config), job).await
    })
    .await
}

async fn process(database: &Database, config: Arc<Config>, job: Job) -> Result<(), Box<dyn Error>> {
    let mut client = database.writer().await?;
    let tx = client.transaction().await?;
    // The attachment delete and thumbnail worker serialize through this row.
    // Replayed jobs will skip a deleted image or a previously committed variant.
    let key = json!([{
        "extension": "webp", "max_width": MAX_WIDTH, "max_height": MAX_HEIGHT, "animated": false,
    }])
    .to_string();
    let Some(row) = tx
        .query_opt(
            "SELECT path_id, content_type FROM zulip.zerver_imageattachment
             WHERE id=$1 AND frames=1 AND content_type IN ('image/png','image/jpeg')
               AND NOT (thumbnail_metadata @> $2::text::jsonb)
             FOR UPDATE",
            &[&job.id, &key],
        )
        .await?
    else {
        return Ok(());
    };
    let Some(path) = Selection::from_path_id(row.try_get("path_id")?) else {
        return Ok(());
    };
    let kind = match row.try_get("content_type")? {
        "image/png" => AttachmentImage::Png,
        "image/jpeg" => AttachmentImage::Jpeg,
        _ => return Ok(()),
    };
    let metadata = tokio::task::spawn_blocking(move || write(&config, &path, kind)).await??;
    if let Some(metadata) = metadata {
        tx.execute(
            "UPDATE zulip.zerver_imageattachment
             SET thumbnail_metadata = thumbnail_metadata || $2::text::jsonb WHERE id=$1",
            &[&job.id, &metadata.to_string()],
        )
        .await?;
    } else {
        eprintln!(
            "Thumbnail source unavailable or invalid for image attachment {}",
            job.id
        );
    }
    tx.commit().await?;
    Ok(())
}

fn write(config: &Config, path: &Selection, kind: AttachmentImage) -> io::Result<Option<Value>> {
    let storage = config.storage.root();
    let path = path.path_id();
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
    let Some((thumbnail, [width, height])) =
        local_image_resize::attachment_webp(&bytes, kind, MAX_WIDTH, MAX_HEIGHT)
    else {
        return Ok(None);
    };
    storage.replace_file(
        &format!("files/thumbnail/{path}/{MAX_WIDTH}x{MAX_HEIGHT}.webp"),
        &thumbnail,
    )?;
    Ok(Some(json!([{
        "extension": "webp", "content_type": "image/webp", "max_width": MAX_WIDTH,
        "max_height": MAX_HEIGHT, "animated": false, "width": width, "height": height,
        "byte_size": thumbnail.len(),
    }])))
}
