use std::{
    collections::HashMap,
    error::Error,
    fs::OpenOptions,
    io::Read,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
    sync::Arc,
    time::{Duration, SystemTime},
};

use axum::{
    Router,
    body::Bytes,
    extract::{Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use serde::Deserialize;

use super::{
    csrf, database::Database, remote_sso_start::ordinary_browser, user_agent,
    video_call_create::origin,
};

const MAX_SNAPSHOT_BYTES: u64 = 16 * 1024 * 1024;
const ROOTS: [&str; 3] = ["/api/", "/policies/", "/integrations/"];
const CATEGORIES: &str = "/integrations/category/";
const LOGIN: [&str; 2] = ["/login/", "/accounts/login/"];
const ACCOUNT_FORMS: [&str; 2] = ["/register/", "/accounts/home/"];
const CREATION_FORMS: [&str; 2] = ["/new/", "/new/demo/"];
const RECOVERY_FORMS: [&str; 3] = [
    "/accounts/password/reset/",
    "/accounts/find/",
    "/accounts/go/",
];
const RECOVERY_STATUS: [&str; 2] = ["/accounts/password/reset/done/", "/accounts/password/done/"];
const SIGNUP_CONFIRMATION_PREFIX: &str = "/accounts/do_confirm/";
const SIGNUP_CONFIRMATION: &str = "/accounts/do_confirm/{key}";
const SIGNUP_KEY_SLOT: &str = "{{ZULIP_SIGNUP_CONFIRMATION_KEY}}";
const CSRF_FIELD: &str = " name=\"csrfmiddlewaretoken\" value=\"{{ZULIP_CSRF_TOKEN}}\"";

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
    auth: Option<AuthSettings>,
    creation_root_realm_exists: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AuthSettings {
    realm_revision: String,
    cookie_name: String,
    cookie_age: u32,
    same_site: String,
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
    auth_form: bool,
    login: bool,
    requires_realm_revision: bool,
    creation: bool,
}

struct PublicPages {
    host: HeaderValue,
    realm_id: i32,
    realm_uuid: String,
    subdomain: String,
    default_language: String,
    pages: HashMap<String, HashMap<String, Variants>>,
    auth: Option<AuthSettings>,
    creation_root_realm_exists: Option<bool>,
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
    router_with_browser_redirects(path, dsn, None).await
}

pub async fn router_with_browser_redirects(
    path: &Path,
    dsn: &str,
    browser_redirects: Option<Router>,
) -> Result<Router, Box<dyn Error>> {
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
    let state = Arc::new(StateData {
        db: Database::connect(dsn, true).await?,
        pages: PublicPages::from_snapshot(serde_json::from_slice(&raw)?)?,
    });
    let mut paths = ROOTS.to_vec();
    paths.extend(ACCOUNT_FORMS);
    paths.extend(CREATION_FORMS);
    paths.extend(RECOVERY_FORMS);
    paths.extend(RECOVERY_STATUS);
    if browser_redirects.is_none() {
        paths.extend(LOGIN);
    }
    let routes = paths.into_iter().fold(Router::new(), |router, path| {
        router.route(path, get(serve).fallback(fallback))
    });
    let routes = if state.pages.pages.contains_key(SIGNUP_CONFIRMATION) {
        routes.route(SIGNUP_CONFIRMATION, get(serve).fallback(fallback))
    } else {
        routes
    };
    let routes = routes.route(
        &format!("{CATEGORIES}{{slug}}"),
        get(serve).fallback(fallback),
    );
    let routes = ROOTS.into_iter().fold(routes, |router, root| {
        router.route(&format!("{root}{{article}}"), get(serve).fallback(fallback))
    });
    let routes = [
        "/{language}/integrations/",
        "/{language}/integrations/category/{slug}",
        "/{language}/integrations/{article}",
    ]
    .into_iter()
    .fold(routes, |router, path| {
        router.route(path, get(serve).fallback(fallback))
    });
    let mut localized_forms = ACCOUNT_FORMS.to_vec();
    localized_forms.extend(CREATION_FORMS);
    localized_forms.extend(RECOVERY_FORMS);
    localized_forms.extend(RECOVERY_STATUS);
    if browser_redirects.is_none() {
        localized_forms.extend(LOGIN);
    }
    let routes = localized_forms.into_iter().fold(routes, |router, path| {
        router.route(
            &format!("/{{language}}{path}"),
            get(serve).fallback(fallback),
        )
    });
    let routes = routes.with_state(Arc::clone(&state));
    Ok(match browser_redirects {
        Some(browser) if state.pages.auth.is_some() => routes.merge(browser.route_layer(
            middleware::from_fn_with_state(state, serve_login_or_redirect),
        )),
        Some(browser) => routes.merge(browser),
        None => routes,
    })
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
            || snapshot.auth.as_ref().is_some_and(|auth| !auth.valid())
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
            auth: snapshot.auth,
            creation_root_realm_exists: snapshot.creation_root_realm_exists,
        };
        for page in snapshot.pages {
            let localized = localized_page_path(&page.path);
            let path = localized.map(|(_, path)| path).unwrap_or(&page.path);
            let login = LOGIN.contains(&path);
            let creation = CREATION_FORMS.contains(&path);
            let signup_confirmation = path == SIGNUP_CONFIRMATION;
            let auth_form = login
                || signup_confirmation
                || ACCOUNT_FORMS.contains(&path)
                || RECOVERY_FORMS.contains(&path)
                || creation;
            let requires_realm_revision = auth_form || RECOVERY_STATUS.contains(&path);
            let vary = page.headers.get("vary").map(String::as_str);
            let valid_vary = if localized.is_some() {
                vary == Some("Cookie")
            } else {
                vary == Some("Accept-Language, Cookie")
                    || (auth_form && vary == Some("Cookie, Accept-Language"))
            };
            if !(ROOTS.contains(&path)
                || path.strip_prefix(CATEGORIES).is_some_and(valid_slug)
                || valid_article(path)
                || (requires_realm_revision && pages.auth.is_some()))
                || localized.is_some_and(|(language, _)| language != page.language)
                || (creation && pages.creation_root_realm_exists.is_none())
                || page.html.matches(CSRF_FIELD).count()
                    != if login { 2 } else { usize::from(auth_form) }
                || page.html.matches(SIGNUP_KEY_SLOT).count()
                    != if signup_confirmation { 2 } else { 0 }
                || !valid_slug(&page.language)
                || page.html.is_empty()
                || page.headers.get("content-language") != Some(&page.language)
                || page.headers.get("content-type").map(String::as_str)
                    != Some("text/html; charset=utf-8")
                || !valid_vary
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
                    auth_form,
                    login,
                    requires_realm_revision,
                    creation,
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
        let localized = localized_page_path(uri.path());
        let path = localized.map_or(uri.path(), |(_, path)| path);
        let language = match localized {
            Some((language, _)) => language,
            None => {
                let mut languages = headers.get_all(header::ACCEPT_LANGUAGE).iter();
                let first = languages.next();
                if languages.next().is_some() {
                    return None;
                }
                match first {
                    Some(value) => value.to_str().ok()?,
                    None => &self.default_language,
                }
            }
        };
        if CREATION_FORMS.contains(&path) {
            let mut accept = headers.get_all(header::ACCEPT_LANGUAGE).iter();
            if accept.next().and_then(|value| value.to_str().ok()) != Some(language)
                || accept.next().is_some()
            {
                return None;
            }
        }
        let lookup_path = if let Some(token) = uri.path().strip_prefix(SIGNUP_CONFIRMATION_PREFIX) {
            if uri.query().is_some()
                || token.len() != 24
                || !token
                    .bytes()
                    .all(|byte| matches!(byte, b'a'..=b'z' | b'2'..=b'7'))
            {
                return None;
            }
            SIGNUP_CONFIRMATION
        } else {
            uri.path_and_query()?.as_str()
        };
        let variants = self.pages.get(lookup_path)?.get(language)?;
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

impl AuthSettings {
    fn valid(&self) -> bool {
        self.realm_revision.parse::<u32>().is_ok()
            && (1..=64).contains(&self.cookie_name.len())
            && self
                .cookie_name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            && (1..=i32::MAX as u32).contains(&self.cookie_age)
            && matches!(self.same_site.as_str(), "Lax" | "Strict")
    }

    fn render(&self, page: &Page, signup_key: Option<&str>) -> Option<Response> {
        let (secret, token) = csrf::new_cookie_and_form_token();
        let now = SystemTime::now();
        let expires =
            httpdate::fmt_http_date(now + Duration::from_secs(u64::from(self.cookie_age)));
        let cookie = HeaderValue::from_str(&format!(
            "{}={secret}; expires={expires}; HttpOnly; Max-Age={}; Path=/; SameSite={}; Secure",
            self.cookie_name, self.cookie_age, self.same_site
        ))
        .ok()?;
        let mut headers = page.headers.clone();
        headers.insert(header::SET_COOKIE, cookie);
        if page.login {
            headers.insert(
                header::EXPIRES,
                HeaderValue::from_str(&httpdate::fmt_http_date(now)).ok()?,
            );
        }
        let html = std::str::from_utf8(&page.html).ok()?.replace(
            CSRF_FIELD,
            &format!(" name=\"csrfmiddlewaretoken\" value=\"{token}\""),
        );
        let html = match signup_key {
            Some(key) => html.replace(SIGNUP_KEY_SLOT, key),
            None => html,
        };
        headers.insert(header::CONTENT_LENGTH, HeaderValue::from(html.len()));
        Some((headers, html).into_response())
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

fn valid_article(path: &str) -> bool {
    ROOTS.into_iter().any(|root| {
        path.strip_prefix(root).is_some_and(|article| {
            (1..=100).contains(&article.len())
                && article
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        })
    })
}

fn localized_page_path(path: &str) -> Option<(&str, &str)> {
    if LOGIN.contains(&path) {
        return None;
    }
    let (language, _) = path.strip_prefix('/')?.split_once('/')?;
    let unprefixed = path.get(language.len() + 1..)?;
    let is_integration = unprefixed.starts_with("/integrations/")
        && (unprefixed == "/integrations/"
            || unprefixed.strip_prefix(CATEGORIES).is_some_and(valid_slug)
            || valid_article(unprefixed));
    (valid_slug(language)
        && (is_integration
            || LOGIN.contains(&unprefixed)
            || ACCOUNT_FORMS.contains(&unprefixed)
            || CREATION_FORMS.contains(&unprefixed)
            || RECOVERY_FORMS.contains(&unprefixed)
            || RECOVERY_STATUS.contains(&unprefixed)))
    .then_some((language, unprefixed))
}

async fn serve(State(state): State<Arc<StateData>>, uri: Uri, headers: HeaderMap) -> Response {
    match load_page(&state, &uri, &headers).await {
        Some(response) => response,
        None => fallback().await,
    }
}

async fn serve_login_or_redirect(
    State(state): State<Arc<StateData>>,
    request: Request,
    next: Next,
) -> Response {
    let uri = request.uri();
    let path = localized_page_path(uri.path()).map_or(uri.path(), |(_, path)| path);
    if LOGIN.contains(&path)
        && matches!(request.method(), &Method::GET | &Method::HEAD)
        && let Some(mut response) = load_page(&state, uri, request.headers()).await
    {
        if request.method() == Method::HEAD {
            *response.body_mut() = axum::body::Body::empty();
        }
        return response;
    }
    next.run(request).await
}

async fn load_page(state: &StateData, uri: &Uri, headers: &HeaderMap) -> Option<Response> {
    let page = state.pages.select(uri, headers)?;
    let revision = if page.requires_realm_revision {
        Some(state.pages.auth.as_ref()?.realm_revision.as_str())
    } else {
        None
    };
    let db = state.db.client().await.ok()?;
    let pages = &state.pages;
    db.query_opt(
        "SELECT 1 FROM zulip.zerver_realm
         WHERE id = $1 AND uuid::text = $2 AND string_id = $3 AND NOT deactivated
               AND ($4::text IS NULL OR xmin::text = $4)
               AND ($5::boolean IS NULL OR $5 = (
                   SELECT EXISTS(SELECT 1 FROM zulip.zerver_realm WHERE string_id = '')
               ))",
        &[
            &pages.realm_id,
            &pages.realm_uuid,
            &pages.subdomain,
            &revision,
            &pages.creation_root_realm_exists.filter(|_| page.creation),
        ],
    )
    .await
    .ok()??;
    let signup_key = uri.path().strip_prefix(SIGNUP_CONFIRMATION_PREFIX);
    if let Some(key) = signup_key {
        db.query_opt(
            "SELECT 1 FROM zulip.confirmation_confirmation c
             JOIN zulip.django_content_type t ON t.id = c.content_type_id
             JOIN zulip.zerver_preregistrationuser u ON u.id = c.object_id
             WHERE c.confirmation_key = $1 AND c.type IN (1, 2)
               AND c.realm_id = $2 AND u.realm_id = $2
               AND t.app_label = 'zerver' AND t.model = 'preregistrationuser'
               AND (c.expiry_date IS NULL OR c.expiry_date >= statement_timestamp())
               AND u.status = 0 AND u.created_user_id IS NULL
               AND (SELECT count(*) FROM zulip.confirmation_confirmation
                    WHERE confirmation_key = $1 AND type IN (1, 2, 7)) = 1
               AND NOT EXISTS (
                   SELECT 1 FROM zulip.confirmation_confirmation other
                   WHERE other.content_type_id = c.content_type_id
                     AND other.object_id = c.object_id AND other.id <> c.id
               )",
            &[&key, &pages.realm_id],
        )
        .await
        .ok()??;
    }
    if page.auth_form {
        return state.pages.auth.as_ref()?.render(page, signup_key);
    }
    Some((page.headers.clone(), page.html.clone()).into_response())
}

async fn fallback() -> Response {
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", "@zulip_django_public_pages")],
    )
        .into_response()
}
