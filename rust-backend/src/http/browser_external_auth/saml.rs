//! Service-provider-initiated browser sign-in against a configured SAML IdP.

use std::{error::Error, fs, path::Path, sync::Arc, time::Duration};

use axum::{
    Router,
    body::to_bytes,
    extract::{Request, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use rand::distr::{Alphanumeric, SampleString};
use redis::aio::{ConnectionManager, ConnectionManagerConfig};
use samael::prelude::*;
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;
use url::Url;

use crate::account_identity::standard_email;

use super::{
    ActivityConfig, Credential, ExternalSignIn, Policy, SessionConfig, complete, configure,
    external_identity, handoff_location, native_sign_in_error, oidc::browser_cookie,
    oidc::provider_sign_in_enabled, oidc_signup, unavailable,
};
use crate::http::form::Form;

const CALLBACK: &str = "/complete/saml/";
const METADATA: &str = "/saml/metadata.xml";
const COOKIE: &str = "__Host-zulip-saml";
const STATE_AGE: u32 = 300;
const MAX_FORM_BYTES: usize = 96 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    idp: String,
    entity_id: String,
    idp_metadata: String,
    email_attribute: String,
    full_name_attribute: Option<String>,
    permanent_id_attribute: Option<String>,
    request_signing: Option<RequestSigning>,
    session: Policy,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RequestSigning {
    certificate: String,
    private_key: String,
}

impl Settings {
    fn read(path: &Path) -> Result<Self, Box<dyn Error>> {
        let settings: Self = serde_json::from_slice(&fs::read(path)?)?;
        if settings.idp.is_empty()
            || settings.idp.len() > 64
            || !settings
                .idp
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            || settings.entity_id.trim().is_empty()
            || settings.email_attribute.trim().is_empty()
            || settings.email_attribute.len() > 512
            || settings.email_attribute.chars().any(char::is_control)
            || settings
                .permanent_id_attribute
                .as_ref()
                .is_some_and(|attribute| {
                    attribute.trim().is_empty()
                        || attribute.len() > 512
                        || attribute.chars().any(char::is_control)
                })
            || settings
                .full_name_attribute
                .as_deref()
                .is_some_and(|attribute| {
                    attribute.trim().is_empty()
                        || attribute.len() > 512
                        || attribute.chars().any(char::is_control)
                })
            || settings.session.jwt_key.is_some()
            || settings.session.handoff
            || settings.session.send_login_emails
        {
            return Err("Invalid native SAML policy".into());
        }
        Ok(settings)
    }

    fn links_subject(&self) -> bool {
        self.permanent_id_attribute
            .as_ref()
            .is_some_and(|name| *name != self.email_attribute)
    }

    fn path(&self) -> String {
        format!("/accounts/login/social/saml/{}", self.idp)
    }
}

pub fn login_path(path: &Path) -> Result<String, Box<dyn Error>> {
    Ok(Settings::read(path)?.path())
}

pub fn signup_policy(path: &Path) -> Result<oidc_signup::Policy, Box<dyn Error>> {
    let settings = Settings::read(path)?;
    Ok(oidc_signup::Policy::saml(
        &settings.idp,
        settings.links_subject(),
        settings.session.realm_id,
    ))
}

struct Login {
    sign_in: ExternalSignIn,
    provider: ServiceProvider,
    provider_name: String,
    authorization_url: String,
    metadata: String,
    email_attribute: String,
    full_name_attribute: Option<String>,
    permanent_id_attribute: Option<String>,
    identity_policy: Option<external_identity::Policy>,
    signup: Option<oidc_signup::Policy>,
    pending: ConnectionManager,
    slots: Arc<Semaphore>,
}

#[derive(Deserialize, Serialize)]
struct Pending {
    request: String,
    redirect: String,
    #[serde(default)]
    signup: bool,
    #[serde(default)]
    invitation: Option<String>,
}

pub async fn router(
    database: &str,
    sessions: SessionConfig<'_>,
    activity: ActivityConfig<'_>,
    redis_url: &str,
    policy: &Path,
    native_browser: (&str, &str),
    (profiles, signup_enabled): (Option<&Path>, bool),
) -> Result<Router, Box<dyn Error>> {
    let settings = Settings::read(policy)?;
    let login_path = settings.path();
    let signup = signup_enabled.then(|| {
        oidc_signup::Policy::saml(
            &settings.idp,
            settings.links_subject(),
            settings.session.realm_id,
        )
    });
    let permanent_id_attribute = settings
        .permanent_id_attribute
        .filter(|name| *name != settings.email_attribute);
    let identity_policy = if permanent_id_attribute.is_some() {
        let profiles = profiles.ok_or("SAML external identity requires native profiles")?;
        Some(external_identity::Policy::load(
            format!("saml:{}", settings.idp),
            profiles,
        )?)
    } else {
        None
    };
    let sign_in = configure(
        database,
        sessions,
        activity,
        settings.session,
        Some(native_browser),
        identity_policy.is_some(),
    )
    .await?;
    let idp = EntityDescriptor::from_xml(&settings.idp_metadata)?;
    let mut builder =
        ServiceProvider::builder(&settings.entity_id, format!("{}{CALLBACK}", sign_in.origin));
    if let Some(signing) = settings.request_signing {
        let key = PrivateKey::from_pem(signing.private_key.as_bytes())?;
        let certificate = Certificate::from_pem(signing.certificate.as_bytes())?;
        builder = builder
            .signing_credentials(SigningCredentials::new(key, certificate)?)
            .authn_requests_signed(true);
    }
    let provider = builder.build_with_idp(idp)?;
    let authorization_url = provider
        .idp_sso_url(Binding::HttpRedirect)
        .ok_or("SAML identity provider has no Redirect binding")?
        .to_owned();
    let url = Url::parse(&authorization_url)?;
    if url.scheme() != "https"
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err("SAML identity provider requires an HTTPS sign-in URL".into());
    }
    let metadata_xml = provider.metadata()?.to_xml_document()?;
    let redis = redis::Client::open(redis_url)?;
    if redis.get_connection_info().redis_settings().db() != 0 {
        return Err("Native SAML uses the private authentication Redis database".into());
    }
    let pending = ConnectionManager::new_with_config(
        redis,
        ConnectionManagerConfig::new()
            .set_number_of_retries(1)
            .set_connection_timeout(Some(Duration::from_secs(5)))
            .set_response_timeout(Some(Duration::from_secs(5))),
    )
    .await?;
    let mut routes = Router::new().route(&login_path, get(start));
    if let Some(policy) = &signup {
        routes = routes.route(&policy.path, get(start));
    }
    let state = Login {
        sign_in,
        provider,
        provider_name: settings.idp,
        authorization_url,
        metadata: metadata_xml,
        email_attribute: settings.email_attribute,
        full_name_attribute: settings.full_name_attribute,
        permanent_id_attribute,
        identity_policy,
        signup,
        pending,
        slots: Arc::new(Semaphore::new(8)),
    };
    Ok(routes
        .route(CALLBACK, post(callback))
        .route(METADATA, get(metadata))
        .with_state(Arc::new(state)))
}

fn valid_host(state: &Login, request: &Request) -> bool {
    let headers = request.headers();
    let mut hosts = headers.get_all(header::HOST).iter();
    hosts.next() == Some(&state.sign_in.host)
        && hosts.next().is_none()
        && !headers.contains_key(header::AUTHORIZATION)
        && request
            .uri()
            .query()
            .is_none_or(|query| query.len() <= 8192)
}

async fn metadata(State(state): State<Arc<Login>>, request: Request) -> Response {
    if !valid_host(&state, &request) {
        return StatusCode::NOT_FOUND.into_response();
    }
    (
        [(
            header::CONTENT_TYPE,
            "application/samlmetadata+xml; charset=utf-8",
        )],
        state.metadata.clone(),
    )
        .into_response()
}

fn pending_key(state: &Login, token: &str, browser: &str) -> String {
    format!("native_saml:{}:{token}:{browser}", state.sign_in.realm_id)
}

fn invalid() -> Response {
    native_sign_in_error(StatusCode::BAD_REQUEST, "Invalid SAML sign-in")
}

fn disabled() -> Response {
    native_sign_in_error(
        StatusCode::FORBIDDEN,
        "SAML sign-in is disabled for this organization.",
    )
}

fn cookie(value: &str, age: u32) -> HeaderValue {
    // The HTTPS identity provider sends the response as a cross-site form POST.
    HeaderValue::from_str(&format!(
        "{COOKIE}={value}; Secure; HttpOnly; SameSite=None; Path=/; Max-Age={age}"
    ))
    .expect("validated SAML browser token")
}

fn prevent_caching(response: &mut Response) {
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
}

async fn start(State(state): State<Arc<Login>>, request: Request) -> Response {
    if !valid_host(&state, &request) {
        return invalid();
    }
    match provider_sign_in_enabled(&state.sign_in, "SAML").await {
        Ok(true) => {}
        Ok(false) => return disabled(),
        Err(_) => return unavailable(),
    }
    let Ok(form) = Form::from_query(request.uri().query()) else {
        return invalid();
    };
    let Some(redirect) = handoff_location(&state.sign_in.origin, form.value("next").unwrap_or("/"))
    else {
        return invalid();
    };
    let signup = state
        .signup
        .as_ref()
        .is_some_and(|policy| policy.path == request.uri().path());
    let invitation = if signup {
        let value = form
            .value("multiuse_object_key")
            .filter(|key| !key.is_empty());
        if value.is_some_and(|key| !crate::http::user_reads::native_signup::valid_key(key)) {
            return invalid();
        }
        value.map(str::to_owned)
    } else {
        None
    };
    let (relay, browser) = {
        let mut rng = rand::rng();
        (
            Alphanumeric.sample_string(&mut rng, 32),
            Alphanumeric.sample_string(&mut rng, 32),
        )
    };
    let Ok(slot) = Arc::clone(&state.slots).try_acquire_owned() else {
        return unavailable();
    };
    let authorization = Arc::clone(&state);
    let relay_state = relay.clone();
    let Ok(Ok((id, location))) = tokio::task::spawn_blocking(move || {
        let _slot = slot;
        let request = authorization
            .provider
            .make_authn_request(&authorization.authorization_url)?;
        let location = authorization
            .provider
            .redirect_authn_request(&request, &relay_state)?;
        Ok::<_, samael::SpError>((request.id, location))
    })
    .await
    else {
        return unavailable();
    };
    let json = serde_json::to_vec(&Pending {
        request: id,
        redirect,
        signup,
        invitation,
    })
    .expect("SAML pending request serializes");
    if redis::cmd("SETEX")
        .arg(pending_key(&state, &relay, &browser))
        .arg(STATE_AGE)
        .arg(json)
        .query_async::<()>(&mut state.pending.clone())
        .await
        .is_err()
    {
        return unavailable();
    }
    let mut response = (StatusCode::FOUND, [(header::LOCATION, location)]).into_response();
    response
        .headers_mut()
        .append(header::SET_COOKIE, cookie(&browser, STATE_AGE));
    prevent_caching(&mut response);
    response
}

struct VerifiedProfile {
    email: String,
    subject: Option<String>,
    full_name: Option<String>,
    assertion_id: String,
    expires: i64,
}

async fn callback(State(state): State<Arc<Login>>, request: Request) -> Response {
    if !valid_host(&state, &request)
        || request.uri().query().is_some()
        || !request
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .is_some_and(|value| {
                value
                    .trim()
                    .eq_ignore_ascii_case("application/x-www-form-urlencoded")
            })
    {
        return invalid();
    }
    let (parts, body) = request.into_parts();
    let Some(browser) = browser_cookie(&parts.headers, COOKIE) else {
        return invalid();
    };
    let Ok(body) = to_bytes(body, MAX_FORM_BYTES).await else {
        return invalid();
    };
    let Ok(form) = Form::from_urlencoded(None, &body) else {
        return invalid();
    };
    let Some(relay) = form.post_value("RelayState").filter(|value| {
        value.len() == 32 && value.bytes().all(|byte| byte.is_ascii_alphanumeric())
    }) else {
        return invalid();
    };
    let Some(assertion) = form.post_value("SAMLResponse") else {
        return invalid();
    };
    let pending: Option<Vec<u8>> = match redis::cmd("GETDEL")
        .arg(pending_key(&state, relay, browser))
        .query_async(&mut state.pending.clone())
        .await
    {
        Ok(pending) => pending,
        Err(_) => return unavailable(),
    };
    let Some(Pending {
        request,
        redirect,
        signup,
        invitation,
    }) = pending
        .as_deref()
        .and_then(|value| serde_json::from_slice(value).ok())
    else {
        return invalid();
    };
    let Ok(slot) = Arc::clone(&state.slots).try_acquire_owned() else {
        return unavailable();
    };
    let assertion = assertion.to_owned();
    let provider = Arc::clone(&state);
    let Ok(Some(profile)) = tokio::task::spawn_blocking(move || {
        let _slot = slot;
        let assertion = provider
            .provider
            .parse_post_response(&assertion, ExpectedRequest::One(&request))
            .ok()?;
        let mut values = assertion.attribute_values(&provider.email_attribute);
        let email = values.next()?;
        if values.next().is_some() || email.len() > 254 || !standard_email(email) {
            return None;
        }
        let subject = if let Some(attribute) = &provider.permanent_id_attribute {
            let permanent_id = if attribute == "NameID" {
                assertion.subject_name_id()?
            } else {
                let mut values = assertion.attribute_values(attribute);
                let value = values.next()?;
                if values.next().is_some() {
                    return None;
                }
                value
            };
            if permanent_id.trim().is_empty()
                || permanent_id.len() > 255
                || permanent_id.chars().any(char::is_control)
            {
                return None;
            }
            Some(format!("{}:{permanent_id}", provider.provider_name))
        } else {
            None
        };
        let full_name = if signup {
            provider
                .full_name_attribute
                .as_deref()
                .and_then(|attribute| {
                    let mut names = assertion.attribute_values(attribute);
                    let name = crate::http::user_name_write::supported_name(names.next()?)?;
                    (names.next().is_none() && !name.is_empty()).then(|| name.to_owned())
                })
        } else {
            None
        };
        Some(VerifiedProfile {
            email: email.to_owned(),
            subject,
            full_name,
            assertion_id: assertion.assertion_id().to_owned(),
            expires: assertion.replay_until().as_second(),
        })
    })
    .await
    else {
        return invalid();
    };
    let expires = (profile.expires - Timestamp::now().as_second() + 1).max(1);
    let used: Option<String> = match redis::cmd("SET")
        .arg(format!(
            "native_saml_assertion:{}:{}",
            state.sign_in.realm_id, profile.assertion_id
        ))
        .arg("1")
        .arg("NX")
        .arg("EX")
        .arg(expires)
        .query_async(&mut state.pending.clone())
        .await
    {
        Ok(used) => used,
        Err(_) => return unavailable(),
    };
    if used.is_none() {
        return invalid();
    }
    let bound = state
        .identity_policy
        .as_ref()
        .zip(profile.subject.as_deref())
        .map(|(policy, subject)| external_identity::Bound { policy, subject });
    let mut response = complete(
        &state.sign_in,
        &parts.headers,
        &redirect,
        Credential::Saml(&profile.email, bound),
    )
    .await;
    if signup
        && response.status() == StatusCode::FORBIDDEN
        && let Some(policy) = &state.signup
    {
        response = match policy
            .create(
                &state.sign_in,
                &profile.email,
                profile.subject.as_deref(),
                &redirect,
                invitation.as_deref(),
                profile.full_name.as_deref(),
            )
            .await
        {
            Ok(Some(registration)) => registration,
            Ok(None) => response,
            Err(_) => unavailable(),
        };
    }
    response
        .headers_mut()
        .append(header::SET_COOKIE, cookie("", 0));
    prevent_caching(&mut response);
    response
}
