use axum::{
    body::Bytes,
    extract::{FromRequest, Multipart, Request},
};
use serde::Deserialize;
use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

use super::{form::Form, local_storage::LocalStorage};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileSettings {
    #[serde(alias = "local_avatars_root")]
    local_root: PathBuf,
    max_file_bytes: usize,
    #[serde(default)]
    allow_jpeg: bool,
}

pub struct Config {
    pub(super) storage: Arc<LocalStorage>,
    pub(super) max_file_bytes: usize,
    pub(super) allow_jpeg: bool,
}

impl Config {
    pub fn from_file(path: &Path) -> io::Result<Self> {
        let input: FileSettings = serde_json::from_slice(&std::fs::read(path)?)?;
        input
            .max_file_bytes
            .checked_add(64 * 1024)
            .filter(|_| input.max_file_bytes > 0)
            .ok_or_else(|| io::Error::other("Invalid maximum image upload size"))?;
        if !available() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Local image uploads need libvips 42",
            ));
        }
        Ok(Self {
            storage: Arc::new(LocalStorage::open(&input.local_root)?),
            max_file_bytes: input.max_file_bytes,
            allow_jpeg: input.allow_jpeg,
        })
    }

    pub(super) fn body_limit(&self) -> usize {
        self.max_file_bytes + 64 * 1024
    }
}

pub(super) async fn read_png(
    request: Request,
    max_bytes: usize,
    extra_fields: &[&str],
) -> Option<(Bytes, Form)> {
    read_image(request, max_bytes, extra_fields, false).await
}

pub(super) async fn read_image(
    request: Request,
    max_bytes: usize,
    extra_fields: &[&str],
    allow_jpeg: bool,
) -> Option<(Bytes, Form)> {
    let query = request.uri().query().map(str::to_owned);
    let mut multipart = Multipart::from_request(request, &()).await.ok()?;
    let mut fields = HashMap::new();
    let mut data = None;
    while let Some(field) = multipart.next_field().await.ok()? {
        if field.headers().contains_key("content-transfer-encoding") {
            return None;
        }
        if field.file_name().is_some() {
            let signature: &[u8] = match field.content_type()? {
                "image/png" => b"\x89PNG\r\n\x1a\n",
                "image/jpeg" if allow_jpeg => b"\xff\xd8\xff",
                _ => return None,
            };
            if data.is_some() {
                return None;
            }
            let value = field.bytes().await.ok()?;
            if value.len() > max_bytes || !value.starts_with(signature) {
                return None;
            }
            data = Some(value);
        } else {
            let name = field.name()?.to_owned();
            if fields.contains_key(&name)
                || !(matches!(name.as_str(), "client" | "csrfmiddlewaretoken")
                    || extra_fields.contains(&name.as_str()))
            {
                return None;
            }
            let value = field.text().await.ok()?;
            if value.len() > 4096 {
                return None;
            }
            fields.insert(name, value);
        }
    }
    Some((
        data?,
        Form::from_multipart_fields(query.as_deref(), fields).ok()?,
    ))
}

pub(super) use crate::local_image_resize::{
    AttachmentImage, Shape, attachment_dimensions, available, render, render_upload,
};
