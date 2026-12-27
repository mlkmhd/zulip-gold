use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

use axum::{
    body::Bytes,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Deserialize;

use super::{local_images, local_storage::LocalStorage, realm_assets::Asset};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileSettings {
    local_root: PathBuf,
    max_icon_bytes: usize,
    max_logo_bytes: usize,
    #[serde(default)]
    allow_jpeg: bool,
}

pub struct Config {
    pub(super) storage: Arc<LocalStorage>,
    max_icon_bytes: usize,
    max_logo_bytes: usize,
    pub(super) allow_jpeg: bool,
}

impl Config {
    pub fn from_file(path: &Path) -> io::Result<Self> {
        let input: FileSettings = serde_json::from_slice(&std::fs::read(path)?)?;
        if input.max_icon_bytes == 0
            || input.max_logo_bytes == 0
            || input
                .max_icon_bytes
                .max(input.max_logo_bytes)
                .checked_add(64 * 1024)
                .is_none()
        {
            return Err(io::Error::other("Invalid realm image upload size"));
        }
        if !local_images::available() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Realm image uploads require libvips 42",
            ));
        }
        Ok(Self {
            storage: Arc::new(LocalStorage::open(&input.local_root)?),
            max_icon_bytes: input.max_icon_bytes,
            max_logo_bytes: input.max_logo_bytes,
            allow_jpeg: input.allow_jpeg,
        })
    }

    pub(super) fn max_bytes(&self, icon: bool) -> usize {
        if icon {
            self.max_icon_bytes
        } else {
            self.max_logo_bytes
        }
    }
}

pub(super) struct Images {
    pub original: Bytes,
    pub rendered: Vec<u8>,
    pub basename: &'static str,
    pub realm: i32,
}

impl Images {
    pub async fn render(realm: i32, asset: Asset, original: Bytes) -> Option<Self> {
        let (basename, shape) = match asset {
            Asset::Icon => ("icon", local_images::Shape::Square(100)),
            Asset::Logo { night } => (
                if night { "night_logo" } else { "logo" },
                local_images::Shape::FitDown {
                    width: 1000,
                    height: 100,
                },
            ),
        };
        tokio::task::spawn_blocking(move || {
            let [rendered] = local_images::render_upload(&original, [shape])?;
            Some(Self {
                original,
                rendered,
                basename,
                realm,
            })
        })
        .await
        .ok()?
    }

    pub async fn save(self, storage: Arc<LocalStorage>) -> io::Result<()> {
        tokio::task::spawn_blocking(move || {
            let stem = format!("{}/realm/{}", self.realm, self.basename);
            storage.replace_file(&format!("{stem}.original"), &self.original)?;
            storage.replace_file(&format!("{stem}.png"), &self.rendered)
        })
        .await?
    }
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let target = if browser {
        "@zulip_django_realm_asset_upload_web"
    } else {
        "@zulip_django_realm_asset_upload_api"
    };
    (StatusCode::NOT_IMPLEMENTED, [("x-accel-redirect", target)]).into_response()
}
