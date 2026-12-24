//! Request-time realm and legacy login flags for public server settings.

use std::{
    collections::{HashMap, HashSet},
    io,
};

use serde::Deserialize;
use tokio_postgres::GenericClient;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackendMethod {
    pub name: String,
    pub root_supported: bool,
    pub realm_supported: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoginPolicy {
    pub root_landing_page: bool,
    pub ldap_allows_non_email_usernames: bool,
    pub methods: Vec<BackendMethod>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ResolvedLogin {
    InvalidSubdomain,
    SubdomainRequired,
    Available(LoginFlags),
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
pub struct LoginFlags {
    pub realm_id: Option<i32>,
    pub authentication_methods: Vec<(String, bool)>,
    pub email_auth_enabled: bool,
    pub require_email_format_usernames: bool,
}

/// Resolve the stored realm and enabled method rows in one consistent query.
/// No login decision is made here: these are advertised public flags only.
pub async fn read_login_flags(
    db: &impl GenericClient,
    subdomain: &str,
    policy: &LoginPolicy,
) -> io::Result<ResolvedLogin> {
    let row = db
        .query_opt(
            "SELECT realm.id, ARRAY(
                 SELECT method.name::text
                 FROM zulip.zerver_realmauthenticationmethod method
                 WHERE method.realm_id = realm.id
             ) AS methods
             FROM zulip.zerver_realm realm WHERE realm.string_id = $1",
            &[&subdomain],
        )
        .await
        .map_err(io::Error::other)?;
    if let Some(row) = row {
        let realm_id = row.try_get("id").map_err(io::Error::other)?;
        let methods: Vec<String> = row.try_get("methods").map_err(io::Error::other)?;
        return policy
            .advertise(Some((realm_id, methods)))
            .map(ResolvedLogin::Available);
    }
    if !subdomain.is_empty() {
        Ok(ResolvedLogin::InvalidSubdomain)
    } else if policy.root_landing_page {
        Ok(ResolvedLogin::SubdomainRequired)
    } else {
        policy.advertise(None).map(ResolvedLogin::Available)
    }
}

impl LoginPolicy {
    fn advertise(&self, realm: Option<(i32, Vec<String>)>) -> io::Result<LoginFlags> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid login flag policy");
        let known: HashSet<_> = self
            .methods
            .iter()
            .map(|method| method.name.as_str())
            .collect();
        let lower_names: HashSet<_> = known.iter().map(|name| name.to_ascii_lowercase()).collect();
        if lower_names.len() != self.methods.len()
            || !known.contains("Email")
            || !known.contains("LDAP")
            || self.methods.iter().any(|method| {
                method.name.is_empty()
                    || method.name.len() > 80
                    || method.name.trim() != method.name
                    || method.name.eq_ignore_ascii_case("password")
                    || !method
                        .name
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b' ')
                    || (method.realm_supported && !method.root_supported)
            })
        {
            return Err(invalid());
        }
        let realm_methods = realm
            .as_ref()
            .map(|(_, methods)| methods.iter().map(String::as_str).collect::<HashSet<_>>());
        if realm_methods
            .as_ref()
            .is_some_and(|methods| !methods.is_subset(&known))
        {
            return Err(invalid());
        }
        let mut email = false;
        let mut ldap = false;
        let mut authentication_methods = Vec::with_capacity(self.methods.len() + 1);
        authentication_methods.push(("password".to_owned(), false));
        for method in &self.methods {
            let enabled = realm_methods
                .as_ref()
                .map_or(method.root_supported, |actual| {
                    method.realm_supported && actual.contains(method.name.as_str())
                });
            match method.name.as_str() {
                "Email" => email = enabled,
                "LDAP" => ldap = enabled,
                _ => {}
            }
            authentication_methods.push((method.name.to_ascii_lowercase(), enabled));
        }
        authentication_methods[0].1 = email || ldap;
        Ok(LoginFlags {
            realm_id: realm.map(|(realm_id, _)| realm_id),
            authentication_methods,
            email_auth_enabled: email,
            require_email_format_usernames: !(ldap && self.ldap_allows_non_email_usernames),
        })
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrandingPolicy {
    pub root_domain_uri: String,
    pub external_host: String,
    pub external_uri_scheme: String,
    pub realm_hosts: std::collections::BTreeMap<String, String>,
    pub markdown_version: i32,
    pub default_description: String,
    pub web_public_streams_enabled: bool,
    pub limited_plan: i32,
    pub enable_gravatar: bool,
    pub default_icon_url: String,
    pub public_upload_base: Option<String>,
}

impl BrandingPolicy {
    pub(super) fn realm_url(&self, subdomain: &str) -> String {
        let host = if subdomain.is_empty() {
            self.external_host.clone()
        } else {
            self.realm_hosts
                .get(subdomain)
                .cloned()
                .unwrap_or_else(|| format!("{subdomain}.{}", self.external_host))
        };
        format!("{}{host}", self.external_uri_scheme)
    }
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
pub struct PublicBranding {
    pub realm_url: String,
    pub realm_name: Option<String>,
    pub realm_icon: Option<String>,
    pub realm_description: Option<String>,
    pub realm_web_public_access_enabled: bool,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
pub enum BrandingRead {
    Available(PublicBranding),
    MissingRealm,
    RenderInDjango,
}

/// Resolve branding for the selected realm. The stored rendering is reused
/// only when Django would reuse it; it is not a new Markdown renderer.
pub async fn read_public_branding(
    db: &impl GenericClient,
    realm_id: Option<i32>,
    policy: &BrandingPolicy,
) -> io::Result<BrandingRead> {
    let Some(realm_id) = realm_id else {
        return Ok(BrandingRead::Available(PublicBranding {
            realm_url: policy.root_domain_uri.clone(),
            realm_name: None,
            realm_icon: None,
            realm_description: None,
            realm_web_public_access_enabled: false,
        }));
    };
    let row = db
        .query_opt(
            "SELECT realm.string_id, realm.name, realm.icon_source::text, realm.icon_version::integer,
                    realm.rendered_description, realm.rendered_description_version::integer,
                    ($2 AND realm.plan_type::integer <> $3 AND realm.enable_spectator_access
                     AND EXISTS (
                        SELECT 1 FROM zulip.zerver_stream stream
                        WHERE stream.realm_id = realm.id AND stream.is_web_public
                        AND NOT stream.invite_only AND stream.history_public_to_subscribers
                     )) AS web_public
             FROM zulip.zerver_realm realm WHERE realm.id = $1",
            &[
                &realm_id,
                &policy.web_public_streams_enabled,
                &policy.limited_plan,
            ],
        )
        .await
        .map_err(io::Error::other)?;
    let Some(row) = row else {
        return Ok(BrandingRead::MissingRealm);
    };
    let rendered: Option<String> = row
        .try_get("rendered_description")
        .map_err(io::Error::other)?;
    let version: Option<i32> = row
        .try_get("rendered_description_version")
        .map_err(io::Error::other)?;
    let Some((rendered, _)) = rendered
        .zip(version)
        .filter(|(_, version)| *version >= policy.markdown_version)
    else {
        return Ok(BrandingRead::RenderInDjango);
    };

    let subdomain: String = row.try_get("string_id").map_err(io::Error::other)?;
    let source: String = row.try_get("icon_source").map_err(io::Error::other)?;
    let base = policy
        .public_upload_base
        .as_deref()
        .unwrap_or("/user_avatars/");
    if source == "U" && !base.ends_with('/') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid public icon base",
        ));
    }
    let icon = super::realm_assets::icon_url(
        realm_id,
        &subdomain,
        &source,
        row.try_get("icon_version").map_err(io::Error::other)?,
        policy.enable_gravatar,
        &policy.default_icon_url,
        base,
    );

    Ok(BrandingRead::Available(PublicBranding {
        realm_url: policy.realm_url(&subdomain),
        realm_name: Some(row.try_get("name").map_err(io::Error::other)?),
        realm_icon: Some(icon),
        realm_description: Some(if rendered.is_empty() {
            policy.default_description.clone()
        } else {
            rendered
        }),
        realm_web_public_access_enabled: row.try_get("web_public").map_err(io::Error::other)?,
    }))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderEntry {
    pub backend: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub limit_to_subdomains: Option<Vec<String>>,
    pub advertisement: ProviderAdvertisement,
}

#[derive(Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderAdvertisement {
    pub name: String,
    pub display_name: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub display_icon: Option<String>,
    pub login_url: String,
    pub signup_url: String,
}

/// Apply current enabled backends and identity-provider scopes without
/// altering catalogue order or making authentication decisions.
pub fn external_provider_advertisements<'a>(
    entries: &'a [ProviderEntry],
    flags: &LoginFlags,
    selected_subdomain: Option<&str>,
) -> io::Result<Vec<&'a ProviderAdvertisement>> {
    let mut selected = Vec::new();
    for entry in entries {
        let enabled = flags
            .authentication_methods
            .iter()
            .find(|(method, _)| method == &entry.backend)
            .map(|(_, enabled)| *enabled)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unknown advertised login backend",
                )
            })?;
        let in_scope = entry.limit_to_subdomains.as_ref().is_none_or(|scope| {
            selected_subdomain.is_some_and(|subdomain| scope.iter().any(|name| name == subdomain))
        });
        if enabled && in_scope {
            selected.push(&entry.advertisement);
        }
    }
    Ok(selected)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SocialAuthStartPolicy {
    pub origin: String,
    pub providers: HashSet<String>,
    #[serde(default)]
    pub idps: HashMap<String, HashSet<String>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SamlMetadataPolicy {
    pub origin: String,
    pub default_language: String,
    pub xml: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingsPolicy {
    format: u32,
    pub zulip_version: String,
    pub zulip_merge_base: String,
    pub zulip_feature_level: u32,
    pub push_notifications_enabled: bool,
    pub root_subdomain_aliases: Vec<String>,
    pub login: LoginPolicy,
    pub branding: BrandingPolicy,
    pub external_providers: Vec<ProviderEntry>,
    pub social_auth_start: Option<SocialAuthStartPolicy>,
    saml_metadata: Option<Vec<SamlMetadataPolicy>>,
}

impl SettingsPolicy {
    pub fn from_export(contents: &[u8]) -> io::Result<Self> {
        let config: Self = serde_json::from_slice(contents).map_err(io::Error::other)?;
        if config.format != 1 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unsupported public settings export",
            ));
        }
        Ok(config)
    }
}

#[derive(Debug)]
pub enum SettingsResponse {
    Ready(axum::http::Response<Vec<u8>>),
    NeedsDjango,
}

#[derive(Clone, Copy)]
pub struct SettingsContext<'a> {
    pub host_subdomain: &'a str,
    pub session_realm: Option<(i32, &'a str)>,
}

pub struct SettingsResponses(super::locale::Locales);

impl SettingsResponses {
    pub fn from_catalogs(directory: &std::path::Path) -> Result<Self, Box<dyn std::error::Error>> {
        super::locale::Locales::load(directory).map(Self)
    }

    /// Build the complete anonymous response from one database snapshot.
    /// The caller still owns host validation and client bookkeeping.
    pub async fn read(
        &self,
        db: &impl tokio_postgres::GenericClient,
        context: SettingsContext<'_>,
        policy: &SettingsPolicy,
        method: &axum::http::Method,
        headers: &axum::http::HeaderMap,
    ) -> io::Result<SettingsResponse> {
        use super::{locale::Locales, user_agent};
        use axum::http::{Method, Response, StatusCode, header};

        let language = Locales::for_request(headers);
        let response = Response::builder()
            .header(header::CONTENT_LANGUAGE, language)
            .header(header::VARY, "Accept-Language, Cookie");
        if !matches!(*method, Method::GET | Method::HEAD) {
            return Ok(SettingsResponse::Ready(
                response
                    .status(StatusCode::METHOD_NOT_ALLOWED)
                    .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
                    .header(header::CONTENT_LENGTH, "0")
                    .header(header::ALLOW, "GET, HEAD")
                    .body(Vec::new())
                    .expect("static response fields"),
            ));
        }

        let value = headers.get(header::USER_AGENT).map(user_agent::decode);
        let agent = value.as_deref().unwrap_or("Missing User-Agent");
        let Some(parts) = user_agent::parse(agent) else {
            return Ok(SettingsResponse::NeedsDjango);
        };
        let incompatible = parts
            .name("name")
            .is_some_and(|name| name.as_str() == "ZulipInvalid");
        let login = read_login_flags(db, context.host_subdomain, &policy.login).await?;
        let (status, body) = match login {
            ResolvedLogin::InvalidSubdomain | ResolvedLogin::SubdomainRequired => {
                let source = if login == ResolvedLogin::InvalidSubdomain {
                    "Invalid subdomain"
                } else {
                    "Subdomain required"
                };
                (
                    StatusCode::BAD_REQUEST,
                    serde_json::to_vec(&SettingsError {
                        result: "error",
                        msg: self.0.gettext(language, source),
                        code: "BAD_REQUEST",
                    }),
                )
            }
            ResolvedLogin::Available(login) => {
                let profile_policy;
                let (profile_flags, selected_subdomain) =
                    if let Some((id, realm)) = context.session_realm {
                        if Some(id) == login.realm_id && realm == context.host_subdomain {
                            (&login, Some(realm))
                        } else {
                            let ResolvedLogin::Available(current) =
                                read_login_flags(db, realm, &policy.login).await?
                            else {
                                return Ok(SettingsResponse::NeedsDjango);
                            };
                            if current.realm_id != Some(id) {
                                return Ok(SettingsResponse::NeedsDjango);
                            }
                            profile_policy = current;
                            (&profile_policy, Some(realm))
                        }
                    } else {
                        (&login, login.realm_id.map(|_| context.host_subdomain))
                    };
                let BrandingRead::Available(branding) =
                    read_public_branding(db, profile_flags.realm_id, &policy.branding).await?
                else {
                    return Ok(SettingsResponse::NeedsDjango);
                };
                let external_providers = external_provider_advertisements(
                    &policy.external_providers,
                    profile_flags,
                    selected_subdomain,
                )?;
                (
                    StatusCode::OK,
                    serde_json::to_vec(&SettingsSuccess {
                        result: "success",
                        msg: "",
                        authentication_methods: OrderedMethods(&login.authentication_methods),
                        zulip_version: &policy.zulip_version,
                        zulip_merge_base: &policy.zulip_merge_base,
                        zulip_feature_level: policy.zulip_feature_level,
                        push_notifications_enabled: policy.push_notifications_enabled,
                        is_incompatible: incompatible,
                        email_auth_enabled: profile_flags.email_auth_enabled,
                        require_email_format_usernames: profile_flags
                            .require_email_format_usernames,
                        realm_url: &branding.realm_url,
                        realm_name: branding.realm_name.as_deref(),
                        realm_icon: branding.realm_icon.as_deref(),
                        realm_description: branding.realm_description.as_deref(),
                        realm_web_public_access_enabled: branding.realm_web_public_access_enabled,
                        external_authentication_methods: external_providers,
                        realm_uri: &branding.realm_url,
                    }),
                )
            }
        };
        let mut body = body.map_err(io::Error::other)?;
        body.push(b'\n');
        let len = body.len();
        if *method == Method::HEAD {
            body.clear();
        }
        Ok(SettingsResponse::Ready(
            response
                .status(status)
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::CONTENT_LENGTH, len)
                .body(body)
                .expect("valid response fields"),
        ))
    }
}

struct OrderedMethods<'a>(&'a [(String, bool)]);

impl serde::Serialize for OrderedMethods<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self.0.iter().map(|(name, enabled)| (name, enabled)))
    }
}

#[derive(serde::Serialize)]
struct SettingsSuccess<'a> {
    result: &'static str,
    msg: &'static str,
    authentication_methods: OrderedMethods<'a>,
    zulip_version: &'a str,
    zulip_merge_base: &'a str,
    zulip_feature_level: u32,
    push_notifications_enabled: bool,
    is_incompatible: bool,
    email_auth_enabled: bool,
    require_email_format_usernames: bool,
    realm_url: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    realm_name: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    realm_icon: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    realm_description: Option<&'a str>,
    realm_web_public_access_enabled: bool,
    external_authentication_methods: Vec<&'a ProviderAdvertisement>,
    realm_uri: &'a str,
}

#[derive(serde::Serialize)]
struct SettingsError<'a> {
    result: &'static str,
    msg: &'a str,
    code: &'static str,
}

impl SettingsPolicy {
    #[cfg(unix)]
    pub fn from_file(policy_file: &std::path::Path) -> Result<Self, Box<dyn std::error::Error>> {
        use std::{
            fs::OpenOptions,
            io::Read,
            os::unix::fs::{OpenOptionsExt, PermissionsExt},
        };

        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(policy_file)?;
        let metadata = file.metadata()?;
        const MAX_POLICY: u64 = 512 * 1024;
        if !metadata.is_file()
            || metadata.permissions().mode() & 0o077 != 0
            || metadata.len() > MAX_POLICY
        {
            return Err("server settings require a bounded, private policy file".into());
        }
        let mut raw = Vec::new();
        file.take(MAX_POLICY + 1).read_to_end(&mut raw)?;
        if raw.len() as u64 > MAX_POLICY {
            return Err("server settings policy exceeded its file limit".into());
        }
        Self::from_export(&raw).map_err(Into::into)
    }
}

#[cfg(unix)]
struct SettingsPilot {
    db: super::database::Database,
    responses: SettingsResponses,
    policy: SettingsPolicy,
    sessions: Option<super::session::Sessions>,
    anonymous_home: Option<AnonymousHome>,
}

#[cfg(unix)]
struct AnonymousHome {
    subdomain: String,
    host: String,
    login_path: String,
}

#[cfg(unix)]
pub async fn pilot_router(
    database: &str,
    policy_file: &std::path::Path,
    locale_dir: &std::path::Path,
    session: Option<super::SessionConfig<'_>>,
    anonymous_home: Option<(&str, String)>,
) -> Result<axum::Router, Box<dyn std::error::Error>> {
    use axum::{Router, routing::any};
    use std::sync::Arc;

    let mut policy = SettingsPolicy::from_file(policy_file)?;
    let saml_metadata = policy
        .saml_metadata
        .take()
        .map(super::saml_metadata::router)
        .transpose()?;
    if !canonical_hostname(&policy.branding.external_host) {
        return Err(
            "server settings pilot requires a canonical external host without a port".into(),
        );
    }
    if policy
        .branding
        .realm_hosts
        .iter()
        .any(|(realm, host)| !canonical_label(realm) || !canonical_hostname(host))
    {
        return Err("server settings pilot requires canonical custom hosts without ports".into());
    }
    let anonymous_home = if let Some((subdomain, login_path)) = anonymous_home {
        let Some(host) = ordinary_realm_host(subdomain, &policy)
            .filter(|_| anonymous_home_login_path(&login_path))
        else {
            return Err(
                "Anonymous home requires an ordinary subdomain and a local login path".into(),
            );
        };
        Some(AnonymousHome {
            subdomain: subdomain.to_owned(),
            host,
            login_path,
        })
    } else {
        None
    };
    let pilot = Arc::new(SettingsPilot {
        db: super::database::Database::connect(database, false).await?,
        policy,
        responses: SettingsResponses::from_catalogs(locale_dir)?,
        sessions: session.map(super::session::Sessions::new).transpose()?,
        anonymous_home,
    });
    let routes = Router::new()
        .route("/api/v1/server_settings", any(serve_settings))
        .route("/llms.txt", axum::routing::get(serve_llms_txt));
    let routes = if pilot.anonymous_home.is_some() {
        routes.route("/", axum::routing::get(serve_anonymous_home))
    } else {
        routes
    };
    let routes = routes.with_state(pilot);
    Ok(if let Some(saml_metadata) = saml_metadata {
        routes.merge(saml_metadata)
    } else {
        routes
    })
}

pub(super) fn anonymous_home_login_path(path: &str) -> bool {
    path.len() <= 128
        && path.starts_with('/')
        && path.ends_with('/')
        && path.len() > 2
        && path[1..path.len() - 1].split('/').all(|segment| {
            !segment.is_empty()
                && segment
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
        })
}

#[cfg(unix)]
fn anonymous_home_destination(path: &str, query: Option<&str>) -> Option<String> {
    use std::fmt::Write as _;

    let Some(query) = query.filter(|query| !query.is_empty()) else {
        return Some(path.to_owned());
    };
    // Keep the original query bytes Django's get_full_path preserves, then
    // quote them in the next field with a slash as an extra safe character.
    if query.len() > 2048
        || !query
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.~/%[]=:;$&()+,!?*@'".contains(&byte))
    {
        return None;
    }
    let mut location = format!("{path}?next=/%3F");
    for byte in query.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~/".contains(&byte) {
            location.push(char::from(byte));
        } else {
            write!(location, "%{byte:02X}").expect("writing to String is infallible");
        }
    }
    Some(location)
}

#[cfg(all(test, unix))]
#[test]
fn anonymous_home_preserves_query_bytes_and_requires_a_local_login_path() {
    let path = "/accounts/login/sso/";
    assert!(anonymous_home_login_path(path));
    for rejected in [
        "/",
        "//elsewhere/",
        "/login/?next=/",
        "/login/../",
        "/login//",
    ] {
        assert!(!anonymous_home_login_path(rejected));
    }
    assert_eq!(
        anonymous_home_destination(path, Some("")).as_deref(),
        Some(path)
    );
    assert_eq!(
        anonymous_home_destination(path, Some("next=/a+b%20&topic=x&topic=y")).as_deref(),
        Some("/accounts/login/sso/?next=/%3Fnext%3D/a%2Bb%2520%26topic%3Dx%26topic%3Dy"),
    );
    assert_eq!(anonymous_home_destination(path, Some("topic=سلام")), None);
}

#[cfg(unix)]
async fn serve_anonymous_home(
    axum::extract::State(pilot): axum::extract::State<std::sync::Arc<SettingsPilot>>,
    uri: axum::http::Uri,
    headers: axum::http::HeaderMap,
) -> axum::response::Response {
    use axum::{
        http::{StatusCode, header},
        response::IntoResponse,
    };

    let fallback = || {
        (
            StatusCode::NOT_IMPLEMENTED,
            [("x-accel-redirect", "@zulip_django_anonymous_home")],
        )
            .into_response()
    };
    let Some(home) = &pilot.anonymous_home else {
        return fallback();
    };
    if uri.path() != "/"
        || !headers
            .get(header::HOST)
            .is_some_and(|host| host == home.host.as_str())
        || headers.get_all(header::HOST).iter().nth(1).is_some()
        || headers.contains_key(header::COOKIE)
        || headers.contains_key(header::AUTHORIZATION)
        || headers.contains_key(header::TRANSFER_ENCODING)
        || headers
            .get(header::CONTENT_LENGTH)
            .is_some_and(|value| value != "0")
    {
        return fallback();
    }
    let Some(location) = anonymous_home_destination(&home.login_path, uri.query()) else {
        return fallback();
    };
    let branding = &pilot.policy.branding;
    let Ok(db) = pilot.db.client().await else {
        return fallback();
    };
    let outcome = db
        .query_opt(
            "SELECT 1 FROM zulip.zerver_realm AS realm
         WHERE realm.string_id = $1 AND NOT realm.deactivated
           AND NOT ($2 AND realm.plan_type::integer <> $3 AND realm.enable_spectator_access
               AND EXISTS (
                   SELECT 1 FROM zulip.zerver_stream AS stream
                   WHERE stream.realm_id = realm.id AND stream.is_web_public
                     AND NOT stream.invite_only AND stream.history_public_to_subscribers
               ))",
            &[
                &home.subdomain,
                &branding.web_public_streams_enabled,
                &branding.limited_plan,
            ],
        )
        .await;
    if !matches!(outcome, Ok(Some(_))) {
        return fallback();
    }
    (
        StatusCode::FOUND,
        [
            (header::LOCATION, location.as_str()),
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (
                header::CONTENT_LANGUAGE,
                super::locale::Locales::for_request(&headers),
            ),
            (header::VARY, "Accept-Language, Cookie"),
        ],
    )
        .into_response()
}

#[cfg(unix)]
async fn serve_llms_txt(
    axum::extract::State(pilot): axum::extract::State<std::sync::Arc<SettingsPilot>>,
    uri: axum::http::Uri,
    headers: axum::http::HeaderMap,
) -> axum::response::Response {
    use super::llms_txt::Document;
    use axum::{
        http::{StatusCode, header},
        response::IntoResponse,
    };

    let fallback = || {
        (
            StatusCode::NOT_IMPLEMENTED,
            [("x-accel-redirect", "@zulip_django_llms_txt")],
        )
            .into_response()
    };
    if uri.path() != "/llms.txt"
        || headers.contains_key(header::COOKIE)
        || headers.contains_key(header::AUTHORIZATION)
    {
        return fallback();
    }
    let mut hosts = headers.get_all(header::HOST).iter();
    let Some(host) = hosts.next().and_then(|value| value.to_str().ok()) else {
        return fallback();
    };
    let Some(subdomain) = host_subdomain(host, &pilot.policy) else {
        return fallback();
    };
    let branding = &pilot.policy.branding;
    let realm_url = branding.realm_url(subdomain);
    if hosts.next().is_some()
        || branding.realm_hosts.contains_key(subdomain)
        || branding
            .realm_hosts
            .values()
            .any(|mapped_host| mapped_host == host)
        || realm_url.strip_prefix(&branding.external_uri_scheme) != Some(host)
    {
        return fallback();
    }
    let Ok(db) = pilot.db.client().await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let (status, content_type, body) =
        match super::llms_txt::read(db.as_ref(), subdomain, branding).await {
            Ok(Document::Text(text)) => (StatusCode::OK, "text/plain; charset=utf-8", text),
            Ok(Document::NoPublicChannels) => (
                StatusCode::NOT_FOUND,
                "text/html; charset=utf-8",
                String::new(),
            ),
            Ok(Document::Delegate) => return fallback(),
            Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
        };
    (
        status,
        [
            (header::CONTENT_TYPE, content_type),
            (
                header::CONTENT_LANGUAGE,
                super::locale::Locales::for_request(&headers),
            ),
            (header::VARY, "Accept-Language, Cookie"),
        ],
        body,
    )
        .into_response()
}

#[cfg(unix)]
fn canonical_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 63
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

#[cfg(unix)]
fn canonical_hostname(host: &str) -> bool {
    host.len() <= 253 && host.split('.').all(canonical_label)
}

#[cfg(unix)]
fn host_subdomain<'a>(host: &'a str, policy: &'a SettingsPolicy) -> Option<&'a str> {
    if !canonical_hostname(host) {
        return None;
    }
    let external = &policy.branding.external_host;
    if host == external {
        return Some("");
    }
    if let Some(label) = host
        .strip_suffix(external)
        .and_then(|part| part.strip_suffix('.'))
    {
        if !canonical_label(label) {
            return None;
        }
        if policy
            .root_subdomain_aliases
            .iter()
            .any(|alias| alias == label)
        {
            return Some("");
        }
        return Some(label);
    }
    policy
        .branding
        .realm_hosts
        .iter()
        .find_map(|(subdomain, exact_host)| (host == exact_host).then_some(subdomain.as_str()))
}

#[cfg(unix)]
pub(super) fn ordinary_realm_host(subdomain: &str, policy: &SettingsPolicy) -> Option<String> {
    let host = format!("{subdomain}.{}", policy.branding.external_host);
    (host_subdomain(&host, policy) == Some(subdomain)
        && !policy.branding.realm_hosts.contains_key(subdomain)
        && !policy
            .branding
            .realm_hosts
            .values()
            .any(|mapped| mapped == &host))
    .then_some(host)
}

#[cfg(unix)]
async fn serve_settings(
    axum::extract::State(pilot): axum::extract::State<std::sync::Arc<SettingsPilot>>,
    uri: axum::http::Uri,
    method: axum::http::Method,
    headers: axum::http::HeaderMap,
) -> axum::response::Response {
    use super::activity::{client_name, resolve_client};
    use axum::{
        body::Body,
        http::{Method, StatusCode, header},
        response::IntoResponse,
    };
    use tokio_postgres::IsolationLevel;

    // Only the staging reverse proxy consumes this fallback response.
    let fallback = || StatusCode::IM_A_TEAPOT.into_response();
    if uri.path() != "/api/v1/server_settings"
        || !matches!(method, Method::GET | Method::HEAD)
        || headers.contains_key(header::AUTHORIZATION)
    {
        return fallback();
    }
    let mut hosts = headers.get_all(header::HOST).iter();
    let Some(host) = hosts.next().and_then(|value| value.to_str().ok()) else {
        return fallback();
    };
    if hosts.next().is_some() {
        return fallback();
    }
    let Some(subdomain) = host_subdomain(host, &pilot.policy) else {
        return fallback();
    };
    let authenticated = if headers.contains_key(header::COOKIE) {
        use super::session::SessionLookup;

        let Some(sessions) = &pilot.sessions else {
            return fallback();
        };
        let mut lines = headers.get_all(header::COOKIE).iter();
        let Some(line) = lines.next().and_then(|line| line.to_str().ok()) else {
            return fallback();
        };
        let mut keys = HashSet::new();
        if lines.next().is_some()
            || !line.split(';').all(|cookie| {
                cookie.trim().split_once('=').is_some_and(|(key, value)| {
                    !key.is_empty()
                        && key
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
                        && !value.starts_with('"')
                        && keys.insert(key)
                })
            })
        {
            return fallback();
        }
        let Ok(SessionLookup::User(user, _)) = sessions.lookup(&pilot.db, &headers).await else {
            return fallback();
        };
        if !user.active || user.realm_deactivated {
            return fallback();
        }
        Some(user)
    } else {
        None
    };
    let Ok(mut writer) = pilot.db.writer().await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Ok(tx) = writer
        .build_transaction()
        .read_only(true)
        .isolation_level(IsolationLevel::RepeatableRead)
        .start()
        .await
    else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let result = pilot
        .responses
        .read(
            &tx,
            SettingsContext {
                host_subdomain: subdomain,
                session_realm: authenticated
                    .as_ref()
                    .map(|user| (user.realm_id, user.subdomain.as_str())),
            },
            &pilot.policy,
            &method,
            &headers,
        )
        .await;
    if tx.commit().await.is_err() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    match result {
        Ok(SettingsResponse::Ready(response)) => {
            let client = client_name(None, uri.query(), &headers);
            if resolve_client(&writer, &client).await.is_err() {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            response.map(Body::from)
        }
        Ok(SettingsResponse::NeedsDjango) => fallback(),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}
