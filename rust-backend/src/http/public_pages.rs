use std::{
    collections::HashMap,
    error::Error,
    fs::OpenOptions,
    io::Read,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
    sync::Arc,
};

use axum::{
    Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::get,
};
use serde::Deserialize;

use super::{
    database::Database, remote_sso_start::ordinary_browser, user_agent, video_call_create::origin,
};

const MAX_SNAPSHOT_BYTES: u64 = 16 * 1024 * 1024;
const ROOTS: [&str; 3] = ["/api/", "/policies/", "/integrations/"];
const CATEGORIES: &str = "/integrations/category/";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    format: u8,
    origin: String,
    realm_id: i32,
    realm_uuid: String,
    subdomain: String,
    default_language: String,
    pages: Vec<ExportedPage>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExportedPage {
    path: String,
    language: String,
    platform: String,
    headers: HashMap<String, String>,
    html: String,
}

struct Page {
    headers: HeaderMap,
    html: Bytes,
}

struct PublicPages {
    host: HeaderValue,
    realm_id: i32,
    realm_uuid: String,
    subdomain: String,
    default_language: String,
    pages: HashMap<String, HashMap<String, Variants>>,
}

#[derive(Default)]
struct Variants {
    mozilla: Option<Page>,
    unspecified: Option<Page>,
}

struct StateData {
    db: Database,
    pages: PublicPages,
}

pub async fn router(path: &Path, dsn: &str) -> Result<Router, Box<dyn Error>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || metadata.permissions().mode() & 0o077 != 0
        || metadata.len() > MAX_SNAPSHOT_BYTES
    {
        return Err("Public pages require a bounded, private snapshot file".into());
    }
    let mut raw = Vec::new();
    file.take(MAX_SNAPSHOT_BYTES + 1).read_to_end(&mut raw)?;
    if raw.len() as u64 > MAX_SNAPSHOT_BYTES {
        return Err("The public page snapshot exceeded its file limit".into());
    }
    let pages = PublicPages::from_snapshot(serde_json::from_slice(&raw)?)?;
    let routes = ROOTS.into_iter().fold(Router::new(), |router, path| {
        router.route(path, get(serve).fallback(fallback))
    });
    Ok(routes
        .route(
            &format!("{CATEGORIES}{{slug}}"),
            get(serve).fallback(fallback),
        )
        .with_state(Arc::new(StateData {
            db: Database::connect(dsn, true).await?,
            pages,
        })))
}

impl PublicPages {
    fn from_snapshot(snapshot: Snapshot) -> Result<Self, Box<dyn Error>> {
        let host = snapshot.origin.strip_prefix("https://");
        if snapshot.format != 1
            || host.is_none()
            || origin(&snapshot.origin).as_ref() != Some(&snapshot.origin)
            || snapshot.realm_id <= 0
            || snapshot.realm_uuid.is_empty()
            || !valid_slug(&snapshot.default_language)
            || snapshot.pages.is_empty()
        {
            return Err("Public pages require a supported HTTPS snapshot".into());
        }
        let mut pages = Self {
            host: HeaderValue::from_str(host.expect("checked HTTPS origin"))?,
            realm_id: snapshot.realm_id,
            realm_uuid: snapshot.realm_uuid,
            subdomain: snapshot.subdomain,
            default_language: snapshot.default_language,
            pages: HashMap::new(),
        };
        for page in snapshot.pages {
            if !(ROOTS.contains(&page.path.as_str())
                || page.path.strip_prefix(CATEGORIES).is_some_and(valid_slug))
                || !valid_slug(&page.language)
                || page.html.is_empty()
                || page.headers.get("content-language") != Some(&page.language)
                || page.headers.get("content-type").map(String::as_str)
                    != Some("text/html; charset=utf-8")
                || page.headers.get("vary").map(String::as_str) != Some("Accept-Language, Cookie")
            {
                return Err(
                    "Invalid path, language or response in the public page snapshot".into(),
                );
            }
            let mut headers = HeaderMap::new();
            for (name, value) in page.headers {
                if !matches!(
                    name.as_str(),
                    "cache-control"
                        | "content-language"
                        | "content-security-policy"
                        | "content-type"
                        | "referrer-policy"
                        | "vary"
                        | "x-content-type-options"
                        | "x-frame-options"
                ) {
                    return Err("Unexpected header in the public page snapshot".into());
                }
                headers.insert(
                    HeaderName::from_bytes(name.as_bytes())?,
                    HeaderValue::from_str(&value)?,
                );
            }
            headers.insert(header::CONTENT_LENGTH, HeaderValue::from(page.html.len()));
            let variants = pages
                .pages
                .entry(page.path)
                .or_default()
                .entry(page.language)
                .or_default();
            let variant = match page.platform.as_str() {
                "Mozilla" => &mut variants.mozilla,
                "Unspecified" => &mut variants.unspecified,
                _ => return Err("Unexpected browser in the public page snapshot".into()),
            };
            if variant
                .replace(Page {
                    headers,
                    html: Bytes::from(page.html),
                })
                .is_some()
            {
                return Err("Duplicate page variant in the public page snapshot".into());
            }
        }
        Ok(pages)
    }

    fn select(&self, uri: &Uri, headers: &HeaderMap) -> Option<&Page> {
        if headers.get(header::HOST) != Some(&self.host)
            || headers.get_all(header::HOST).iter().nth(1).is_some()
            || !ordinary_browser(headers)
            || [
                header::RANGE,
                header::IF_MATCH,
                header::IF_NONE_MATCH,
                header::IF_MODIFIED_SINCE,
                header::IF_UNMODIFIED_SINCE,
                header::IF_RANGE,
            ]
            .iter()
            .any(|name| headers.contains_key(name))
        {
            return None;
        }
        let mut languages = headers.get_all(header::ACCEPT_LANGUAGE).iter();
        let language = match languages.next() {
            Some(value) => value.to_str().ok()?,
            None => &self.default_language,
        };
        if languages.next().is_some() {
            return None;
        }
        let variants = self
            .pages
            .get(uri.path_and_query()?.as_str())?
            .get(language)?;
        match headers.get(header::USER_AGENT) {
            None => variants.unspecified.as_ref(),
            Some(value) => {
                let agent = user_agent::decode(value);
                let platform = user_agent::parse(&agent)?.name("name")?.as_str();
                (platform == "Mozilla")
                    .then_some(variants.mozilla.as_ref())
                    .flatten()
            }
        }
    }
}

fn valid_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        })
}

async fn serve(State(state): State<Arc<StateData>>, uri: Uri, headers: HeaderMap) -> Response {
    let Some(page) = state.pages.select(&uri, &headers) else {
        return fallback().await;
    };
    let Ok(db) = state.db.client().await else {
        return fallback().await;
    };
    let pages = &state.pages;
    let realm = db
        .query_opt(
            "SELECT 1 FROM zulip.zerver_realm
         WHERE id = $1 AND uuid::text = $2 AND string_id = $3 AND NOT deactivated",
            &[&pages.realm_id, &pages.realm_uuid, &pages.subdomain],
        )
        .await;
    if !matches!(realm, Ok(Some(_))) {
        return fallback().await;
    }
    (page.headers.clone(), page.html.clone()).into_response()
}

async fn fallback() -> Response {
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", "@zulip_django_public_pages")],
    )
        .into_response()
}
