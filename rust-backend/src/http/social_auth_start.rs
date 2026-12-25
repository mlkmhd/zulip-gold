use std::{collections::HashSet, error::Error, path::Path, sync::Arc};

use axum::{
    Router,
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::get,
};

use super::{
    form::Form,
    locale::Locales,
    public_settings::{SettingsPolicy, SocialAuthStartPolicy, ordinary_realm_host},
    remote_sso_start::{
        django_query, localized_redirect_response, ordinary_browser, redirect_response,
    },
    video_call_create::origin,
};

const LOGIN: &str = "/accounts/login/social/";
const SIGNUP: &str = "/accounts/register/social/";
const LEGACY_GOOGLE: &str = "/accounts/login/google/";
const PROVIDERS: &[&str] = &["github", "google", "gitlab", "discord", "apple"];
const IDP_BACKENDS: &[&str] = &["saml", "oidc"];

struct SocialAuthStart {
    host: HeaderValue,
    subdomain: String,
    policy: SocialAuthStartPolicy,
    languages: HashSet<&'static str>,
}

pub fn router(
    policy_file: &Path,
    subdomain: &str,
    languages: Option<&str>,
) -> Result<Router, Box<dyn Error>> {
    let settings = SettingsPolicy::from_file(policy_file)?;
    let Some(host) = ordinary_realm_host(subdomain, &settings) else {
        return Err("Social authentication redirects require an ordinary subdomain".into());
    };
    let Some(policy) = settings.social_auth_start else {
        return Err("Export the social authentication settings before enabling redirects".into());
    };
    if !policy.origin.starts_with("https://")
        || origin(&policy.origin).as_deref() != Some(&policy.origin)
        || (policy.providers.is_empty() && policy.idps.is_empty())
        || policy
            .providers
            .iter()
            .any(|name| !PROVIDERS.contains(&name.as_str()))
        || policy.idps.iter().any(|(backend, names)| {
            !IDP_BACKENDS.contains(&backend.as_str())
                || names.is_empty()
                || names.iter().any(|name| {
                    name.is_empty()
                        || !name
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
                })
        })
    {
        return Err(
            "Social authentication redirects require an HTTPS origin and configured providers"
                .into(),
        );
    }
    let languages = languages
        .into_iter()
        .flat_map(|list| list.split(','))
        .map(|code| {
            Locales::supported_language(code)
                .filter(|&language| language == code)
                .ok_or("Social authentication redirects require exact Django language codes")
        })
        .collect::<Result<_, _>>()?;
    let routes = [
        format!("{LOGIN}{{provider}}"),
        format!("{LOGIN}{{provider}}/{{idp}}"),
        format!("{SIGNUP}{{provider}}"),
        format!("{SIGNUP}{{provider}}/{{idp}}"),
        LEGACY_GOOGLE.to_owned(),
    ];
    let router = routes.iter().fold(Router::new(), |router, path| {
        router
            .route(path, get(redirect))
            .route(&format!("/{{language}}{path}"), get(redirect))
    });
    Ok(router.with_state(Arc::new(SocialAuthStart {
        host: HeaderValue::from_str(&host)?,
        subdomain: subdomain.to_owned(),
        policy,
        languages,
    })))
}

async fn redirect(
    State(state): State<Arc<SocialAuthStart>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if headers.get(header::HOST) != Some(&state.host)
        || headers.get_all(header::HOST).iter().nth(1).is_some()
        || !ordinary_browser(&headers)
    {
        return fallback();
    }
    let Some((location, language)) = state.destination(&uri) else {
        return fallback();
    };
    match language {
        Some(language) => localized_redirect_response(&location, language),
        None => redirect_response(&headers, &location),
    }
}

impl SocialAuthStart {
    fn destination(&self, uri: &Uri) -> Option<(String, Option<&'static str>)> {
        let path = uri.path();
        let language = path
            .strip_prefix('/')
            .and_then(|path| path.split_once('/'))
            .and_then(|(code, _)| self.languages.get(code).copied());
        let path = language.map_or(path, |code| &path[code.len() + 1..]);
        let (provider, signup) = if let Some(provider) = path.strip_prefix(LOGIN) {
            (provider, "0")
        } else if let Some(provider) = path.strip_prefix(SIGNUP) {
            (provider, "1")
        } else if path == LEGACY_GOOGLE {
            ("google", "0")
        } else {
            return None;
        };
        let (provider, idp) = match provider.split_once('/') {
            Some((backend, idp)) if self.policy.idps.get(backend)?.contains(idp) => {
                (backend, Some(idp))
            }
            None if self.policy.providers.contains(provider) => (provider, None),
            _ => return None,
        };
        if uri.query().is_some_and(|query| query.len() > 8192) {
            return None;
        }
        let form = Form::from_query(uri.query()).ok()?;
        if form.value("mobile_flow_otp").is_some() || form.value("desktop_flow_otp").is_some() {
            return None;
        }
        let mut query = form_urlencoded::Serializer::new(String::new());
        if let Some(idp) = idp {
            query.append_pair("idp", idp);
        }
        query
            .append_pair("subdomain", &self.subdomain)
            .append_pair("is_signup", signup)
            .append_pair(
                "multiuse_object_key",
                form.value("multiuse_object_key").unwrap_or(""),
            );
        if let Some(next) = form.value("next").filter(|value| !value.is_empty()) {
            query.append_pair("next", next);
        }
        Some((
            format!(
                "{}/login/{provider}/?{}",
                self.policy.origin,
                django_query(query.finish())
            ),
            language,
        ))
    }
}

fn fallback() -> Response {
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", "@zulip_django_social_auth_start")],
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_signup_handoff_and_rejects_unconfigured_providers() {
        let state = SocialAuthStart {
            host: HeaderValue::from_static("zulip.testserver"),
            subdomain: "zulip".into(),
            policy: SocialAuthStartPolicy {
                origin: "https://auth.testserver".into(),
                providers: ["github".into()].into(),
                idps: [("saml".into(), ["fixture-idp".into()].into())].into(),
            },
            languages: HashSet::from(["fr", "pt-br"]),
        };
        let path =
            "/accounts/register/social/github?next=ignored&next=%2Fa+b*~&multiuse_object_key=%2B";
        assert_eq!(
            state.destination(&path.parse().unwrap()),
            Some((
                "https://auth.testserver/login/github/?subdomain=zulip&is_signup=1&multiuse_object_key=%2B&next=%2Fa+b%2A~".into(),
                None,
            )),
        );
        assert_eq!(
            state
                .destination(
                    &"/fr/accounts/login/social/saml/fixture-idp?idp=ignored"
                        .parse()
                        .unwrap()
                ),
            Some((
                "https://auth.testserver/login/saml/?idp=fixture-idp&subdomain=zulip&is_signup=0&multiuse_object_key=".into(),
                Some("fr"),
            )),
        );
        for path in [
            LEGACY_GOOGLE,
            "/accounts/login/social/saml",
            "/accounts/login/social/saml/unknown",
            "/accounts/login/social/github?desktop_flow_otp=fixture",
            "/accounts/login/social/github?mobile_flow_otp=fixture",
            "/de/accounts/login/social/github",
            "/pt-br/accounts/login/social/github?desktop_flow_otp=fixture",
        ] {
            assert!(state.destination(&path.parse().unwrap()).is_none());
        }
    }
}
