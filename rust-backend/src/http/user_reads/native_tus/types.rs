use std::collections::BTreeMap;

use axum::http::{HeaderMap, HeaderName, HeaderValue};
use serde::Deserialize;

#[derive(Clone, Copy, Deserialize)]
pub(super) enum Phase {
    #[serde(rename = "pre-create")]
    Create,
    #[serde(rename = "pre-finish")]
    Finish,
    #[serde(rename = "pre-terminate")]
    Terminate,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct Hook {
    #[serde(rename = "Type")]
    pub phase: Phase,
    pub event: Event,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct Event {
    pub upload: Upload,
    #[serde(rename = "HTTPRequest")]
    pub request: Request,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct Request {
    pub method: String,
    pub header: BTreeMap<String, Vec<String>>,
}

impl Request {
    pub(super) fn authentication_headers(&self) -> Option<HeaderMap> {
        let mut headers = HeaderMap::new();
        for (name, values) in &self.header {
            let name = HeaderName::from_bytes(name.as_bytes()).ok()?;
            if !matches!(
                name.as_str(),
                "cookie" | "origin" | "referer" | "authorization" | "x-zulip-upload-host"
            ) {
                continue;
            }
            for value in values {
                headers.append(name.clone(), HeaderValue::from_str(value).ok()?);
            }
        }
        Some(headers)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct Upload {
    #[serde(rename = "ID")]
    pub id: String,
    pub size: Option<u64>,
    pub offset: u64,
    pub size_is_deferred: bool,
    pub is_partial: bool,
    pub is_final: bool,
    #[serde(default)]
    pub meta_data: BTreeMap<String, String>,
}

impl Upload {
    pub(super) fn size(&self) -> Option<u64> {
        if self.size_is_deferred || self.is_partial || self.is_final {
            return None;
        }
        self.size
    }

    pub(super) fn entire_file_size(&self) -> Option<u64> {
        self.size().filter(|size| *size == self.offset)
    }
}
