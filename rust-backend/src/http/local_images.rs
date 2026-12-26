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
}

pub struct Config {
    pub(super) storage: Arc<LocalStorage>,
    pub(super) max_file_bytes: usize,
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
    let query = request.uri().query().map(str::to_owned);
    let mut multipart = Multipart::from_request(request, &()).await.ok()?;
    let mut fields = HashMap::new();
    let mut data = None;
    while let Some(field) = multipart.next_field().await.ok()? {
        if field.headers().contains_key("content-transfer-encoding") {
            return None;
        }
        if field.file_name().is_some() {
            if data.is_some() || field.content_type()? != "image/png" {
                return None;
            }
            let value = field.bytes().await.ok()?;
            if value.len() > max_bytes {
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
    AttachmentImage, Shape, attachment_dimensions, available, render,
};
