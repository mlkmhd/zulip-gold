use std::{error::Error, io, time::Duration};

use axum::http::{Method, Uri, header};
use curl::easy::{Easy, List};
use openidconnect::{
    AccessTokenHash, AuthType, AuthorizationCode, ClientId, ClientSecret, CsrfToken,
    EndpointMaybeSet, EndpointNotSet, EndpointSet, HttpRequest, HttpResponse, IssuerUrl, Nonce,
    OAuth2TokenResponse, PkceCodeChallenge, PkceCodeVerifier, RedirectUrl, Scope, TokenResponse,
    core::{
        CoreAuthenticationFlow, CoreClient, CoreClientAuthMethod, CoreProviderMetadata,
        CoreUserInfoClaims,
    },
};
use serde::Deserialize;

type Client = CoreClient<
    EndpointSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointMaybeSet,
    EndpointMaybeSet,
>;
type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

const MAX_RESPONSE: usize = 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Provider {
    issuer: IssuerUrl,
    client_id: ClientId,
    client_secret: ClientSecret,
    provider_ca_pem: Option<String>,
}

pub(super) struct Authorization {
    pub location: String,
    pub state: String,
    pub nonce: String,
    pub verifier: String,
}

impl Provider {
    pub(super) fn validate(&self) -> Result<()> {
        if !https_uri(self.issuer.as_str())
            || self.issuer.url().query().is_some()
            || self.client_id.as_str().is_empty()
            || self.client_secret.secret().is_empty()
        {
            return Err("Invalid OpenID Connect provider configuration".into());
        }
        Ok(())
    }

    pub(super) fn issuer(&self) -> &str {
        self.issuer.as_str()
    }

    fn discover(&self, callback: &str) -> Result<Client> {
        let metadata =
            CoreProviderMetadata::discover(&self.issuer, &|request| self.request(request))?;
        if !https_uri(metadata.authorization_endpoint().as_str())
            || metadata
                .token_endpoint()
                .is_none_or(|url| !https_uri(url.as_str()))
        {
            return Err(
                "The OpenID Connect provider requires HTTPS authorization and token URLs".into(),
            );
        }
        let auth_type = match metadata.token_endpoint_auth_methods_supported() {
            Some(methods) if !methods.contains(&CoreClientAuthMethod::ClientSecretBasic) => {
                if !methods.contains(&CoreClientAuthMethod::ClientSecretPost) {
                    return Err("The OpenID Connect provider requires an unsupported client authentication method".into());
                }
                AuthType::RequestBody
            }
            _ => AuthType::BasicAuth,
        };
        Ok(CoreClient::from_provider_metadata(
            metadata,
            self.client_id.clone(),
            Some(self.client_secret.clone()),
        )
        .set_auth_type(auth_type)
        .set_redirect_uri(RedirectUrl::new(callback.to_owned())?))
    }

    pub(super) fn authorize(&self, callback: &str) -> Result<Authorization> {
        let client = self.discover(callback)?;
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let (location, state, nonce) = client
            .authorize_url(
                CoreAuthenticationFlow::AuthorizationCode,
                CsrfToken::new_random,
                Nonce::new_random,
            )
            .add_scope(Scope::new("email".to_owned()))
            .set_pkce_challenge(challenge)
            .url();
        Ok(Authorization {
            location: location.to_string(),
            state: state.secret().clone(),
            nonce: nonce.secret().clone(),
            verifier: verifier.secret().clone(),
        })
    }

    pub(super) fn authenticate(
        &self,
        callback: &str,
        code: String,
        nonce: String,
        pkce_verifier: String,
    ) -> Result<String> {
        let client = self.discover(callback)?;
        let http_client = |request| self.request(request);
        let tokens = client
            .exchange_code(AuthorizationCode::new(code))?
            .set_pkce_verifier(PkceCodeVerifier::new(pkce_verifier))
            .request(&http_client)?;
        let id_token = tokens.id_token().ok_or("Missing OpenID Connect ID token")?;
        let verifier = client.id_token_verifier();
        let claims = id_token.claims(&verifier, &Nonce::new(nonce))?;
        if let Some(expected) = claims.access_token_hash() {
            let hash = AccessTokenHash::from_token(
                tokens.access_token(),
                id_token.signing_alg()?,
                id_token.signing_key(&verifier)?,
            )?;
            if hash != *expected {
                return Err("OpenID Connect token mismatch".into());
            }
        }

        let subject = claims.subject();
        let (email, verified) = if let Some(email) = claims.email() {
            (email.as_str().to_owned(), claims.email_verified())
        } else {
            let info: CoreUserInfoClaims = client
                .user_info(tokens.access_token().clone(), Some(subject.clone()))?
                .request(&http_client)?;
            (
                info.email()
                    .ok_or("Missing OpenID Connect email")?
                    .as_str()
                    .to_owned(),
                info.email_verified(),
            )
        };
        if verified == Some(false)
            || email.is_empty()
            || email.contains('\0')
            || subject.as_str().is_empty()
            || subject.as_str().contains('\0')
        {
            return Err("Invalid OpenID Connect identity".into());
        }
        Ok(email)
    }

    fn request(&self, request: HttpRequest) -> io::Result<HttpResponse> {
        self.request_https(request).map_err(io::Error::other)
    }

    fn request_https(&self, request: HttpRequest) -> Result<HttpResponse> {
        let url = request.uri().to_string();
        if !https_uri(&url) {
            return Err("OpenID Connect network requests require HTTPS".into());
        }
        let mut client = Easy::new();
        client.url(&url)?;
        client.proxy("")?;
        client.follow_location(false)?;
        client.timeout(Duration::from_secs(8))?;
        client.max_filesize(MAX_RESPONSE as u64)?;
        if let Some(ca) = &self.provider_ca_pem {
            client.ssl_cainfo_blob(ca.as_bytes())?;
        }
        match *request.method() {
            Method::GET => client.get(true)?,
            Method::POST => client.post_fields_copy(request.body())?,
            _ => return Err("Unsupported OpenID Connect HTTP method".into()),
        }
        let mut headers = List::new();
        for (name, value) in request.headers() {
            headers.append(&format!("{name}: {}", value.to_str()?))?;
        }
        client.http_headers(headers)?;
        let mut body = Vec::new();
        {
            let mut transfer = client.transfer();
            transfer.write_function(|bytes| {
                if body.len() + bytes.len() > MAX_RESPONSE {
                    return Ok(0);
                }
                body.extend_from_slice(bytes);
                Ok(bytes.len())
            })?;
            transfer.perform()?;
        }
        let status = u16::try_from(client.response_code()?)?;
        let mut response = axum::http::Response::builder().status(status);
        if let Some(content_type) = client.content_type()? {
            response = response.header(header::CONTENT_TYPE, content_type);
        }
        Ok(response.body(body)?)
    }
}

fn https_uri(value: &str) -> bool {
    if value.contains(['#', '\\']) || value.chars().any(char::is_control) {
        return false;
    }
    value.parse::<Uri>().is_ok_and(|uri| {
        uri.scheme_str() == Some("https")
            && uri
                .authority()
                .is_some_and(|authority| !authority.as_str().contains('@'))
    })
}
