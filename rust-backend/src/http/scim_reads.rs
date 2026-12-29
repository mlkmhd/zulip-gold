use std::{
    collections::BTreeMap,
    error::Error,
    fs::File,
    io::{self, Read, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::Arc,
};

use axum::{
    Router,
    body::to_bytes,
    extract::{Path as RoutePath, Request, State},
    http::{HeaderMap, Method, StatusCode, Uri, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{any, get, post},
};
use ctutils::CtEq;
use serde::{Deserialize, Serialize};
use serde_json::ser::{Formatter, Serializer};
use sha2::{Digest, Sha256};
use tokio_postgres::{Client, GenericClient, Row, types::ToSql};

use super::{
    ActivityConfig, ScheduledWriteConfig, SessionConfig, activity::ActivityPublisher,
    api_key_write::CacheManifest, database::Database, form::Form, locale::Locales,
    session::Sessions, video_call_create::origin,
};

mod group_create;
mod group_membership;
mod group_rename;
mod group_write;
mod patch;
mod user_audiences;
mod user_custom_fields;
pub(super) mod user_custom_write;
pub(super) mod user_email;
pub(super) mod user_notice;
mod user_patch;
mod user_provision;
mod user_role;

const USERS: &str = "/scim/v2/Users";
const USER_SEARCH: &str = "/scim/v2/Users/.search";
const SEARCH_SCHEMA: &str = "urn:ietf:params:scim:api:messages:2.0:SearchRequest";
const MAX_SEARCH_BYTES: usize = 4096;
const GROUPS: &str = "/scim/v2/Groups";
const USER_SCHEMA: &str = "urn:ietf:params:scim:schemas:core:2.0:User";
const GROUP_SCHEMA: &str = "urn:ietf:params:scim:schemas:core:2.0:Group";
const ERROR_SCHEMA: &str = "urn:ietf:params:scim:api:messages:2.0:Error";
const USER_DELETE_ERROR: &str = concat!(
    r#"{"schemas": ["urn:ietf:params:scim:api:messages:2.0:Error"], "detail": "DELETE operation not supported. "#,
    r#"Use PUT or PATCH to modify the \"active\" attribute instead.", "status": 400}"#,
);
const LIST_SCHEMA: &str = "urn:ietf:params:scim:api:messages:2.0:ListResponse";
const MAX_POLICY_BYTES: u64 = 4096;
const MAX_GROUP_ROWS: i64 = 10_000;
const DEFAULT_PAGE_SIZE: i64 = 50;
const MAX_PAGE_SIZE: i64 = 100;
const UNSUPPORTED_ROUTES: &[&str] = &[
    "/scim/v2/",
    "/scim/v2/.search",
    "/scim/v2/Groups/.search",
    "/scim/v2/Me",
    "/scim/v2/ServiceProviderConfig",
    "/scim/v2/ResourceTypes",
    "/scim/v2/ResourceTypes/{id}",
    "/scim/v2/Schemas",
    "/scim/v2/Schemas/{id}",
    "/scim/v2/Bulk",
];

const USER_FIELDS: &str = r#"
    u.id, u.delivery_email::text, u.full_name, u.is_active, u.role,
    to_char(u.date_joined AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS')
      || CASE WHEN EXTRACT(MICROSECONDS FROM u.date_joined)::bigint % 1000000 = 0
              THEN '' ELSE '.' || to_char(u.date_joined AT TIME ZONE 'UTC', 'US') END
      || '+00:00' AS created"#;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    origin: String,
    realm_id: i32,
    realm_uuid: String,
    realm_subdomain: String,
    client_name: String,
    authorization_digest: [u8; 32],
    name_formatted: bool,
    #[serde(default)]
    group_writes: bool,
    #[serde(default)]
    custom_profile_fields: BTreeMap<String, String>,
    custom_profile_field_order: Option<Vec<String>>,
    #[serde(default)]
    user_creation: bool,
    #[serde(default)]
    restricted_user_profile: Option<super::user_create::RestrictedProfile>,
    #[serde(default)]
    create_guests_without_streams: bool,
    #[serde(default)]
    user_reactivation: bool,
    #[serde(default)]
    user_role_changes: bool,
    role_notification_bot: Option<String>,
    name_notification_bot: Option<String>,
    custom_profile_notification_bot: Option<String>,
    #[serde(default)]
    user_deactivation: Option<UserDeactivationPolicy>,
    #[serde(default)]
    user_email_avatar: Option<user_email::AvatarPolicy>,
    #[serde(default)]
    user_email_changes: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UserDeactivationPolicy {
    session_cache_key_prefix: Option<String>,
}

impl Policy {
    fn load(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file()
            || metadata.permissions().mode() & 0o077 != 0
            || metadata.len() > MAX_POLICY_BYTES
        {
            return Err(io::Error::other("SCIM requires a private policy file"));
        }
        let mut bytes = Vec::new();
        file.take(MAX_POLICY_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_POLICY_BYTES {
            return Err(io::Error::other("SCIM policy file is too large"));
        }
        let policy: Self = serde_json::from_slice(&bytes)?;
        if !policy.origin.starts_with("https://")
            || origin(&policy.origin).as_deref() != Some(&policy.origin)
            || policy.realm_id <= 0
            || policy.realm_uuid.is_empty()
            || policy.client_name.is_empty()
            || policy.client_name.chars().any(char::is_control)
            || policy.authorization_digest == [0; 32]
            || !user_custom_fields::valid(&policy.custom_profile_fields)
            || policy
                .custom_profile_field_order
                .as_ref()
                .is_some_and(|order| {
                    order.len() != policy.custom_profile_fields.len()
                        || !policy
                            .custom_profile_fields
                            .values()
                            .all(|attr| order.contains(attr))
                })
        {
            return Err(io::Error::other("Invalid SCIM read policy"));
        }
        Ok(policy)
    }

    fn allows(&self, headers: &HeaderMap) -> bool {
        let mut hosts = headers.get_all(header::HOST).iter();
        let Some(host) = hosts.next() else {
            return false;
        };
        if hosts.next().is_some()
            || self.origin.strip_prefix("https://").map(str::as_bytes) != Some(host.as_bytes())
        {
            return false;
        }
        let mut credentials = headers.get_all(header::AUTHORIZATION).iter();
        let Some(credential) = credentials.next() else {
            return false;
        };
        let actual: [u8; 32] = Sha256::digest(credential.as_bytes()).into();
        credentials.next().is_none() && bool::from(self.authorization_digest.ct_eq(&actual))
    }
}

struct Reads {
    policy_path: PathBuf,
    database: Database,
    write_activity: Option<ActivityPublisher>,
    group_writes: GroupWrites,
    users: UserWriteState,
}

#[derive(Default)]
struct UserWriteState {
    creation: Option<UserCreation>,
    name_cache: Option<CacheManifest>,
    require_name_policy: bool,
    role_cache: Option<CacheManifest>,
    profile_messages: Option<ProfileMessages>,
    email: Option<user_email::EmailWrites>,
    require_email_policy: bool,
    reactivation_cache: Option<CacheManifest>,
    deactivation: Option<UserDeactivation>,
}

struct UserDeactivation {
    cache: CacheManifest,
    sessions: Sessions,
}

impl Reads {
    fn custom_profile_messages(&self, policy: &Policy) -> Option<&ProfileMessages> {
        self.users.profile_messages.as_ref().filter(|messages| {
            messages.custom_fields && policy.custom_profile_notification_bot.is_some()
        })
    }

    async fn authorized_policy(&self, headers: &HeaderMap) -> Option<Policy> {
        if headers.contains_key(header::COOKIE) || headers.contains_key(header::TRANSFER_ENCODING) {
            return None;
        }
        let policy_path = self.policy_path.clone();
        let policy = tokio::task::spawn_blocking(move || Policy::load(&policy_path))
            .await
            .ok()?
            .ok()?;
        policy.allows(headers).then_some(policy)
    }

    async fn authorize(&self, headers: &HeaderMap) -> Option<(Policy, Arc<Client>)> {
        let policy = self.authorized_policy(headers).await?;
        Some((policy, self.database.client().await.ok()?))
    }
}

pub async fn router(database: &str, policy_path: &Path) -> Result<Router, Box<dyn Error>> {
    router_with_activity(
        database,
        policy_path,
        None,
        GroupWrites::default(),
        UserWriteState::default(),
    )
    .await
}

pub fn with_native_auth(routes: Router, policy_path: &Path) -> Router {
    routes.route_layer(middleware::from_fn_with_state(
        policy_path.to_owned(),
        authenticate_native,
    ))
}

async fn authenticate_native(
    State(policy_path): State<PathBuf>,
    request: Request,
    next: Next,
) -> Response {
    let policy = tokio::task::spawn_blocking(move || Policy::load(&policy_path)).await;
    let Ok(Ok(policy)) = policy else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    if !policy.allows(request.headers()) {
        return (
            StatusCode::UNAUTHORIZED,
            [
                (header::WWW_AUTHENTICATE, r#"Basic realm="django-scim2""#),
                (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                (
                    header::CONTENT_LANGUAGE,
                    Locales::for_request(request.headers()),
                ),
                (header::VARY, "Accept-Language"),
            ],
        )
            .into_response();
    }
    let mut response = next.run(request).await;
    response.headers_mut().remove("x-accel-redirect");
    response
}

#[derive(Clone, Copy, Default)]
pub struct GroupWrites {
    pub create: bool,
    pub rename: bool,
    pub membership: bool,
    pub require_policy: bool,
}

#[derive(Default)]
pub struct UserWrites<'a> {
    pub creation: Option<UserCreation>,
    pub name_cache: Option<&'a Path>,
    pub require_name_policy: bool,
    pub role_cache: Option<&'a Path>,
    pub profile_messages: Option<ProfileMessages>,
    pub email: Option<UserEmailFiles<'a>>,
    pub require_email_policy: bool,
    pub reactivation_cache: Option<&'a Path>,
    pub deactivation: Option<(&'a Path, SessionConfig<'a>)>,
}

pub struct ProfileMessages {
    settings: ScheduledWriteConfig,
    locales: Locales,
    roles: bool,
    names: bool,
    custom_fields: bool,
}

impl ProfileMessages {
    pub fn load(
        settings: ScheduledWriteConfig,
        locale_dir: &Path,
        roles: bool,
        names: bool,
        custom_fields: bool,
    ) -> Result<Self, Box<dyn Error>> {
        let locales = if locale_dir.try_exists()? {
            Locales::load(locale_dir)?
        } else {
            Locales::default()
        };
        Ok(Self {
            settings,
            locales,
            roles,
            names,
            custom_fields,
        })
    }
}

pub struct UserEmailFiles<'a> {
    pub cache: &'a Path,
    pub disposable_domains: Option<&'a Path>,
}

pub struct UserCreation {
    policy: super::user_create::Policy,
    messages: ScheduledWriteConfig,
    disposable_domains: Option<user_email::DisposableDomains>,
}

impl UserCreation {
    pub fn from_file(path: &Path, messages: ScheduledWriteConfig) -> Result<Self, Box<dyn Error>> {
        messages.validate()?;
        if messages.send_cache.is_none() || messages.cross_realm_bot_emails.is_none() {
            return Err("SCIM user creation requires the welcome-message configuration".into());
        }
        Ok(Self {
            policy: super::user_create::Policy::from_file(path)?,
            messages,
            disposable_domains: None,
        })
    }

    pub fn with_native_mail(mut self, welcome_delivery: bool) -> Self {
        self.policy = self
            .policy
            .with_native_mail(true)
            .with_welcome_delivery(welcome_delivery);
        self
    }

    pub fn with_native_avatar_storage(
        mut self,
        upload: &super::local_images::Config,
        profiles: &super::own_profile::ProfileReadRehearsal,
    ) -> Self {
        let avatars =
            super::generated_avatar::GeneratedAvatars::for_local_storage(upload, profiles)
                .map(Arc::new);
        self.policy = self.policy.with_generated_avatars(avatars);
        self
    }

    pub fn with_disposable_domains(mut self, path: Option<&Path>) -> io::Result<Self> {
        self.disposable_domains = path.map(user_email::DisposableDomains::load).transpose()?;
        Ok(self)
    }
}

pub async fn router_with_group_create(
    database: &str,
    policy_path: &Path,
    activity: ActivityConfig<'_>,
) -> Result<Router, Box<dyn Error>> {
    router_with_group_writes(
        database,
        policy_path,
        activity,
        GroupWrites {
            create: true,
            ..GroupWrites::default()
        },
    )
    .await
}

pub async fn router_with_group_writes(
    database: &str,
    policy_path: &Path,
    activity: ActivityConfig<'_>,
    writes: GroupWrites,
) -> Result<Router, Box<dyn Error>> {
    router_with_writes(database, policy_path, activity, writes, None).await
}

pub async fn router_with_writes(
    database: &str,
    policy_path: &Path,
    activity: ActivityConfig<'_>,
    group_writes: GroupWrites,
    user_name_cache_path: Option<&Path>,
) -> Result<Router, Box<dyn Error>> {
    router_with_user_writes(
        database,
        policy_path,
        activity,
        group_writes,
        user_name_cache_path,
        None,
    )
    .await
}

pub async fn router_with_user_writes(
    database: &str,
    policy_path: &Path,
    activity: ActivityConfig<'_>,
    group_writes: GroupWrites,
    user_name_cache_path: Option<&Path>,
    user_reactivation_cache_path: Option<&Path>,
) -> Result<Router, Box<dyn Error>> {
    router_with_account_writes(
        database,
        policy_path,
        activity,
        group_writes,
        UserWrites {
            creation: None,
            name_cache: user_name_cache_path,
            require_name_policy: false,
            role_cache: None,
            profile_messages: None,
            email: None,
            require_email_policy: false,
            reactivation_cache: user_reactivation_cache_path,
            deactivation: None,
        },
    )
    .await
}

pub async fn router_with_account_writes(
    database: &str,
    policy_path: &Path,
    activity: ActivityConfig<'_>,
    group_writes: GroupWrites,
    users: UserWrites<'_>,
) -> Result<Router, Box<dyn Error>> {
    let users = UserWriteState {
        creation: users.creation,
        name_cache: users.name_cache.map(CacheManifest::load).transpose()?,
        require_name_policy: users.require_name_policy,
        role_cache: users.role_cache.map(CacheManifest::load).transpose()?,
        profile_messages: users.profile_messages,
        email: users
            .email
            .map(|config| user_email::EmailWrites::load(config.cache, config.disposable_domains))
            .transpose()?,
        require_email_policy: users.require_email_policy,
        reactivation_cache: users
            .reactivation_cache
            .map(CacheManifest::load)
            .transpose()?,
        deactivation: users
            .deactivation
            .map(|(cache, config)| -> Result<_, Box<dyn Error>> {
                Ok(UserDeactivation {
                    cache: CacheManifest::load(cache)?,
                    sessions: Sessions::new(config)?,
                })
            })
            .transpose()?,
    };
    let activity = ActivityPublisher::connect(
        activity,
        true,
        false,
        false,
        None,
        None,
        (
            false,
            users
                .creation
                .as_ref()
                .is_some_and(|creation| !creation.policy.uses_native_mail()),
        ),
    )
    .await?;
    router_with_activity(database, policy_path, Some(activity), group_writes, users).await
}

async fn router_with_activity(
    database: &str,
    policy_path: &Path,
    write_activity: Option<ActivityPublisher>,
    writes: GroupWrites,
    users: UserWriteState,
) -> Result<Router, Box<dyn Error>> {
    let policy = Policy::load(policy_path)?;
    if writes.require_policy && !policy.group_writes {
        return Err("Export the SCIM group writes policy before enabling group changes".into());
    }
    if users.require_name_policy && policy.name_notification_bot.is_none() {
        return Err(
            "Export the SCIM name notification policy before enabling profile name changes".into(),
        );
    }
    if users.require_email_policy && !policy.user_email_changes {
        return Err("Export the SCIM email policy before enabling account email changes".into());
    }
    if users.creation.is_some() && !policy.user_creation {
        return Err("Export the SCIM user creation policy before enabling account writes".into());
    }
    if users.reactivation_cache.is_some() && !policy.user_reactivation {
        return Err(
            "Export the SCIM user reactivation policy before enabling account writes".into(),
        );
    }
    if users.role_cache.is_some() && !policy.user_role_changes {
        return Err("Export the SCIM role change policy before enabling role writes".into());
    }
    if let Some(messages) = &users.profile_messages {
        messages.settings.validate()?;
        if (messages.roles
            && (users.role_cache.is_none() || policy.role_notification_bot.is_none()))
            || (messages.names
                && (users.name_cache.is_none() || policy.name_notification_bot.is_none()))
            || (messages.custom_fields
                && (policy.custom_profile_fields.is_empty()
                    || policy.custom_profile_notification_bot.is_none()))
            || messages
                .settings
                .send_cache
                .as_ref()
                .is_none_or(|cache| cache.offline_threshold_secs.is_none())
            || messages.settings.cross_realm_bot_emails.is_none()
        {
            return Err(
                "SCIM profile notices require exported profile and message settings".into(),
            );
        }
    }
    if users.deactivation.is_some() && policy.user_deactivation.is_none() {
        return Err(
            "Export the SCIM user deactivation policy before enabling account writes".into(),
        );
    }
    let mut groups = get(list_groups)
        .head(unsupported_method)
        .options(unsupported_method);
    if writes.create {
        groups = groups.post(group_write::create);
    }
    let mut group_resource = get(group)
        .head(unsupported_method)
        .options(unsupported_method)
        .delete(group);
    if writes.rename || writes.membership {
        group_resource = group_resource.patch(group_write::update);
    }
    group_resource = if writes.rename && writes.membership {
        group_resource.put(group_write::update)
    } else {
        group_resource.put(|| async { fallback() })
    };
    let mut user_resource = get(user)
        .head(unsupported_method)
        .options(unsupported_method)
        .delete(user);
    if users.name_cache.is_some()
        || users.role_cache.is_some()
        || users.email.is_some()
        || users.reactivation_cache.is_some()
        || users.deactivation.is_some()
        || users
            .profile_messages
            .as_ref()
            .is_some_and(|messages| messages.custom_fields)
    {
        user_resource = user_resource
            .patch(user_patch::update)
            .put(user_patch::update);
    }
    let mut users_route = get(list_users)
        .head(unsupported_method)
        .options(unsupported_method);
    if users.creation.is_some() {
        users_route = users_route.post(user_provision::create);
    }
    let state = Reads {
        policy_path: policy_path.to_owned(),
        database: Database::connect(database, write_activity.is_none()).await?,
        write_activity,
        group_writes: writes,
        users,
    };
    let mut routes = Router::new()
        .route(USERS, users_route)
        .route(GROUPS, groups)
        .route(
            USER_SEARCH,
            post(search_users)
                .head(unsupported_method)
                .options(unsupported_method),
        )
        .route("/scim/v2/Users/{id}", user_resource)
        .route("/scim/v2/Groups/{id}", group_resource);
    for path in UNSUPPORTED_ROUTES {
        routes = routes.route(path, any(unsupported_route));
    }
    Ok(routes.with_state(Arc::new(state)))
}

#[derive(Clone, Copy)]
enum Resource {
    User,
    Group,
}

impl Resource {
    fn path(self) -> &'static str {
        match self {
            Self::User => USERS,
            Self::Group => GROUPS,
        }
    }

    fn vary(self) -> &'static str {
        match self {
            Self::User => "Accept-Language",
            // Django's group adapter checks request.user when resolving the realm.
            Self::Group => "Accept-Language, Cookie",
        }
    }
}

async fn user(
    State(state): State<Arc<Reads>>,
    RoutePath(id): RoutePath<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    read(state, Resource::User, id, method, uri, headers).await
}

async fn group(
    State(state): State<Arc<Reads>>,
    RoutePath(id): RoutePath<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    read(state, Resource::Group, id, method, uri, headers).await
}

async fn unsupported_route(
    State(state): State<Arc<Reads>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    // Let Django handle encoded or normalized variants of these resource IDs.
    if !uri
        .path()
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b"/-_.:".contains(&byte))
    {
        return fallback();
    }
    let Some(policy) = authorize_active_realm(&state, &headers).await else {
        return fallback();
    };
    log_read(uri.path(), &policy);
    let mut response = respond(Vec::new(), &headers, "Accept-Language", None);
    *response.status_mut() = StatusCode::NOT_IMPLEMENTED;
    response
}

async fn authorize_active_realm(state: &Reads, headers: &HeaderMap) -> Option<Policy> {
    let (policy, database) = state.authorize(headers).await?;
    active_realm(&database, &policy).await.then_some(policy)
}

async fn active_realm(database: &Client, policy: &Policy) -> bool {
    matches!(
        database
            .query_opt(
                "SELECT 1 FROM zulip.zerver_realm
         WHERE id = $1 AND uuid::text = $2 AND string_id = $3 AND NOT deactivated",
                &[
                    &policy.realm_id,
                    &policy.realm_uuid,
                    &policy.realm_subdomain,
                ],
            )
            .await,
        Ok(Some(_))
    )
}

fn allowed_methods(path: &str) -> Option<&'static str> {
    const RESOURCE_METHODS: &str = "GET, POST, PUT, PATCH, DELETE";
    match path {
        USER_SEARCH => Some("POST"),
        USERS | GROUPS => Some(RESOURCE_METHODS),
        _ => {
            let (collection, raw_id) = path.rsplit_once('/')?;
            if !matches!(collection, USERS | GROUPS) {
                return None;
            }
            let id = raw_id.parse::<i64>().ok()?;
            (id > 0 && id.to_string() == raw_id).then_some(RESOURCE_METHODS)
        }
    }
}

async fn unsupported_method(
    State(state): State<Arc<Reads>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let Some(allow) = allowed_methods(uri.path()) else {
        return fallback();
    };
    if !read_body_is_empty(&headers) {
        return fallback();
    }
    let Some(policy) = authorize_active_realm(&state, &headers).await else {
        return fallback();
    };
    log_read(uri.path(), &policy);
    (
        StatusCode::METHOD_NOT_ALLOWED,
        [
            (header::ALLOW, allow),
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CONTENT_LANGUAGE, Locales::for_request(&headers)),
            (header::VARY, "Accept-Language"),
        ],
        (),
    )
        .into_response()
}

struct Page {
    start: i64,
    count: i64,
}

enum PageError {
    Invalid(String),
    Unsupported,
}

impl Page {
    fn parse(form: &Form, filtered: bool) -> Result<Self, PageError> {
        let start = form
            .value("startIndex")
            .map(pagination_integer)
            .transpose()?
            .unwrap_or(1);
        if start < 1 {
            return Err(PageError::Invalid(
                "Invalid startIndex (must be >= 1)".to_owned(),
            ));
        }
        let mut count = form
            .value("count")
            .map(pagination_integer)
            .transpose()?
            .unwrap_or(DEFAULT_PAGE_SIZE);
        if count > MAX_PAGE_SIZE {
            return Err(PageError::Unsupported);
        }
        if count < 0 {
            if start - 1 + count >= 0 {
                count = 0;
            } else if !filtered {
                return Err(PageError::Invalid(
                    "Negative indexing is not supported.".to_owned(),
                ));
            }
        }
        Ok(Self { start, count })
    }

    fn fits(&self, total: i64) -> bool {
        self.count >= 0 || total + self.count <= MAX_PAGE_SIZE
    }
}

fn pagination_integer(value: &str) -> Result<i64, PageError> {
    if value.len() > 128 || !value.is_ascii() {
        return Err(PageError::Unsupported);
    }
    let trimmed = value.trim_matches([' ', '\t', '\n', '\r', '\x0b', '\x0c']);
    let digits = trimmed.strip_prefix(['+', '-']).unwrap_or(trimmed);
    if digits
        .split('_')
        .all(|segment| !segment.is_empty() && segment.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return trimmed
            .replace('_', "")
            .parse()
            .map_err(|_| PageError::Unsupported);
    }

    // Match Python's repr of an invalid ASCII input in int()'s ValueError.
    let quote = if value.contains('\'') && !value.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut detail =
        String::from("Invalid pagination values: invalid literal for int() with base 10: ");
    detail.push(quote);
    for byte in value.bytes() {
        match byte {
            b'\t' => detail.push_str("\\t"),
            b'\n' => detail.push_str("\\n"),
            b'\r' => detail.push_str("\\r"),
            b'\\' => detail.push_str("\\\\"),
            byte if char::from(byte) == quote => {
                detail.push('\\');
                detail.push(quote);
            }
            32..=126 => detail.push(char::from(byte)),
            byte => {
                use std::fmt::Write as _;
                write!(detail, "\\x{byte:02x}").expect("write to string");
            }
        }
    }
    detail.push(quote);
    Err(PageError::Invalid(detail))
}

const MAX_FILTER_BYTES: usize = 1024;
const MAX_FILTER_DEPTH: usize = 16;
const MAX_FILTER_COMPARISONS: usize = 16;

enum FilterField {
    UserName,
    FullName,
    Active,
    GroupName,
}

enum FilterValue {
    Text(String),
    Boolean(bool),
}

struct Comparison {
    field: FilterField,
    operator: &'static str,
    value: FilterValue,
}

impl Comparison {
    fn parse(resource: Resource, field: &str, operator: &str, value: &str) -> Option<Self> {
        let field = match (resource, field) {
            (Resource::User, "userName") => FilterField::UserName,
            (Resource::User, "name.formatted") => FilterField::FullName,
            (Resource::User, "active") => FilterField::Active,
            (Resource::Group, "displayName") => FilterField::GroupName,
            _ => return None,
        };
        let operator = operator.to_ascii_lowercase();
        let sql_operator = match operator.as_str() {
            "eq" => "=",
            "ne" => "<>",
            "gt" => ">",
            "ge" => ">=",
            "lt" => "<",
            "le" => "<=",
            "co" | "sw" | "ew" => "LIKE",
            _ => return None,
        };
        let value = if matches!(field, FilterField::Active) {
            if !matches!(operator.as_str(), "eq" | "ne") {
                return None;
            }
            FilterValue::Boolean(value.parse().ok()?)
        } else {
            let value = value.strip_prefix('"')?.strip_suffix('"')?;
            if value.contains(['"', '\\', '\0']) {
                return None;
            }
            // The Django transpiler canonicalizes these tokens even inside quotes.
            let value = match value {
                "true" => "TRUE",
                "false" => "FALSE",
                "null" => "NULL",
                _ => value,
            };
            FilterValue::Text(match operator.as_str() {
                "co" => format!("%{value}%"),
                "sw" => format!("{value}%"),
                "ew" => format!("%{value}"),
                _ => value.to_owned(),
            })
        };
        Some(Self {
            field,
            operator: sql_operator,
            value,
        })
    }

    fn condition(&self, parameter: usize) -> String {
        let operator = self.operator;
        match self.field {
            FilterField::UserName => {
                format!("upper(u.delivery_email) {operator} upper(${parameter}::text)")
            }
            FilterField::FullName => format!("u.full_name {operator} ${parameter}::text"),
            FilterField::Active => format!("u.is_active {operator} ${parameter}::boolean"),
            FilterField::GroupName => format!("g.name {operator} ${parameter}::text"),
        }
    }

    fn parameter(&self) -> &(dyn ToSql + Sync) {
        match &self.value {
            FilterValue::Text(value) => value,
            FilterValue::Boolean(value) => value,
        }
    }
}

enum Filter {
    Comparison(Comparison),
    Pair(Box<Filter>, &'static str, Box<Filter>),
    Not(Box<Filter>),
}

impl Filter {
    fn parse(resource: Resource, expression: &str) -> Option<Self> {
        if expression.len() > MAX_FILTER_BYTES {
            return None;
        }
        let mut parser = FilterParser {
            resource,
            remaining: expression,
            comparisons: 0,
        };
        let filter = parser.expression(0)?;
        parser.remaining.is_empty().then_some(filter)
    }

    fn condition<'a>(&'a self, parameters: &mut Vec<&'a (dyn ToSql + Sync)>) -> String {
        match self {
            Self::Comparison(comparison) => {
                parameters.push(comparison.parameter());
                comparison.condition(parameters.len())
            }
            Self::Pair(left, operator, right) => {
                let left = left.condition(parameters);
                let right = right.condition(parameters);
                format!("({left}) {operator} ({right})")
            }
            Self::Not(filter) => format!("NOT ({})", filter.condition(parameters)),
        }
    }
}

struct FilterParser<'a> {
    resource: Resource,
    remaining: &'a str,
    comparisons: usize,
}

impl<'a> FilterParser<'a> {
    fn expression(&mut self, depth: usize) -> Option<Filter> {
        // The Django parser gives AND and OR equal precedence and associates left.
        let mut result = self.term(depth)?;
        loop {
            self.skip_spaces();
            if self.remaining.is_empty() || self.remaining.starts_with(')') {
                return Some(result);
            }
            let operator = self.word()?;
            let sql_operator = if operator.eq_ignore_ascii_case("and") {
                "AND"
            } else if operator.eq_ignore_ascii_case("or") {
                "OR"
            } else {
                return None;
            };
            let right = self.term(depth)?;
            result = Filter::Pair(Box::new(result), sql_operator, Box::new(right));
        }
    }

    fn term(&mut self, depth: usize) -> Option<Filter> {
        if depth > MAX_FILTER_DEPTH {
            return None;
        }
        self.skip_spaces();
        if self.remaining.starts_with('(') {
            return self.group(depth);
        }
        let field = self.word()?;
        if field.eq_ignore_ascii_case("not") {
            return Some(Filter::Not(Box::new(self.group(depth)?)));
        }
        if self.comparisons == MAX_FILTER_COMPARISONS {
            return None;
        }
        self.comparisons += 1;
        let operator = self.word()?;
        self.skip_spaces();
        let value = if let Some(quoted) = self.remaining.strip_prefix('"') {
            let (literal, rest) = quoted.split_once('"')?;
            let value = &self.remaining[..literal.len() + 2];
            self.remaining = rest;
            value
        } else {
            self.word()?
        };
        Some(Filter::Comparison(Comparison::parse(
            self.resource,
            field,
            operator,
            value,
        )?))
    }

    fn group(&mut self, depth: usize) -> Option<Filter> {
        self.skip_spaces();
        self.remaining = self.remaining.strip_prefix('(')?;
        let result = self.expression(depth + 1)?;
        self.remaining = self.remaining.strip_prefix(')')?;
        Some(result)
    }

    fn word(&mut self) -> Option<&'a str> {
        self.skip_spaces();
        let end = self
            .remaining
            .bytes()
            .take_while(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b'$')
            })
            .count();
        let (word, remaining) = self.remaining.split_at(end);
        self.remaining = remaining;
        (!word.is_empty()).then_some(word)
    }

    fn skip_spaces(&mut self) {
        self.remaining = self.remaining.trim_start_matches([' ', '\t']);
    }
}

fn page_form(query: Option<&str>) -> Option<Form> {
    let form = Form::from_query(query).ok()?;
    form.ignored_parameters(&["startIndex", "count", "filter"])
        .is_empty()
        .then_some(form)
}

fn list_query(resource: Resource, query: Option<&str>) -> Option<ListQuery> {
    let form = page_form(query)?;
    paginate(&form, resource, form.value("filter"))
}

fn paginate(form: &Form, resource: Resource, expression: Option<&str>) -> Option<ListQuery> {
    let expression = expression.filter(|value| !value.is_empty());
    let page = match Page::parse(form, expression.is_some()) {
        Ok(page) => page,
        Err(PageError::Invalid(detail)) => return Some(ListQuery::Invalid(detail)),
        Err(PageError::Unsupported) => return None,
    };
    let filter = match expression {
        None => None,
        Some(value) => Some(Filter::parse(resource, value)?),
    };
    Some(ListQuery::Page(page, filter))
}

fn read_body_is_empty(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_LENGTH)
        .is_none_or(|value| value == "0")
}

enum ListQuery {
    Page(Page, Option<Filter>),
    Invalid(String),
}

fn search_query(query: Option<&str>, body: &[u8]) -> Option<ListQuery> {
    let form = page_form(query)?;
    let body = body.trim_ascii();
    let data: serde_json::Value =
        serde_json::from_slice(if body.is_empty() { b"{}" } else { body }).ok()?;
    let fields = data.as_object()?;
    if fields
        .keys()
        .any(|key| !matches!(key.as_str(), "schemas" | "filter" | "startIndex" | "count"))
    {
        return None;
    }
    if !matches!(fields.get("schemas").and_then(serde_json::Value::as_array).map(Vec::as_slice),
        Some([schema]) if schema.as_str() == Some(SEARCH_SCHEMA))
    {
        return Some(ListQuery::Invalid(
            "Invalid schema uri. Must be SearchRequest.".to_owned(),
        ));
    }
    let expression = match fields.get("filter") {
        Some(serde_json::Value::Null) => None,
        Some(expression) => Some(expression.as_str()?),
        None => form.value("filter"),
    };
    let Some(expression) = expression.filter(|expression| !expression.is_empty()) else {
        return Some(ListQuery::Invalid("No filter query specified".to_owned()));
    };
    paginate(&form, Resource::User, Some(expression))
}

async fn search_users(State(state): State<Arc<Reads>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    if parts.uri.path() != USER_SEARCH
        || !parts
            .headers
            .get(header::CONTENT_TYPE)
            .is_some_and(|value| value == "application/scim+json" || value == "application/json")
    {
        return fallback();
    }
    let Some((policy, database)) = state.authorize(&parts.headers).await else {
        return fallback();
    };
    let Ok(body) = to_bytes(body, MAX_SEARCH_BYTES).await else {
        return fallback();
    };
    let (page, filter) = match search_query(parts.uri.query(), &body) {
        Some(ListQuery::Page(page, Some(filter))) => (page, filter),
        Some(ListQuery::Invalid(detail)) if active_realm(&database, &policy).await => {
            log_read(USER_SEARCH, &policy);
            return scim_error(
                StatusCode::BAD_REQUEST,
                detail,
                &parts.headers,
                "Accept-Language",
            );
        }
        _ => return fallback(),
    };
    let Ok(Some(body)) = read_users(&*database, &policy, &page, Some(&filter)).await else {
        return fallback();
    };
    let location = format!("{}{USER_SEARCH}", policy.origin);
    log_read(USER_SEARCH, &policy);
    respond(body, &parts.headers, Resource::User.vary(), Some(location))
}

async fn list_users(State(state): State<Arc<Reads>>, uri: Uri, headers: HeaderMap) -> Response {
    list(state, Resource::User, uri, headers).await
}

async fn list_groups(State(state): State<Arc<Reads>>, uri: Uri, headers: HeaderMap) -> Response {
    list(state, Resource::Group, uri, headers).await
}

async fn list(state: Arc<Reads>, resource: Resource, uri: Uri, headers: HeaderMap) -> Response {
    if uri.path() != resource.path() || !read_body_is_empty(&headers) {
        return fallback();
    }
    let Some(query) = list_query(resource, uri.query()) else {
        return fallback();
    };
    let Some((policy, database)) = state.authorize(&headers).await else {
        return fallback();
    };
    let (page, filter) = match query {
        ListQuery::Page(page, filter) => (page, filter),
        ListQuery::Invalid(detail) if active_realm(&database, &policy).await => {
            log_read(resource.path(), &policy);
            return scim_error(StatusCode::BAD_REQUEST, detail, &headers, "Accept-Language");
        }
        ListQuery::Invalid(_) => return fallback(),
    };
    let response = match resource {
        Resource::User => read_users(&*database, &policy, &page, filter.as_ref())
            .await
            .map(|body| body.map(|body| (body, resource.vary()))),
        Resource::Group => read_groups(&*database, &policy, &page, filter.as_ref()).await,
    };
    let Ok(Some((body, vary))) = response else {
        return fallback();
    };
    log_read(resource.path(), &policy);
    respond(body, &headers, vary, None)
}

fn log_read(path: &str, policy: &Policy) {
    eprintln!(
        "SCIM read {path} scim-client:{:?}:realm:{}",
        policy.client_name, policy.realm_id
    );
}

fn fallback() -> Response {
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", "@zulip_django_scim_reads")],
    )
        .into_response()
}

async fn read(
    state: Arc<Reads>,
    resource: Resource,
    raw_id: String,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let Ok(id) = raw_id.parse::<i64>() else {
        return fallback();
    };
    let path = format!("{}/{}", resource.path(), id);
    if id <= 0
        || id.to_string() != raw_id
        || !read_body_is_empty(&headers)
        || uri.path_and_query().map(|value| value.as_str()) != Some(path.as_str())
    {
        return fallback();
    }

    let Some((policy, database)) = state.authorize(&headers).await else {
        return fallback();
    };
    if matches!(resource, Resource::Group) && method == Method::DELETE {
        return reject_group_write(&*database, &policy, id, &method, &path, &headers).await;
    }
    let location = format!("{}{path}", policy.origin);
    let body = match resource {
        Resource::User => {
            let Ok(user_id) = i32::try_from(id) else {
                return fallback();
            };
            read_user(&*database, &policy, user_id, &location).await
        }
        Resource::Group => read_group(&*database, &policy, id).await,
    };
    let body = match body {
        Ok(Some(body)) => body,
        Ok(None)
            if matches!(method, Method::GET | Method::DELETE)
                && matches!(
                    resource_is_missing(&*database, &policy, resource, id).await,
                    Ok(true)
                ) =>
        {
            log_read(&path, &policy);
            return resource_not_found(id, &headers);
        }
        _ => return fallback(),
    };
    if method == Method::DELETE {
        eprintln!(
            "SCIM rejected DELETE {path} scim-client:{:?}:realm:{}",
            policy.client_name, policy.realm_id
        );
        let mut response = respond(
            USER_DELETE_ERROR.as_bytes().to_vec(),
            &headers,
            resource.vary(),
            None,
        );
        *response.status_mut() = StatusCode::BAD_REQUEST;
        return response;
    }
    eprintln!(
        "SCIM read {} {} scim-client:{:?}:realm:{}",
        resource.path(),
        id,
        policy.client_name,
        policy.realm_id
    );
    respond(body, &headers, resource.vary(), Some(location))
}

#[derive(Serialize)]
struct ScimError {
    schemas: [&'static str; 1],
    detail: String,
    status: u16,
    #[serde(rename = "scimType", skip_serializing_if = "Option::is_none")]
    scim_type: Option<&'static str>,
}

fn resource_not_found(id: i64, headers: &HeaderMap) -> Response {
    scim_error(
        StatusCode::NOT_FOUND,
        format!("Resource {id} not found"),
        headers,
        "Accept-Language",
    )
}

async fn missing_update_response(
    database: &impl GenericClient,
    policy: &Policy,
    resource: Resource,
    id: i64,
    headers: &HeaderMap,
) -> Response {
    if matches!(
        resource_is_missing(database, policy, resource, id).await,
        Ok(true)
    ) {
        return resource_not_found(id, headers);
    }
    fallback()
}

async fn resource_is_missing(
    database: &impl GenericClient,
    policy: &Policy,
    resource: Resource,
    id: i64,
) -> Result<bool, tokio_postgres::Error> {
    // A read can also return no body for a resource that Rust cannot represent.
    // Check existence without those representation limits before returning 404.
    let resource_query = match resource {
        Resource::User => {
            "SELECT 1 FROM zulip.zerver_userprofile
             WHERE id = $4::bigint AND realm_id = realm.id AND NOT is_bot"
        }
        Resource::Group => {
            "SELECT 1 FROM zulip.zerver_namedusergroup AS named
             JOIN zulip.zerver_usergroup AS base ON base.id = named.usergroup_ptr_id
             WHERE base.id = $4 AND base.realm_id = realm.id AND NOT named.deactivated"
        }
    };
    let query = format!(
        "SELECT NOT EXISTS ({resource_query}) FROM zulip.zerver_realm AS realm
         WHERE realm.id = $1 AND realm.uuid::text = $2 AND realm.string_id = $3
               AND NOT realm.deactivated"
    );
    let row = database
        .query_opt(
            &query,
            &[
                &policy.realm_id,
                &policy.realm_uuid,
                &policy.realm_subdomain,
                &id,
            ],
        )
        .await?;
    row.map_or(Ok(false), |row| row.try_get(0))
}

async fn reject_group_write(
    database: &impl GenericClient,
    policy: &Policy,
    id: i64,
    method: &Method,
    path: &str,
    headers: &HeaderMap,
) -> Response {
    let group = database
        .query_opt(
            "SELECT matching.name, matching.is_system_group
             FROM zulip.zerver_realm AS realm
             LEFT JOIN LATERAL (
                 SELECT group_row.name, group_row.is_system_group
                 FROM zulip.zerver_namedusergroup AS group_row
                 JOIN zulip.zerver_usergroup AS base
                      ON base.id = group_row.usergroup_ptr_id AND base.realm_id = group_row.realm_id
                 WHERE group_row.usergroup_ptr_id = $4 AND group_row.realm_id = realm.id
                       AND NOT group_row.deactivated
             ) AS matching ON TRUE
             WHERE realm.id = $1 AND realm.uuid::text = $2 AND realm.string_id = $3
                   AND NOT realm.deactivated",
            &[
                &policy.realm_id,
                &policy.realm_uuid,
                &policy.realm_subdomain,
                &id,
            ],
        )
        .await;
    let Ok(Some(row)) = group else {
        return fallback();
    };
    let (status, detail, vary) = match (row.try_get::<_, Option<&str>>(0), row.try_get(1)) {
        (Ok(Some(name)), Ok(Some(true))) => (
            StatusCode::BAD_REQUEST,
            format!("Group {name} can't be managed by SCIM."),
            Resource::Group.vary(),
        ),
        (Ok(Some(_)), Ok(Some(false))) if method == Method::DELETE => (
            StatusCode::NOT_IMPLEMENTED,
            String::new(),
            Resource::Group.vary(),
        ),
        (Ok(None), Ok(None)) => (
            StatusCode::NOT_FOUND,
            format!("Resource {id} not found"),
            "Accept-Language",
        ),
        _ => return fallback(),
    };
    eprintln!(
        "SCIM rejected {method} {path} scim-client:{:?}:realm:{}",
        policy.client_name, policy.realm_id
    );
    scim_error(status, detail, headers, vary)
}

fn scim_error(status: StatusCode, detail: String, headers: &HeaderMap, vary: &str) -> Response {
    scim_error_response(status, detail, None, headers, vary)
}

fn scim_error_response(
    status: StatusCode,
    detail: String,
    scim_type: Option<&'static str>,
    headers: &HeaderMap,
    vary: &str,
) -> Response {
    let mut response = respond(
        json(&ScimError {
            schemas: [ERROR_SCHEMA],
            detail,
            status: status.as_u16(),
            scim_type,
        }),
        headers,
        vary,
        None,
    );
    *response.status_mut() = status;
    response
}

fn respond(body: Vec<u8>, headers: &HeaderMap, vary: &str, location: Option<String>) -> Response {
    let mut response = (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/scim+json"),
            (header::CONTENT_LANGUAGE, Locales::for_request(headers)),
            (header::VARY, vary),
        ],
        body,
    )
        .into_response();
    if let Some(location) = location {
        response.headers_mut().insert(
            header::LOCATION,
            location.parse().expect("validated SCIM resource URL"),
        );
    }
    response
}

#[derive(Serialize)]
#[serde(untagged)]
enum Name<'a> {
    Formatted {
        formatted: &'a str,
    },
    #[serde(rename_all = "camelCase")]
    Separate {
        given_name: &'a str,
        family_name: &'a str,
    },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct User<'a> {
    schemas: [&'static str; 1],
    id: String,
    user_name: &'a str,
    name: Name<'a>,
    display_name: &'a str,
    active: bool,
    role: &'static str,
    meta: UserMeta<'a>,
    #[serde(flatten)]
    custom_fields: user_custom_fields::CustomFields,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UserMeta<'a> {
    resource_type: &'static str,
    created: &'a str,
    last_modified: &'a str,
    location: String,
}

async fn read_user(
    database: &impl GenericClient,
    policy: &Policy,
    id: i32,
    location: &str,
) -> Result<Option<Vec<u8>>, tokio_postgres::Error> {
    let sql = format!(
        "SELECT {USER_FIELDS}
         FROM zulip.zerver_userprofile u JOIN zulip.zerver_realm r ON r.id = u.realm_id
         WHERE r.id = $1 AND r.uuid::text = $2 AND r.string_id = $3
               AND NOT r.deactivated AND u.id = $4 AND NOT u.is_bot"
    );
    let Some(row) = database
        .query_opt(
            &sql,
            &[
                &policy.realm_id,
                &policy.realm_uuid,
                &policy.realm_subdomain,
                &id,
            ],
        )
        .await?
    else {
        return Ok(None);
    };
    let Some(mut user) = user_from_row(&row, policy, id, location.to_owned())? else {
        return Ok(None);
    };
    let Some(mut fields) = user_custom_fields::read(
        database,
        policy.realm_id,
        &policy.custom_profile_fields,
        &[id],
    )
    .await?
    else {
        return Ok(None);
    };
    user.custom_fields = fields.remove(&id).unwrap_or_default();
    Ok(Some(json(&user)))
}

fn user_role_name(role: i16) -> Option<&'static str> {
    Some(match role {
        100 => "owner",
        200 => "administrator",
        300 => "moderator",
        400 => "member",
        600 => "guest",
        _ => return None,
    })
}

fn user_from_row<'a>(
    row: &'a Row,
    policy: &Policy,
    id: i32,
    location: String,
) -> Result<Option<User<'a>>, tokio_postgres::Error> {
    let Some(role) = user_role_name(row.try_get("role")?) else {
        return Ok(None);
    };
    let display_name: &str = row.try_get("full_name")?;
    let name = if policy.name_formatted {
        Name::Formatted {
            formatted: display_name,
        }
    } else {
        let (given_name, family_name) = display_name.split_once(' ').unwrap_or((display_name, ""));
        Name::Separate {
            given_name,
            family_name,
        }
    };
    let created: &str = row.try_get("created")?;
    Ok(Some(User {
        schemas: [USER_SCHEMA],
        id: id.to_string(),
        user_name: row.try_get("delivery_email")?,
        name,
        display_name,
        active: row.try_get("is_active")?,
        role,
        meta: UserMeta {
            resource_type: "User",
            created,
            last_modified: created,
            location,
        },
        custom_fields: BTreeMap::new(),
    }))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ResourceList<T> {
    schemas: [&'static str; 1],
    total_results: i64,
    items_per_page: usize,
    start_index: i64,
    #[serde(rename = "Resources")]
    resources: Vec<T>,
}

async fn read_users(
    database: &impl GenericClient,
    policy: &Policy,
    page: &Page,
    filter: Option<&Filter>,
) -> Result<Option<Vec<u8>>, tokio_postgres::Error> {
    let offset = page.start - 1;
    let mut parameters: Vec<&(dyn ToSql + Sync)> = vec![
        &policy.realm_id,
        &policy.realm_uuid,
        &policy.realm_subdomain,
        &page.count,
        &offset,
    ];
    let condition = filter.map_or_else(String::new, |filter| {
        format!("AND ({})", filter.condition(&mut parameters))
    });
    let sql = format!(
        "WITH realm AS (
             SELECT id FROM zulip.zerver_realm
             WHERE id = $1 AND uuid::text = $2 AND string_id = $3 AND NOT deactivated
         ), eligible AS NOT MATERIALIZED (
             SELECT u.* FROM zulip.zerver_userprofile u JOIN realm r ON r.id = u.realm_id
             WHERE NOT u.is_bot {condition}
         ), totals AS (
             SELECT count(*) AS total FROM eligible
         )
         SELECT totals.total, page.*
         FROM realm CROSS JOIN totals
         LEFT JOIN LATERAL (
             SELECT {USER_FIELDS} FROM eligible u
             ORDER BY u.id
             LIMIT CASE WHEN $4::bigint < 0
                        THEN LEAST({MAX_PAGE_SIZE}, GREATEST(0, (SELECT total FROM totals) + $4))
                        ELSE $4 END OFFSET $5
         ) AS page ON TRUE
         ORDER BY page.id"
    );
    let rows = database.query(&sql, &parameters).await?;
    let Some(first) = rows.first() else {
        return Ok(None);
    };
    let total = first.try_get("total")?;
    if !page.fits(total) {
        return Ok(None);
    }
    let mut users = Vec::with_capacity(rows.len());
    for row in &rows {
        let Some(id) = row.try_get::<_, Option<i32>>("id")? else {
            continue;
        };
        let location = format!("{}{USERS}/{id}", policy.origin);
        let Some(user) = user_from_row(row, policy, id, location)? else {
            return Ok(None);
        };
        users.push((id, user));
    }
    if !policy.custom_profile_fields.is_empty() {
        let ids = users.iter().map(|(id, _)| *id).collect::<Vec<_>>();
        let Some(mut fields) = user_custom_fields::read(
            database,
            policy.realm_id,
            &policy.custom_profile_fields,
            &ids,
        )
        .await?
        else {
            return Ok(None);
        };
        for (id, user) in &mut users {
            user.custom_fields = fields.remove(id).unwrap_or_default();
        }
    }
    Ok(Some(json(&ResourceList {
        schemas: [LIST_SCHEMA],
        total_results: total,
        items_per_page: users.len(),
        start_index: page.start,
        resources: users.into_iter().map(|(_, user)| user).collect(),
    })))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Group<'a> {
    id: String,
    schemas: [&'static str; 1],
    display_name: &'a str,
    members: Vec<Member<'a>>,
    meta: GroupMeta,
}

#[derive(Serialize)]
struct Member<'a> {
    value: String,
    #[serde(rename = "$ref")]
    reference: String,
    display: &'a str,
    #[serde(rename = "type")]
    resource_type: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GroupMeta {
    resource_type: &'static str,
    location: String,
}

async fn read_group(
    database: &impl GenericClient,
    policy: &Policy,
    id: i64,
) -> Result<Option<Vec<u8>>, tokio_postgres::Error> {
    let page = Page { start: 1, count: 1 };
    let Some(rows) = group_rows(database, policy, Some(id), &page, None).await? else {
        return Ok(None);
    };
    Ok(groups_from_rows(&rows, policy)?.first().map(json))
}

async fn read_groups(
    database: &impl GenericClient,
    policy: &Policy,
    page: &Page,
    filter: Option<&Filter>,
) -> Result<Option<(Vec<u8>, &'static str)>, tokio_postgres::Error> {
    let Some(rows) = group_rows(database, policy, None, page, filter).await? else {
        return Ok(None);
    };
    let total = rows[0].try_get("total")?;
    if !page.fits(total) {
        return Ok(None);
    }
    let groups = groups_from_rows(&rows, policy)?;
    let vary = if groups.is_empty() {
        "Accept-Language"
    } else {
        Resource::Group.vary()
    };
    Ok(Some((
        json(&ResourceList {
            schemas: [LIST_SCHEMA],
            total_results: total,
            items_per_page: groups.len(),
            start_index: page.start,
            resources: groups,
        }),
        vary,
    )))
}

async fn group_rows(
    database: &impl GenericClient,
    policy: &Policy,
    id: Option<i64>,
    page: &Page,
    filter: Option<&Filter>,
) -> Result<Option<Vec<Row>>, tokio_postgres::Error> {
    let offset = page.start - 1;
    let mut parameters: Vec<&(dyn ToSql + Sync)> = vec![
        &policy.realm_id,
        &policy.realm_uuid,
        &policy.realm_subdomain,
        &id,
        &page.count,
        &offset,
        &(MAX_GROUP_ROWS + 1),
    ];
    let condition = filter.map_or_else(String::new, |filter| {
        format!("AND ({})", filter.condition(&mut parameters))
    });
    let sql = format!(
        "WITH realm AS (
                 SELECT id FROM zulip.zerver_realm
                 WHERE id = $1 AND uuid::text = $2 AND string_id = $3 AND NOT deactivated
             ), eligible AS NOT MATERIALIZED (
                 SELECT g.usergroup_ptr_id AS group_id, g.name, r.id AS realm_id
                 FROM zulip.zerver_namedusergroup g
                 JOIN zulip.zerver_usergroup ug
                      ON ug.id = g.usergroup_ptr_id AND ug.realm_id = g.realm_id
                 JOIN realm r ON r.id = ug.realm_id
                 WHERE NOT g.deactivated AND ($4::bigint IS NULL OR ug.id = $4) {condition}
             ), totals AS (
                 SELECT count(*) AS total FROM eligible
             ), paged AS (
                 SELECT * FROM eligible ORDER BY group_id
                 LIMIT CASE WHEN $5::bigint < 0
                            THEN LEAST({MAX_PAGE_SIZE}, GREATEST(0, (SELECT total FROM totals) + $5))
                            ELSE $5 END OFFSET $6
             ), resources AS (
                 SELECT g.group_id, g.name, member.id AS user_id, member.full_name
                 FROM paged g
                 LEFT JOIN LATERAL (
                     SELECT u.id, u.full_name
                     FROM zulip.zerver_usergroupmembership m
                     JOIN zulip.zerver_userprofile u ON u.id = m.user_profile_id
                     WHERE m.user_group_id = g.group_id AND u.realm_id = g.realm_id
                           AND u.is_active AND NOT u.is_bot
                     ORDER BY u.id LIMIT $7
                 ) member ON TRUE
                 ORDER BY g.group_id, member.id LIMIT $7
             )
             SELECT totals.total, resources.*
             FROM totals
             LEFT JOIN resources ON TRUE
             WHERE EXISTS(SELECT 1 FROM realm)
             ORDER BY resources.group_id, resources.user_id"
    );
    let rows = database.query(&sql, &parameters).await?;
    // Let Django handle larger responses. The extra row detects truncation.
    Ok((!rows.is_empty() && rows.len() as i64 <= MAX_GROUP_ROWS).then_some(rows))
}

fn groups_from_rows<'a>(
    rows: &'a [Row],
    policy: &Policy,
) -> Result<Vec<Group<'a>>, tokio_postgres::Error> {
    let mut groups = Vec::<Group<'a>>::new();
    let mut current_id = None;
    for row in rows {
        let Some(id) = row.try_get::<_, Option<i64>>("group_id")? else {
            continue;
        };
        if current_id != Some(id) {
            groups.push(Group {
                id: id.to_string(),
                schemas: [GROUP_SCHEMA],
                display_name: row.try_get("name")?,
                members: Vec::new(),
                meta: GroupMeta {
                    resource_type: "Group",
                    location: format!("{}{GROUPS}/{id}", policy.origin),
                },
            });
            current_id = Some(id);
        }
        if let Some(user_id) = row.try_get::<_, Option<i32>>("user_id")? {
            groups
                .last_mut()
                .expect("group for the current row")
                .members
                .push(Member {
                    value: user_id.to_string(),
                    reference: format!("{}{USERS}/{user_id}", policy.origin),
                    display: row.try_get("full_name")?,
                    resource_type: "User",
                });
        }
    }
    Ok(groups)
}

// Match the django-scim2 views' default json.dumps format.
struct DjangoJson;

impl Formatter for DjangoJson {
    fn begin_array_value<W: ?Sized + Write>(
        &mut self,
        writer: &mut W,
        first: bool,
    ) -> io::Result<()> {
        if first {
            Ok(())
        } else {
            writer.write_all(b", ")
        }
    }

    fn begin_object_key<W: ?Sized + Write>(
        &mut self,
        writer: &mut W,
        first: bool,
    ) -> io::Result<()> {
        self.begin_array_value(writer, first)
    }

    fn begin_object_value<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        writer.write_all(b": ")
    }

    fn write_string_fragment<W: ?Sized + Write>(
        &mut self,
        writer: &mut W,
        fragment: &str,
    ) -> io::Result<()> {
        if fragment.bytes().all(|byte| byte < 0x7f) {
            return writer.write_all(fragment.as_bytes());
        }
        for unit in fragment.encode_utf16() {
            if unit < 0x7f {
                writer.write_all(&[unit as u8])?;
            } else {
                write!(writer, "\\u{unit:04x}")?;
            }
        }
        Ok(())
    }
}

fn json(value: &impl Serialize) -> Vec<u8> {
    let mut output = Vec::new();
    value
        .serialize(&mut Serializer::with_formatter(&mut output, DjangoJson))
        .expect("SCIM resources serialize into memory");
    output
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;
    use serde_json::{Value, json};
    use tokio_postgres::NoTls;

    use super::*;

    fn policy() -> Policy {
        Policy {
            origin: "https://zulip.testserver".to_owned(),
            realm_id: 1,
            realm_uuid: "ab46d97c-4746-4507-890b-4aeb53245699".to_owned(),
            realm_subdomain: "zulip".to_owned(),
            client_name: "fixture".to_owned(),
            authorization_digest: Sha256::digest(b"Bearer fixture-secret").into(),
            name_formatted: false,
            group_writes: false,
            custom_profile_fields: BTreeMap::new(),
            custom_profile_field_order: None,
            user_creation: false,
            restricted_user_profile: None,
            create_guests_without_streams: false,
            user_reactivation: false,
            user_role_changes: false,
            role_notification_bot: None,
            name_notification_bot: None,
            custom_profile_notification_bot: None,
            user_deactivation: None,
            user_email_avatar: None,
            user_email_changes: false,
        }
    }

    #[test]
    fn unsupported_methods_use_django_allow_for_canonical_routes() {
        for path in [
            USERS,
            GROUPS,
            "/scim/v2/Users/42",
            "/scim/v2/Groups/3000000001",
        ] {
            assert_eq!(allowed_methods(path), Some("GET, POST, PUT, PATCH, DELETE"));
        }
        assert_eq!(allowed_methods(USER_SEARCH), Some("POST"));
        for path in [
            "/scim/v2/Users/0",
            "/scim/v2/Users/042",
            "/scim/v2/Users/%34%32",
            "/scim/v2/Groups/42/",
            "/scim/v2/Groups/.search",
        ] {
            assert_eq!(allowed_methods(path), None, "{path}");
        }
    }

    #[tokio::test]
    async fn missing_resource_response_matches_django_scim() {
        let mut headers = HeaderMap::new();
        headers.insert(header::ACCEPT_LANGUAGE, HeaderValue::from_static("fa"));
        let response = scim_error(
            StatusCode::NOT_FOUND,
            "Resource 42 not found".to_owned(),
            &headers,
            "Accept-Language",
        );
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "application/scim+json"
        );
        assert_eq!(response.headers()[header::CONTENT_LANGUAGE], "fa");
        assert_eq!(response.headers()[header::VARY], "Accept-Language");
        assert!(!response.headers().contains_key(header::LOCATION));
        let body = to_bytes(response.into_body(), 1024).await.unwrap();
        assert_eq!(
            body.as_ref(),
            br#"{"schemas": ["urn:ietf:params:scim:api:messages:2.0:Error"], "detail": "Resource 42 not found", "status": 404}"#
        );
    }

    #[test]
    fn credentials_are_scoped_to_the_configured_host() {
        let policy = policy();
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, HeaderValue::from_static("zulip.testserver"));
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer fixture-secret"),
        );
        assert!(policy.allows(&headers));
        headers.insert(header::HOST, HeaderValue::from_static("other.testserver"));
        assert!(!policy.allows(&headers));
        headers.insert(header::HOST, HeaderValue::from_static("zulip.testserver"));
        headers.append(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer different"),
        );
        assert!(!policy.allows(&headers));
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer different"),
        );
        assert!(!policy.allows(&headers));
    }

    #[test]
    fn django_json_uses_ascii_and_spaces() {
        assert_eq!(
            super::json(&["نام", "📦", "\u{7f}"].map(|name| json!({"value": name}))),
            br#"[{"value": "\u0646\u0627\u0645"}, {"value": "\ud83d\udce6"}, {"value": "\u007f"}]"#
        );
    }

    #[test]
    fn pagination_accepts_bounded_pages_and_simple_filters() {
        let Some(ListQuery::Page(defaults, filter)) = list_query(Resource::User, None) else {
            panic!("expected default pagination");
        };
        assert_eq!((defaults.start, defaults.count), (1, 50));
        assert!(filter.is_none());
        let Some(ListQuery::Page(empty, _)) =
            list_query(Resource::Group, Some("startIndex=99&count=0"))
        else {
            panic!("expected a zero-size page");
        };
        assert_eq!((empty.start, empty.count), (99, 0));
        let Some(ListQuery::Page(_, filter)) =
            list_query(Resource::User, Some("filter=active+Eq+true"))
        else {
            panic!("expected a filtered page");
        };
        assert!(matches!(
            filter,
            Some(Filter::Comparison(Comparison {
                value: FilterValue::Boolean(true),
                ..
            }))
        ));
        let Some(ListQuery::Page(_, filter)) = list_query(
            Resource::User,
            Some("filter=userName+eW+%22%40zulip.com%22"),
        ) else {
            panic!("expected a filtered page");
        };
        assert!(
            matches!(filter, Some(Filter::Comparison(Comparison { value: FilterValue::Text(value), .. })) if value == "%@zulip.com")
        );
        for unsupported in [
            "count=101",
            "count=%D9%A1",
            "filter=active+eq+TRUE",
            "filter=active+eq+true+or+active",
            "filter=displayName+eq+%22Example%22",
            "filter=userName+eq+%22example%5Cpath%22",
            "attributes=id",
        ] {
            assert!(
                list_query(Resource::User, Some(unsupported)).is_none(),
                "{unsupported}"
            );
        }
    }

    #[test]
    fn composite_filters_match_django_precedence() {
        let value =
            r#"active eq true OR active eq false and not (name.formatted co "and (these)")"#;
        let filter = Filter::parse(Resource::User, value).unwrap();
        let mut parameters = Vec::new();
        let condition = filter.condition(&mut parameters);
        assert_eq!(parameters.len(), 3);
        assert_eq!(
            condition,
            "((u.is_active = $1::boolean) OR (u.is_active = $2::boolean)) AND (NOT (u.full_name LIKE $3::text))"
        );
        for invalid in [
            "not active eq false",
            "(active eq true",
            "active eq true)",
            "active eq true and displayName co \"Core\"",
        ] {
            assert!(
                Filter::parse(Resource::User, invalid).is_none(),
                "{invalid}"
            );
        }
        let too_deep = format!("{}active eq true{}", "(".repeat(17), ")".repeat(17));
        assert!(Filter::parse(Resource::User, &too_deep).is_none());
        let too_many = ["active eq false"; 17].join(" and ");
        assert!(Filter::parse(Resource::User, &too_many).is_none());
    }

    #[test]
    fn pagination_errors_and_negative_counts_follow_django_slicing() {
        for (query, expected) in [
            (
                "startIndex=0&count=invalid&filter=invalid",
                "Invalid startIndex (must be >= 1)",
            ),
            ("count=-1", "Negative indexing is not supported."),
            (
                "count=",
                "Invalid pagination values: invalid literal for int() with base 10: ''",
            ),
            (
                "count=x%27y",
                "Invalid pagination values: invalid literal for int() with base 10: \"x'y\"",
            ),
        ] {
            assert!(matches!(
                list_query(Resource::User, Some(query)),
                Some(ListQuery::Invalid(detail)) if detail == expected
            ));
        }
        let Some(ListQuery::Page(empty, None)) =
            list_query(Resource::Group, Some("startIndex=+%2B0_3+&count=-1"))
        else {
            panic!("expected an empty page");
        };
        assert_eq!((empty.start, empty.count), (3, 0));
        let Some(ListQuery::Page(filtered, Some(_))) =
            list_query(Resource::User, Some("count=-1&filter=active+eq+true"))
        else {
            panic!("expected a filtered negative stop");
        };
        assert_eq!((filtered.start, filtered.count), (1, -1));
        assert!(filtered.fits(101));
        assert!(!filtered.fits(102));
        assert!(list_query(Resource::User, Some("count=10000000000000000000000")).is_none());
    }

    #[test]
    fn search_uses_the_body_filter_and_query_pagination() {
        let document = format!(
            r#"{{"schemas":["{SEARCH_SCHEMA}"],"filter":"active eq true","startIndex":7,"count":23}}"#
        );
        let Some(ListQuery::Page(page, Some(filter))) = search_query(
            Some("filter=active+eq+false&startIndex=2&count=4"),
            document.as_bytes(),
        ) else {
            panic!("expected a filtered search");
        };
        assert_eq!((page.start, page.count), (2, 4));
        assert!(matches!(
            filter,
            Filter::Comparison(Comparison {
                value: FilterValue::Boolean(true),
                ..
            })
        ));

        let document = format!(r#"{{"schemas":["{SEARCH_SCHEMA}"]}}"#);
        assert!(matches!(
            search_query(None, document.as_bytes()),
            Some(ListQuery::Invalid(detail)) if detail == "No filter query specified"
        ));
        let Some(ListQuery::Page(_, Some(filter))) =
            search_query(Some("filter=active+eq+false"), document.as_bytes())
        else {
            panic!("expected a search with the query filter");
        };
        assert!(matches!(
            filter,
            Filter::Comparison(Comparison {
                value: FilterValue::Boolean(false),
                ..
            })
        ));

        let invalid = format!(r#"{{"schemas":["{SEARCH_SCHEMA}"],"filter":null}}"#);
        assert!(matches!(
            search_query(Some("filter=active+eq+false"), invalid.as_bytes()),
            Some(ListQuery::Invalid(detail)) if detail == "No filter query specified"
        ));
        assert!(matches!(
            search_query(None, br#"{"schemas":[],"filter":"active eq false"}"#),
            Some(ListQuery::Invalid(detail)) if detail == "Invalid schema uri. Must be SearchRequest."
        ));
        assert!(matches!(
            search_query(None, b"  "),
            Some(ListQuery::Invalid(detail)) if detail == "Invalid schema uri. Must be SearchRequest."
        ));
        assert!(search_query(None, b"{").is_none());
    }

    #[tokio::test]
    #[ignore = "requires an empty PostgreSQL database"]
    async fn scim_reads_scope_users_groups_and_members_to_the_authorized_realm() {
        let dsn = std::env::var("ZULIP_SCIM_READS_TEST_DATABASE_URL").unwrap();
        let (mut client, connection) = tokio_postgres::connect(&dsn, NoTls).await.unwrap();
        let driver = tokio::spawn(connection);
        let tx = client.transaction().await.unwrap();
        tx.batch_execute(
            "CREATE SCHEMA zulip;
             CREATE TABLE zulip.zerver_realm
                 (id integer PRIMARY KEY, uuid uuid, string_id text, deactivated bool);
             CREATE TABLE zulip.zerver_userprofile
                 (id integer PRIMARY KEY, realm_id integer, delivery_email text, full_name text,
                 is_active bool, role smallint, is_bot bool, date_joined timestamptz);
             CREATE TABLE zulip.zerver_usergroup (id bigint PRIMARY KEY, realm_id integer);
             CREATE TABLE zulip.zerver_namedusergroup
                 (usergroup_ptr_id bigint PRIMARY KEY, realm_id integer, name text, deactivated bool);
             CREATE TABLE zulip.zerver_usergroupmembership (user_group_id bigint, user_profile_id integer);
             INSERT INTO zulip.zerver_realm VALUES
                (1, 'ab46d97c-4746-4507-890b-4aeb53245699', 'zulip', false),
                (2, 'ea7d0f7d-8375-43d6-9dbb-ec0592b67361', 'other', false);
             INSERT INTO zulip.zerver_userprofile VALUES
                (1,1,'member@fixture.test','آزاده  احمدی',true,400,false,'2024-01-02T03:04:05.001234Z'),
                (2,1,'inactive@fixture.test','Inactive',false,400,false,'2024-01-02T03:04:05Z'),
                (3,1,'bot@fixture.test','Bot',true,400,true,'2024-01-02T03:04:05Z'),
                (4,2,'other@fixture.test','Another realm',true,400,false,'2024-01-02T03:04:05Z'),
                (5,1,'guest@fixture.test','Guest',true,600,false,'2024-01-02T03:04:05Z');
             INSERT INTO zulip.zerver_usergroup VALUES (3000000001,1),(2,2),(3,1),(4,1),(5,2);
             INSERT INTO zulip.zerver_namedusergroup VALUES
                (3000000001,1,'Core team',false),(2,2,'Other realm',false),(3,1,'Inactive group',true),
                (4,1,'Empty',false),(5,1,'Conflicting realm IDs',false);
             INSERT INTO zulip.zerver_usergroupmembership VALUES
                (3000000001,5),(3000000001,4),(3000000001,3),(3000000001,2),(3000000001,1);",
        ).await.unwrap();
        let mut settings = policy();
        let location = "https://zulip.testserver/scim/v2/Users/1";
        let value: Value = serde_json::from_slice(
            &read_user(&tx, &settings, 1, location)
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            value["name"],
            json!({"givenName": "آزاده", "familyName": " احمدی"})
        );
        assert_eq!(value["meta"]["created"], "2024-01-02T03:04:05.001234+00:00");
        settings.name_formatted = true;
        let value: Value = serde_json::from_slice(
            &read_user(&tx, &settings, 2, location)
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(value["active"], false);
        assert_eq!(value["name"], json!({"formatted": "Inactive"}));
        assert_eq!(value["meta"]["created"], "2024-01-02T03:04:05+00:00");
        for id in [3, 4] {
            assert!(
                read_user(&tx, &settings, id, location)
                    .await
                    .unwrap()
                    .is_none()
            );
        }
        let page: Value = serde_json::from_slice(
            &read_users(&tx, &settings, &Page { start: 2, count: 2 }, None)
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(page["totalResults"], 3);
        assert_eq!(page["startIndex"], 2);
        assert_eq!(page["itemsPerPage"], 2);
        assert_eq!(page["Resources"][0]["id"], "2");
        assert_eq!(page["Resources"][0]["active"], false);
        assert_eq!(page["Resources"][1]["id"], "5");
        for options in [Page { start: 1, count: 0 }, Page { start: 4, count: 3 }] {
            let page: Value = serde_json::from_slice(
                &read_users(&tx, &settings, &options, None)
                    .await
                    .unwrap()
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(page["totalResults"], 3);
            assert_eq!(page["itemsPerPage"], 0);
            assert_eq!(page["Resources"], json!([]));
        }
        for (expression, total, expected) in [
            (r#"userName eq "MEMBER@FIXTURE.TEST""#, 1, Some("1")),
            (r#"userName ew "@fixture.test""#, 3, Some("1")),
            (r#"userName eq "other@fixture.test""#, 0, None),
            (r#"userName eq "bot@fixture.test""#, 0, None),
            (r#"name.formatted eq "آزاده  احمدی""#, 1, Some("1")),
            ("active eq false", 1, Some("2")),
            (
                r#"active eq true or active eq false and userName eq "inactive@fixture.test""#,
                1,
                Some("2"),
            ),
            (
                r#"active eq true or (active eq false and userName eq "inactive@fixture.test")"#,
                3,
                Some("1"),
            ),
            (
                r#"userName eq "bot@fixture.test" or userName eq "other@fixture.test""#,
                0,
                None,
            ),
            ("not (active eq false)", 2, Some("1")),
        ] {
            let filter = Filter::parse(Resource::User, expression).unwrap();
            let body = read_users(&tx, &settings, &Page { start: 1, count: 1 }, Some(&filter))
                .await
                .unwrap()
                .unwrap();
            let page: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(page["totalResults"], total, "{expression}");
            assert_eq!(
                page["Resources"][0]["id"].as_str(),
                expected,
                "{expression}"
            );
        }
        let value: Value = serde_json::from_slice(
            &read_group(&tx, &settings, 3_000_000_001)
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        let members = value["members"].as_array().unwrap();
        assert_eq!(members.len(), 2);
        assert_eq!(members[0]["value"], "1");
        assert_eq!(members[1]["value"], "5");
        let value: Value =
            serde_json::from_slice(&read_group(&tx, &settings, 4).await.unwrap().unwrap()).unwrap();
        assert_eq!(value["members"], json!([]));
        for id in [2, 3, 5] {
            assert!(read_group(&tx, &settings, id).await.unwrap().is_none());
        }
        let (body, vary) = read_groups(&tx, &settings, &Page { start: 1, count: 2 }, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(vary, "Accept-Language, Cookie");
        let page: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(page["totalResults"], 2);
        assert_eq!(page["itemsPerPage"], 2);
        assert_eq!(page["Resources"][0]["id"], "4");
        assert_eq!(page["Resources"][0]["members"], json!([]));
        assert_eq!(page["Resources"][1]["id"], "3000000001");
        assert_eq!(page["Resources"][1]["members"].as_array().unwrap().len(), 2);
        for options in [Page { start: 1, count: 0 }, Page { start: 3, count: 2 }] {
            let (body, vary) = read_groups(&tx, &settings, &options, None)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(vary, "Accept-Language");
            let page: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(page["totalResults"], 2);
            assert_eq!(page["itemsPerPage"], 0);
            assert_eq!(page["Resources"], json!([]));
        }
        for (expression, expected) in [
            (r#"displayName eq "Core team""#, Some("3000000001")),
            (r#"displayName eq "core team""#, None),
            (r#"displayName eq "Other realm""#, None),
            (r#"displayName eq "Inactive group""#, None),
            (
                r#"(displayName eq "Other realm" or displayName eq "Inactive group") or displayName eq "Core team""#,
                Some("3000000001"),
            ),
        ] {
            let filter = Filter::parse(Resource::Group, expression).unwrap();
            let (body, _) =
                read_groups(&tx, &settings, &Page { start: 1, count: 1 }, Some(&filter))
                    .await
                    .unwrap()
                    .unwrap();
            let page: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(
                page["totalResults"],
                usize::from(expected.is_some()),
                "{expression}"
            );
            assert_eq!(
                page["Resources"][0]["id"].as_str(),
                expected,
                "{expression}"
            );
        }
        tx.batch_execute(
            "ALTER TABLE zulip.zerver_realm ADD workplace_users_group_id bigint DEFAULT 0;
             ALTER TABLE zulip.zerver_namedusergroup ADD is_system_group bool DEFAULT false;
             CREATE TABLE zulip.zerver_groupgroupmembership (subgroup_id bigint, supergroup_id bigint);
             CREATE TABLE zulip.zerver_stream
                (realm_id integer, can_add_subscribers_group_id bigint,
                 can_administer_channel_group_id bigint, can_subscribe_group_id bigint);
             CREATE TABLE zulip.zerver_realmauditlog
                (realm_id integer, acting_user_id integer, event_type smallint, event_time timestamptz,
                 extra_data jsonb, backfilled bool, modified_user_group_id bigint, modified_user_id integer);
             INSERT INTO zulip.zerver_usergroupmembership VALUES (4,1),(4,2),(4,5);",
        ).await.unwrap();
        let replacement = patch::PatchOperation::parse(
            br#"{"Operations":[{"op":"replace","path":"members","value":[{"value":"1"}]}]}"#,
        )
        .and_then(group_membership::MembershipChange::parse)
        .unwrap();
        let prepared = group_membership::prepare(&tx, &settings, 4, &replacement)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            prepared.notification.unwrap().events,
            [json!({"type":"user_group", "op":"remove_members", "group_id":4, "user_ids":[5]})]
        );
        let row = tx
            .query_one(
                "SELECT array_agg(user_profile_id ORDER BY user_profile_id) AS members
             FROM zulip.zerver_usergroupmembership WHERE user_group_id = 4",
                &[],
            )
            .await
            .unwrap();
        assert_eq!(row.get::<_, Vec<i32>>("members"), [1, 2]);
        tx.execute(
            "UPDATE zulip.zerver_userprofile SET role = 700 WHERE id = 1",
            &[],
        )
        .await
        .unwrap();
        assert!(
            read_user(&tx, &settings, 1, location)
                .await
                .unwrap()
                .is_none()
        );
        for (resource, id, expected) in [
            (Resource::User, 1, false),
            (Resource::User, 2, false),
            (Resource::User, 3, true),
            (Resource::User, 4, true),
            (Resource::User, 42, true),
            (Resource::Group, 2, true),
            (Resource::Group, 3, true),
            (Resource::Group, 4, false),
            (Resource::Group, 5, true),
            (Resource::Group, 42, true),
            (Resource::Group, 3_000_000_001, false),
        ] {
            assert_eq!(
                resource_is_missing(&tx, &settings, resource, id)
                    .await
                    .unwrap(),
                expected,
                "{} {id}",
                resource.path(),
            );
        }
        settings.realm_uuid = "ea7d0f7d-8375-43d6-9dbb-ec0592b67361".to_owned();
        for resource in [Resource::User, Resource::Group] {
            assert!(
                !resource_is_missing(&tx, &settings, resource, 42)
                    .await
                    .unwrap()
            );
        }
        assert!(
            read_user(&tx, &settings, 1, location)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            read_users(
                &tx,
                &settings,
                &Page {
                    start: 1,
                    count: 10
                },
                None,
            )
            .await
            .unwrap()
            .is_none()
        );
        tx.rollback().await.unwrap();
        drop(client);
        driver.await.unwrap().unwrap();
    }
}
